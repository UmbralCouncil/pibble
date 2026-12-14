//! Minimal Phase 1 configuration.
//!
//! Reads `$XDG_CONFIG_HOME/pibble/config.toml` (or `~/.config/...`) if it
//! exists. The parser is intentionally tiny — `key = value` lines for
//! `font`, `columns`, `rows`, `scrollback`, `shell` — and unknown/invalid
//! entries fall back to defaults with a warning on stderr. A typed,
//! validated config layer is later-milestone work (Phase 0 architecture §3).

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub font: String,
    pub columns: u16,
    pub rows: u16,
    pub scrollback: usize,
    pub shell: Option<String>,
    /// Allow applications to read/write the clipboard via OSC 52.
    /// Default false (deny); see docs/phase-3.md.
    pub clipboard_from_apps: bool,
    /// Optional SSH destination (`user@host`); when set, panes spawn
    /// `ssh <host>` in the PTY instead of a local shell.
    pub ssh_ports: std::collections::BTreeMap<String, u16>,
    pub ssh_profiles: std::collections::BTreeMap<String, String>,
    pub ssh_host: Option<String>,
    /// Optional Lua actions file (Phase 4). Same trust level as shell rc
    /// files: it is the user's own config code, not a sandbox boundary.
    pub lua_actions: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: "Monospace 11".to_string(),
            columns: 80,
            rows: 24,
            scrollback: 20_000,
            shell: None,
            clipboard_from_apps: false,
            lua_actions: None,
            ssh_host: None,
            ssh_profiles: Default::default(),
            ssh_ports: Default::default(),
        }
    }
}

pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@' | b':'))
}

impl Config {
    pub fn workspace_path() -> Option<PathBuf> {
        Self::config_path().map(|p| p.with_file_name("workspace.toml"))
    }

    pub fn config_path() -> Option<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return Some(PathBuf::from(xdg).join("pibble/config.toml"));
            }
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".config/pibble/config.toml"))
    }

    pub fn load() -> Self {
        let mut config = Config::default();
        if let Some(path) = Self::config_path() {
            if let Ok(text) = std::fs::read_to_string(&path) {
                config = Self::parse(&text);
            }
        }
        config
    }

    pub fn parse(text: &str) -> Self {
        let mut config = Config::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                eprintln!("pibble config: ignoring malformed line: {raw:?}");
                continue;
            };
            let key = key.trim();
            let value = value.trim().trim_matches('"').trim_matches('\'');
            match key {
                "font" if !value.is_empty() => config.font = value.to_string(),
                "shell" if !value.is_empty() => config.shell = Some(value.to_string()),
                "lua_actions" if !value.is_empty() => config.lua_actions = Some(value.to_string()),
                key if key.starts_with("profile.") && key.len() > 8 => {
                    let name = &key[8..];
                    let mut fields = value.split_whitespace();
                    let host = fields.next().unwrap_or_default();
                    let port = fields
                        .next()
                        .map(str::parse::<std::num::NonZeroU16>)
                        .transpose();
                    if let Ok(port) = port {
                        if valid_host(host) && fields.next().is_none() {
                            config.ssh_profiles.insert(name.into(), host.into());
                            config.ssh_ports.remove(name);
                            if let Some(port) = port {
                                config.ssh_ports.insert(name.into(), port.get());
                            }
                            continue;
                        }
                    }
                    eprintln!("pibble config: invalid SSH profile {name:?}");
                }
                "ssh" if !value.is_empty() => config.ssh_host = Some(value.to_string()),
                "columns" => match value.parse::<u16>() {
                    Ok(v) if v > 0 => config.columns = v,
                    _ => eprintln!("pibble config: invalid columns: {value:?}"),
                },
                "rows" => match value.parse::<u16>() {
                    Ok(v) if v > 0 => config.rows = v,
                    _ => eprintln!("pibble config: invalid rows: {value:?}"),
                },
                "scrollback" => match value.parse::<usize>() {
                    Ok(v) => config.scrollback = v,
                    _ => eprintln!("pibble config: invalid scrollback: {value:?}"),
                },
                "clipboard_from_apps" => match value {
                    "true" | "yes" | "1" => config.clipboard_from_apps = true,
                    "false" | "no" | "0" => config.clipboard_from_apps = false,
                    _ => eprintln!("pibble config: invalid clipboard_from_apps: {value:?}"),
                },
                other => eprintln!("pibble config: unknown key ignored: {other:?}"),
            }
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = Config::default();
        assert_eq!(c.columns, 80);
        assert_eq!(c.rows, 24);
        assert_eq!(c.scrollback, 20_000);
    }

    #[test]
    fn parses_clipboard_policy() {
        assert!(Config::parse("clipboard_from_apps = true\n").clipboard_from_apps);
        assert!(!Config::parse("clipboard_from_apps = false\n").clipboard_from_apps);
        assert!(!Config::parse("clipboard_from_apps = bogus\n").clipboard_from_apps);
        assert!(!Config::default().clipboard_from_apps);
    }

    #[test]
    fn parses_ssh_host() {
        assert_eq!(
            Config::parse("ssh = user@example.com\n")
                .ssh_host
                .as_deref(),
            Some("user@example.com")
        );
        assert_eq!(Config::default().ssh_host, None);
    }

    #[test]
    fn parses_known_keys_and_ignores_rest() {
        let c = Config::parse(
            "# comment\nfont = \"JetBrains Mono 12\"\ncolumns = 120\nrows = 40\n\
             scrollback = 5000\nshell = /bin/bash\nbogus = 1\ncolumns = nope\n",
        );
        assert_eq!(c.font, "JetBrains Mono 12");
        assert_eq!(c.shell.as_deref(), Some("/bin/bash"));
        assert_eq!(c.scrollback, 5000);
        // Invalid later value must not clobber the valid one.
        assert_eq!(c.columns, 120);
    }
}
