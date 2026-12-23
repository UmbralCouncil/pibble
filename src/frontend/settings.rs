//! Keyboard-driven configuration dialogs running in the caller's terminal.
use pibble::config::{valid_host, Config, Theme};
use std::io::{self, IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

const SETTINGS: &[(&str, &str)] = &[
    ("font", "Font"),
    ("columns", "Window columns"),
    ("rows", "Window rows"),
    ("scrollback", "Scrollback lines"),
    ("shell", "Shell"),
    ("ssh", "Default SSH destination"),
    ("clipboard_from_apps", "Allow application clipboard access"),
    ("lua_actions", "Lua actions file"),
    ("tmux", "Use tmux for detachable sessions"),
    ("logo", "Show Pibble logo"),
];

// dialog draws on stderr. Its stdout carries only the accepted value.
fn dialog(title: &str, args: &[&str]) -> io::Result<Option<String>> {
    let out = Command::new("dialog")
        .env_remove("DIALOGOPTS")
        .args([
            "--clear",
            "--stdout",
            "--no-shadow",
            "--backtitle",
            "Pibble Configuration",
            "--title",
            title,
        ])
        .args(args)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("Could not launch dialog: {e}. Install the dialog terminal UI package."),
            )
        })?;
    match out.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8(out.stdout).map_err(io::Error::other)?,
        )),
        Some(1 | 255) => Ok(None),
        _ => Err(io::Error::other(format!(
            "Dialog exited with {}",
            out.status
        ))),
    }
}

fn menu(
    title: &str,
    prompt: &str,
    items: &[(String, String)],
    selected: &str,
) -> io::Result<Option<String>> {
    let mut args = vec![
        "--default-item",
        selected,
        "--cancel-label",
        "Back",
        "--menu",
        prompt,
        "0",
        "0",
        "0",
    ];
    for (name, desc) in items {
        args.extend([name.as_str(), desc.as_str()]);
    }
    dialog(title, &args)
}

fn input(title: &str, label: &str, current: &str) -> io::Result<Option<String>> {
    dialog(title, &["--inputbox", label, "0", "0", current])
}

fn message(title: &str, text: &str) -> io::Result<()> {
    dialog(title, &["--msgbox", text, "0", "0"])?;
    Ok(())
}

fn read(path: &Path) -> io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

fn update(path: &Path, key: &str, value: &str) -> io::Result<()> {
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    let text = read(path)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    for line in text.lines() {
        if !line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            writeln!(file, "{line}")?;
        }
    }
    if !value.is_empty() {
        writeln!(file, "{key} = \"{value}\"")?;
    }
    file.persist(path)?;
    Ok(())
}

fn settings(path: &Path) -> io::Result<()> {
    let mut selected = String::new();
    loop {
        let c = Config::parse(&read(path)?);
        let values = [
            c.font,
            c.columns.to_string(),
            c.rows.to_string(),
            c.scrollback.to_string(),
            c.shell.unwrap_or_default(),
            c.ssh_host.unwrap_or_default(),
            c.clipboard_from_apps.to_string(),
            c.lua_actions.unwrap_or_default(),
            c.tmux.to_string(),
            c.logo.to_string(),
        ];
        let items = SETTINGS
            .iter()
            .zip(&values)
            .map(|((_, label), value)| {
                (
                    label.to_string(),
                    if value.is_empty() {
                        "(unset)".into()
                    } else {
                        value.clone()
                    },
                )
            })
            .collect::<Vec<_>>();
        let Some(choice) = menu(
            "Terminal settings",
            "Select a setting to edit.",
            &items,
            &selected,
        )?
        else {
            return Ok(());
        };
        selected = choice;
        let i = items
            .iter()
            .position(|(name, _)| name == &selected)
            .unwrap();
        let key = SETTINGS[i].0;
        let mut draft = values[i].clone();
        loop {
            let value = if matches!(key, "clipboard_from_apps" | "tmux" | "logo") {
                menu(
                    &selected,
                    if key == "tmux" {
                        "Use tmux for newly opened panes? Restart Pibble to apply."
                    } else if key == "logo" {
                        "Show the Pibble logo? Restart Pibble to apply."
                    } else {
                        "Allow terminal applications to access the clipboard?"
                    },
                    &[
                        ("false".into(), "Disabled".into()),
                        ("true".into(), "Enabled".into()),
                    ],
                    &draft,
                )?
            } else {
                input(
                    &selected,
                    "Edit the value. Leave empty to restore the default.",
                    &draft,
                )?
            };
            let Some(value) = value else { break };
            draft = value;
            let valid = draft.is_empty()
                || match key {
                    "columns" | "rows" => draft.parse::<u16>().is_ok_and(|n| n > 0),
                    "scrollback" => draft.parse::<usize>().is_ok(),
                    "ssh" => valid_host(&draft),
                    _ => !draft.contains(['"', '\'']) && !draft.chars().any(char::is_control),
                };
            if valid {
                update(path, key, &draft)?;
                break;
            }
            message("Invalid value", "Enter a valid value for this setting.")?;
        }
    }
}

