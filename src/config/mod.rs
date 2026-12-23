//! Minimal Phase 1 configuration.
//!
//! Reads `$XDG_CONFIG_HOME/pibble/config.toml` (or `~/.config/...`) if it
//! exists. The parser is intentionally tiny — `key = value` lines for
//! `font`, `columns`, `rows`, `scrollback`, `shell` — and unknown/invalid
//! entries fall back to defaults with a warning on stderr. A typed,
//! validated config layer is later-milestone work (Phase 0 architecture §3).

use std::path::PathBuf;

use crate::terminal::Rgb;

/// User-facing colors. Every value defaults to the historical hardcoded
/// palette, so an unthemed config renders exactly as before.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub bg: Rgb,
    pub fg: Rgb,
    pub cursor: Rgb,
    pub selection_bg: Rgb,
    pub tab_active_bg: Rgb,
    pub tab_inactive_bg: Rgb,
    pub button_bg: Rgb,
    pub palette_bg: Rgb,
    pub divider: Rgb,
    pub search_current_bg: Rgb,
    pub search_match_bg: Rgb,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            bg: Rgb(13, 16, 23),
            fg: Rgb(237, 240, 248),
            cursor: Rgb(183, 160, 255),
            selection_bg: Rgb(67, 76, 94),
            tab_active_bg: Rgb(56, 77, 94),
            tab_inactive_bg: Rgb(46, 52, 64),
            button_bg: Rgb(38, 44, 82),
            palette_bg: Rgb(35, 40, 54),
            divider: Rgb(90, 100, 120),
            search_current_bg: Rgb(200, 140, 40),
            search_match_bg: Rgb(120, 95, 30),
        }
    }
}

impl Theme {
    pub fn preset(name: &str) -> Option<Self> {
        let mut theme = Self::default();
        let colors = match name {
            "dark" => return Some(theme),
            "light" => ["#f7f7f2", "#24292f", "#0969da", "#c8ddf0", "#d6e8f7", "#e8edf2", "#edf2f7", "#e8edf2", "#b6c2ce", "#f8c26a", "#ffe7a8"],
            "amoled" => ["#000000", "#eeeeee", "#8ab4f8", "#303030", "#181818", "#101010", "#151515", "#101010", "#555555", "#8c6d25", "#493a16"],
            "solarized-dark" => ["#002b36", "#839496", "#268bd2", "#073642", "#073642", "#003541", "#073642", "#073642", "#586e75", "#b58900", "#6c6200"],
            "solarized-light" => ["#fdf6e3", "#657b83", "#268bd2", "#eee8d5", "#eee8d5", "#f5efdf", "#eee8d5", "#eee8d5", "#93a1a1", "#b58900", "#e8d89a"],
            _ => return None,
        };
        for (key, value) in Self::COLOR_KEYS.iter().zip(colors) {
            theme.set_color(key, parse_hex_color(value).unwrap());
        }
        Some(theme)
    }

    pub const COLOR_KEYS: [&'static str; 11] = ["bg", "fg", "cursor", "selection_bg", "tab_active_bg", "tab_inactive_bg", "button_bg", "palette_bg", "divider", "search_current_bg", "search_match_bg"];

    pub fn color(&self, key: &str) -> Option<Rgb> {
        Some(match key {
            "bg" => self.bg, "fg" => self.fg, "cursor" => self.cursor,
            "selection_bg" => self.selection_bg, "tab_active_bg" => self.tab_active_bg,
            "tab_inactive_bg" => self.tab_inactive_bg, "button_bg" => self.button_bg,
            "palette_bg" => self.palette_bg, "divider" => self.divider,
            "search_current_bg" => self.search_current_bg, "search_match_bg" => self.search_match_bg,
            _ => return None,
        })
    }

    pub fn set_color(&mut self, key: &str, color: Rgb) {
        match key {
            "bg" => self.bg = color, "fg" => self.fg = color, "cursor" => self.cursor = color,
            "selection_bg" => self.selection_bg = color, "tab_active_bg" => self.tab_active_bg = color,
            "tab_inactive_bg" => self.tab_inactive_bg = color, "button_bg" => self.button_bg = color,
            "palette_bg" => self.palette_bg = color, "divider" => self.divider = color,
            "search_current_bg" => self.search_current_bg = color, "search_match_bg" => self.search_match_bg = color,
            _ => {},
        }
    }
}

/// Parse `#rrggbb` or `rrggbb` into an `Rgb`.
fn parse_hex_color(value: &str) -> Option<Rgb> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Rgb(byte(0)?, byte(2)?, byte(4)?))
}

