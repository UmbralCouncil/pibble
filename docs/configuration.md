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

## Keyboard configuration

Run `pibble config` in an interactive terminal. Use the arrow keys to select
**Terminal settings** or **SSH profiles**, then press Enter. Tab moves between
the list and buttons. Escape returns to the previous screen. Confirming an
edit saves it immediately. Source builds require the `dialog` executable.

## SSH

SSH is delegated to the system OpenSSH client, so host keys, agents, identity
files, proxies, and aliases come from the normal SSH configuration. For
example, `ssh = "work-server"` makes the `SSH Session` top-bar action open a
new tab connected to that host when no profiles are saved. With saved profiles, the SSH button lists them in a new tab. Choose a saved profile or select **Connect once**. After entering a destination, enter a port from 1 to 65535 or leave it blank to inherit the OpenSSH setting (usually 22). Leaving it unset keeps panes local.

## Security and limitations

Clipboard access is denied by default. Lua actions are trusted user code, not
a sandbox. The reader currently implements a small `key = value` subset rather
than the complete TOML language; unknown or invalid entries are ignored with a
diagnostic. Hot reload, themes, and platform-specific settings
are not implemented yet.

## Workspace-aware Lua actions

Set `lua_actions` to the path of a Lua file and restart Pibble. Choose its
actions from **Cmds**. Each function receives a snapshot of the workspace
when invoked: `tab`, `tab_count`, `pane`, `pane_count`, and the tab's
`title`. Tabs and panes are numbered from 1. Workspace commands run in
order after the callback returns. A positive index outside the available
range has no effect.

```lua
actions.next_pane = function(ctx)
    pibble.focus_pane(ctx.pane % ctx.pane_count + 1)
end

actions.next_tab = function(ctx)
    pibble.select_tab(ctx.tab % ctx.tab_count + 1)
end
```