fn appearance(path: &Path) -> io::Result<()> {
    loop {
        let text = read(path)?;
        let config = Config::parse(&text);
        let preset = text.lines().filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "theme").then(|| value.trim().trim_matches('"').to_string())
        }).last().unwrap_or_else(|| "dark".into());
        let Some(choice) = menu("Appearance", "Choose a theme or edit its colors.", &[
            ("Preset".into(), preset),
            ("Colors".into(), "Edit individual theme colors".into()),
        ], "Preset")? else { return Ok(()) };
        if choice == "Preset" {
            let choices = ["dark", "light", "amoled", "solarized-dark", "solarized-light"]
                .map(|name| (name.into(), name.replace('-', " ")));
            if let Some(name) = menu("Theme preset", "Select a preset. Restart Pibble to apply.", &choices, "dark")? {
                let parent = path.parent().unwrap();
                std::fs::create_dir_all(parent)?;
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                for line in text.lines() {
                    let key = line.split_once('=').map(|(key, _)| key.trim()).unwrap_or("");
                    if key != "theme" && !key.starts_with("theme.") { writeln!(file, "{line}")?; }
                }
                writeln!(file, "theme = \"{name}\"")?;
                file.persist(path)?;
            }
        } else {
            let items: Vec<_> = Theme::COLOR_KEYS.iter().map(|&key| {
                let pibble::terminal::Rgb(r, g, b) = config.theme.color(key).unwrap();
                (key.into(), format!("#{r:02x}{g:02x}{b:02x}"))
            }).collect();
            if let Some(key) = menu("Theme colors", "Select a color to edit.", &items, "bg")? {
                let current = items.iter().find(|(name, _)| name == &key).unwrap().1.as_str();
                if let Some(value) = input(&key, "Enter a six-digit hex color (#RRGGBB). Restart Pibble to apply.", current)? {
                    let hex = value.strip_prefix('#').unwrap_or(&value);
                    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        update(path, &format!("theme.{key}"), &format!("#{hex}"))?;
                    } else { message("Invalid color", "Use #RRGGBB or RRGGBB.")?; }
                }
            }
        }
    }
}

// Cancel returns None; an accepted blank value inherits OpenSSH's port.
fn pick_port(current: Option<u16>) -> io::Result<Option<String>> {
    let mut draft = current.map(|n| n.to_string()).unwrap_or_default();
    while let Some(value) = input(
        "SSH port",
        "Port (1-65535). Leave blank to use the OpenSSH default.",
        &draft,
    )? {
        draft = value.trim().to_owned();
        if draft.is_empty() || draft.parse::<std::num::NonZeroU16>().is_ok() {
            return Ok(Some(draft));
        }
        message(
            "Invalid port",
            "Enter a number from 1 to 65535, or leave the port blank.",
        )?;
    }
    Ok(None)
}

