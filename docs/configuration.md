# Pibble configuration

Pibble reads `$XDG_CONFIG_HOME/pibble/config.toml`, or
`~/.config/pibble/config.toml` when `XDG_CONFIG_HOME` is unset. Configuration
loads at startup; restart Pibble after editing it.

```toml
font = "JetBrains Mono 12"
columns = 120
rows = 40
scrollback = 50000
shell = "/bin/zsh"
clipboard_from_apps = false
ssh = "user@example.com"
lua_actions = "/home/user/.config/pibble/actions.lua"
```

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `font` | string | `Monospace 11` | Pango font description used by the GTK frontend. |
| `columns` | positive integer | `80` | Initial terminal width. |
| `rows` | positive integer | `24` | Initial terminal height. |
| `scrollback` | integer | `20000` | Maximum retained historical lines. |
| `shell` | path/string | automatic | Shell executable; otherwise `$SHELL`, Bash, then `sh`. |
| `clipboard_from_apps` | boolean | `false` | Permit OSC 52 clipboard access. |
| `ssh` | string | unset | Default SSH destination, such as `user@example.com`. |
| `lua_actions` | path | unset | Lua actions file for the command palette. |

Boolean values accept `true`/`false`, `yes`/`no`, or `1`/`0`. Single or double
quotes are accepted, and lines beginning with `#` are comments.

## SSH

SSH is delegated to the system OpenSSH client, so host keys, agents, identity
files, proxies, and aliases come from the normal SSH configuration. For
example, `ssh = "work-server"` makes the `SSH Session` top-bar action open a
new pane connected to that host. Leaving it unset keeps panes local.

## Security and limitations

Clipboard access is denied by default. Lua actions are trusted user code, not
a sandbox. The reader currently implements a small `key = value` subset rather
than the complete TOML language; unknown or invalid entries are ignored with a
diagnostic. Hot reload, SSH profiles, themes, and platform-specific settings
are not implemented yet.
