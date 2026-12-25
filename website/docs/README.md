# Getting started

Run terminals and graphical apps side by side on Linux.

## Install Ratspace

**Cargo** (Rust 1.101 or newer)

```sh
cargo install ratspace --features tty
```

**[Release binary](https://github.com/orhun/ratspace/releases)** (x86-64 Linux, when available)

```sh
curl -fsSLO https://ratspace.io/install.sh && sh install.sh
export PATH="$HOME/.local/bin:$PATH"
```

<details>
<summary>Build from source</summary>

```sh
cargo install --git https://github.com/orhun/ratspace --features tty ratspace
```

</details>

## Run Ratspace

Run `ratspace` from your desktop or a Linux virtual console. It opens a window
on Wayland or X11 and automatically uses direct output on a console.
Use `ratspace --tty` to force direct output. Both console options require the `tty` feature.

Start a [named session](sessions.md) with `ratspace open work`. Run the same
command to reconnect after closing the window or restore your layout after a reboot.

## Try it out

The default [leader key](#configuration) is <kbd>Super</kbd> (the Windows key).
If you changed it, use your own leader for these shortcuts.

1. Run `firefox`. Press <kbd>Super</kbd>+<kbd>Enter</kbd> to switch between Firefox and its shell.
2. Split with <kbd>Super</kbd>+<kbd>N</kbd>. Move between panes with <kbd>Super</kbd>+<kbd>H</kbd> and <kbd>Super</kbd>+<kbd>L</kbd>.
3. Open Explorer with <kbd>Super</kbd>+<kbd>E</kbd>. Select `README.md` and press <kbd>p</kbd> to preview it.
4. Press <kbd>Super</kbd>+<kbd>Space</kbd> to drag panes around. Press it again to tile them.

<div id="walkthrough">

[Play the interactive walkthrough](https://ratspace.io/demo/guide.html)

</div>

### Graphical apps

Menus and extension panels stay inside the app. A file chooser that the app
opens as a child window gets its own pane. In Space, a line connects the two.

If Discord asks for an X server, try `discord --ozone-platform=wayland` in a new terminal.

## Configuration

Ratspace reads `~/.config/ratspace/ratspace.toml`. If it's missing, Ratspace checks
`/etc/xdg/ratspace/ratspace.toml`. You can change these locations with
`XDG_CONFIG_HOME` and `XDG_CONFIG_DIRS`. Missing settings use built-in defaults.

Download the [default config](../../crates/ratspace/config/ratspace.toml) if you don't have one yet.

```sh
config="${XDG_CONFIG_HOME:-$HOME/.config}/ratspace/ratspace.toml"
test -e "$config" || curl -fsSL --create-dirs --remove-on-error \
  https://ratspace.io/ratspace.toml -o "$config"
```

Each mode has its own `leader` under `[bindings.multiplexer]`, `[bindings.space]`,
`[bindings.move]` and `[bindings.resize]`. To switch an existing config to
<kbd>Super</kbd>, set `leader = "super"` in each section or remove the `leader` lines.

After editing the file, run `ratspace reload` in a Ratspace terminal. Your programs
keep running. If a setting is invalid, Ratspace reports the error and keeps the
previous settings. Changes to `[env]` apply to new panes. On a TTY, the viewer
also reloads its local `[pointer]` settings.

Set `touchpad_scroll_speed` under `[pointer]` to adjust two-finger scrolling in
terminals, components, apps and Space. The default is `1.5`. Try `2.0` for faster scrolling.

### Animations

Set transition times in milliseconds under `[compositor.animations]`. Use `0`
to skip a transition or `enabled = false` to turn off all compositor animations.

```toml
[compositor.animations]
tab_ms = 140
space_ms = 180
camera_ms = 0
```

The [default config](../../crates/ratspace/config/ratspace.toml) also lists timings
for pane layouts, opening and closing panes in Space, app fades, the bar and
component connections. Run `ratspace reload` to try your changes.

### Key bindings

Hold <kbd>Super</kbd> and press a key.

| Key | Action |
| --- | --- |
| <kbd>N</kbd> / <kbd>Q</kbd> | Open or close a pane |
| <kbd>H</kbd> / <kbd>L</kbd> | Focus the previous or next pane |
| <kbd>M</kbd> / <kbd>R</kbd> | Move or resize a pane |
| <kbd>T</kbd> / <kbd>X</kbd> | Open or close a tab |
| <kbd>1</kbd> to <kbd>9</kbd> | Switch to a tab or create it |
| <kbd>Shift</kbd> + <kbd>1</kbd> to <kbd>9</kbd> | Move the focused pane to an existing or new tab and follow it |
| <kbd>Enter</kbd> | Switch between an app and its shell |
| <kbd>W</kbd> | Close the app window |
| <kbd>C</kbd> | Open the [component picker](components.md#open-a-component) |
| <kbd>Space</kbd> | Enter or leave Space |
| <kbd>D</kbd> | Detach from a named session |

When moving or resizing, use the arrow keys and press <kbd>Enter</kbd> to finish.

You can also [group windows by tab](api.md#group-windows-by-tab) from scripts or set rules for new apps.

### Status bar

Hold <kbd>Super</kbd>+<kbd>Shift</kbd> for the status bar or <kbd>Super</kbd> for tab numbers.
Install [i3status](https://i3wm.org/docs/i3status.html) for the default bar,
or use any command that speaks the [i3bar protocol](https://i3wm.org/docs/i3bar-protocol.html).

To show a smaller bar at the bottom, edit `[bar]` in `ratspace.toml`.

```toml
[bar]
command = ["i3status"]
position = "bottom"
font_size = 18.0
```