#[derive(Clone, Debug)]
pub struct Config {
    pub font: String,
    pub columns: u16,
    pub rows: u16,
    pub scrollback: usize,
    pub shell: Option<String>,
    pub tmux: bool,
    pub logo: bool,
    /// Allow applications to read/write the clipboard via OSC 52.
    /// Default false (deny).
    pub clipboard_from_apps: bool,
    /// Optional SSH destination (`user@host`); when set, panes spawn
    /// `ssh <host>` in the PTY instead of a local shell.
    pub ssh_ports: std::collections::BTreeMap<String, u16>,
    pub ssh_profiles: std::collections::BTreeMap<String, String>,
    pub ssh_host: Option<String>,
    /// Optional Lua actions file (Phase 4). Same trust level as shell rc
    /// files: it is the user's own config code, not a sandbox boundary.
    pub lua_actions: Option<String>,
    pub theme: Theme,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: "Monospace 11".to_string(),
            columns: 80,
            rows: 24,
            scrollback: 20_000,
            shell: None,
            tmux: true,
            logo: true,
            clipboard_from_apps: false,
            lua_actions: None,
            ssh_host: None,
            ssh_profiles: Default::default(),
            ssh_ports: Default::default(),
            theme: Theme::default(),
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
                "ssh" if !value.is_empty() => {
                    if valid_host(value) {
                        config.ssh_host = Some(value.to_string());
                    } else {
                        eprintln!("pibble config: invalid ssh host: {value:?}");
                    }
                }
                "theme" => if let Some(theme) = Theme::preset(value) { config.theme = theme; },
                key if key.starts_with("theme.") => {
                    let name = &key[6..];
                    let Some(color) = parse_hex_color(value) else {
                        eprintln!("pibble config: invalid theme color {name}={value:?}");
                        continue;
                    };
                    match name {
                        "bg" => config.theme.bg = color,
                        "fg" => config.theme.fg = color,
                        "cursor" => config.theme.cursor = color,
                        "selection_bg" => config.theme.selection_bg = color,
                        "tab_active_bg" => config.theme.tab_active_bg = color,
                        "tab_inactive_bg" => config.theme.tab_inactive_bg = color,
                        "button_bg" => config.theme.button_bg = color,
                        "palette_bg" => config.theme.palette_bg = color,
                        "divider" => config.theme.divider = color,
                        "search_current_bg" => config.theme.search_current_bg = color,
                        "search_match_bg" => config.theme.search_match_bg = color,
                        other => eprintln!("pibble config: unknown theme key ignored: {other:?}"),
                    }
                }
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
                "tmux" => match value {
                    "true" | "yes" | "1" => config.tmux = true,
                    "false" | "no" | "0" => config.tmux = false,
                    _ => eprintln!("pibble config: invalid tmux: {value:?}"),
                },
                "logo" => match value {
                    "true" | "yes" | "1" => config.logo = true,
                    "false" | "no" | "0" => config.logo = false,
                    _ => eprintln!("pibble config: invalid logo: {value:?}"),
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
    fn tmux_defaults_enabled_and_accepts_explicit_tui_values() {
        assert!(Config::default().tmux);
        assert!(!Config::parse("tmux = \"false\"\n").tmux);
        assert!(Config::parse("tmux = \"true\"\n").tmux);
        assert!(Config::parse("tmux = invalid\n").tmux);
    }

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