fn profiles(path: &Path, connecting: bool) -> io::Result<()> {
    let mut selected = String::new();
    loop {
        let config = Config::parse(&read(path)?);
        let ports = config.ssh_ports;
        let profiles = config.ssh_profiles;
        let mut items: Vec<_> = profiles
            .iter()
            .map(|(name, host)| {
                (
                    name.clone(),
                    ports
                        .get(name)
                        .map_or_else(|| host.clone(), |p| format!("{host} (port {p})")),
                )
            })
            .collect();
        let action = if connecting {
            "Connect once"
        } else {
            "Add profile"
        };
        items.push((action.into(), String::new()));
        let Some(choice) = menu(
            "SSH profiles",
            if connecting {
                "Select a connection."
            } else {
                "Select a profile to edit or delete."
            },
            &items,
            &selected,
        )?
        else {
            return Ok(());
        };
        if connecting {
            let host = if choice == action {
                input(action, "SSH destination (user@host or alias)", "")?
            } else {
                profiles.get(&choice).cloned()
            };
            if let Some(host) = host {
                if valid_host(&host) {
                    let port = if choice == action {
                        let Some(port) = pick_port(None)? else {
                            continue;
                        };
                        port
                    } else {
                        ports.get(&choice).map(u16::to_string).unwrap_or_default()
                    };
                    let mut ssh = Command::new("ssh");
                    if !port.is_empty() {
                        ssh.args(["-p", &port]);
                    }
                    // dialog can leave its last frame on the primary screen.
                    // Reset colors before erasing so blank cells use the terminal background.
                    let mut screen = io::stderr();
                    if screen.is_terminal() {
                        screen.write_all(b"\x1b[0m\x1b[2J\x1b[H")?;
                        screen.flush()?;
                    }
                    eprintln!(
                        "Connecting to {host}{} …",
                        if port.is_empty() {
                            String::new()
                        } else {
                            format!(" on port {port}")
                        }
                    );
                    return Err(ssh.args(["--", &host]).exec());
                }
                message(
                    "Invalid destination",
                    "Enter a hostname, SSH alias or user@host.",
                )?;
            }
            continue;
        }
        let name = if choice == action {
            let Some(name) = input(
                action,
                "Profile name (letters, digits, hyphens or underscores)",
                "",
            )?
            else {
                continue;
            };
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || profiles.contains_key(&name)
            {
                message(
                    "Invalid name",
                    "Choose a unique profile name using the listed characters.",
                )?;
                continue;
            }
            name
        } else {
            selected = choice.clone();
            let actions = [
                ("Edit".into(), "Change destination or port".into()),
                ("Delete".into(), "Remove profile".into()),
            ];
            match menu(&choice, &profiles[&choice], &actions, "Edit")?.as_deref() {
                Some("Delete") => {
                    if dialog(
                        "Delete profile",
                        &[
                            "--defaultno",
                            "--yesno",
                            &format!("Delete {choice}?"),
                            "0",
                            "0",
                        ],
                    )?
                    .is_some()
                    {
                        update(path, &format!("profile.{choice}"), "")?;
                    }
                    continue;
                }
                Some("Edit") => choice,
                _ => continue,
            }
        };
        let mut host = profiles.get(&name).cloned().unwrap_or_default();
        while let Some(value) = input(&name, "SSH destination (user@host or alias)", &host)? {
            host = value;
            if valid_host(&host) {
                let Some(port) = pick_port(ports.get(&name).copied())? else {
                    break;
                };
                let destination = if port.is_empty() {
                    host
                } else {
                    format!("{host} {port}")
                };
                update(path, &format!("profile.{name}"), &destination)?;
                selected = name;
                break;
            }
            message(
                "Invalid destination",
                "Enter a hostname, SSH alias or user@host.",
            )?;
        }
    }
}

fn config_path() -> io::Result<std::path::PathBuf> {
    Config::config_path().ok_or_else(|| io::Error::other("No config directory"))
}

pub fn edit() -> io::Result<()> {
    let _screen = ScreenCleanup;
    let path = config_path()?;
    let items = [
        (
            "Terminal settings".into(),
            "Appearance, shell and behavior".into(),
        ),
        (
            "SSH profiles".into(),
            "Add, edit or delete a connection".into(),
        ),
        ("Appearance".into(), "Theme presets and custom colors".into()),
        ("Quit".into(), "Return to terminal".into()),
    ];
    let mut selected = String::new();
    while let Some(choice) = menu(
        "Pibble configuration",
        "Select an option.",
        &items,
        &selected,
    )? {
        match choice.as_str() {
            "Terminal settings" => settings(&path)?,
            "SSH profiles" => profiles(&path, false)?,
            "Appearance" => appearance(&path)?,
            _ => break,
        }
        selected = choice;
    }
    Ok(())
}

pub fn connect() -> io::Result<()> {
    let _screen = ScreenCleanup;
    profiles(&config_path()?, true)
}

pub fn sessions() -> io::Result<()> {
    let _screen = ScreenCleanup;
    loop {
        let output = Command::new("tmux")
            .args([
                "list-sessions",
                "-F",
                "#{session_id}\t#{session_name}\t#{session_windows}\t#{session_attached}",
            ])
            .output()?;
        if !output.status.success() {
            return message("Tmux sessions", &String::from_utf8_lossy(&output.stderr));
        }
        let text = String::from_utf8(output.stdout).map_err(io::Error::other)?;
        let rows: Vec<_> = text
            .lines()
            .filter_map(|line| {
                let fields: Vec<_> = line.split('\t').collect();
                (fields.len() == 4).then_some(fields)
            })
            .collect();
        let items: Vec<_> = rows
            .iter()
            .map(|f| {
                (
                    f[0].to_string(),
                    format!("{} — {} windows, {} clients", f[1], f[2], f[3]),
                )
            })
            .collect();
        if items.is_empty() {
            return message("Tmux sessions", "No active sessions.");
        }
        let Some(id) = menu(
            "Tmux sessions",
            "Select a session to attach or kill.",
            &items,
            "",
        )?
        else {
            return Ok(());
        };
        let Some(row) = rows.iter().find(|row| row[0] == id) else {
            continue;
        };
        let actions = [
            ("Attach".into(), "Open this session".into()),
            (
                "Kill".into(),
                "Terminate this session and its programs".into(),
            ),
        ];
        match menu(row[1], "Choose an action.", &actions, "Attach")?.as_deref() {
            Some("Attach") => {
                let mut screen = io::stderr();
                screen.write_all(b"\x1b[0m\x1b[2J\x1b[H")?;
                screen.flush()?;
                return Err(Command::new("tmux")
                    .args(["-T", "extkeys,sixel", "attach-session", "-t", &id])
                    .exec());
            }
            Some("Kill") => {
                if dialog(
                    "Kill session",
                    &[
                        "--defaultno",
                        "--yesno",
                        &format!("Kill {} and terminate all its programs?", row[1]),
                        "0",
                        "0",
                    ],
                )?
                .is_some()
                {
                    let result = Command::new("tmux")
                        .args(["kill-session", "-t", &id])
                        .output()?;
                    if !result.status.success() {
                        message("Tmux error", &String::from_utf8_lossy(&result.stderr))?;
                    }
                }
            }
            _ => {}
        }
    }
}

struct ScreenCleanup;

impl Drop for ScreenCleanup {
    fn drop(&mut self) {
        let mut screen = io::stderr();
        if screen.is_terminal() {
            let _ = screen.write_all(b"\x1b[0m\x1b[2J\x1b[H");
            let _ = screen.flush();
        }
    }
}
