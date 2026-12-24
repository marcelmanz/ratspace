# Sessions

A named session keeps your terminals, graphical apps and components running
when you close the Ratspace window. Open one from a desktop or a Linux console.

```sh
ratspace open work
```

Start an app, split a pane or arrange your panes in Space. Press
<kbd>Leader</kbd>+<kbd>D</kbd> to detach. To return to the same desktop, run

```sh
ratspace attach work
```

`open` creates the session if it doesn't exist. `attach` only opens an existing
session. Leave out the name for a picker. In `ratspace open`, you can also
type a new name and press <kbd>Enter</kbd>.

## Switch sessions

Press <kbd>Leader</kbd>+<kbd>C</kbd> and choose **Sessions**.
Select a detached session with <kbd>↑</kbd> and <kbd>↓</kbd> or
<kbd>j</kbd> and <kbd>k</kbd>. Press <kbd>Enter</kbd> to switch, or click a row.
Press <kbd>n</kbd> to name a new session or <kbd>Esc</kbd> to cancel.

[![Sessions with work open and two desktops ready to resume](../components/sessions.png)](../components/sessions.png)

Switching keeps the same window or console. The session you leave keeps
running. If you started with plain `ratspace`, detaching from the named
session takes you back to your original desktop.

To try it from a terminal inside Ratspace, run

```sh
ratspace session create docs
ratspace switch docs
```

## Manage sessions

| To | Run |
| --- | --- |
| See which sessions have a viewer | `ratspace session list` |
| Find a session's sockets and process ID | `ratspace session inspect work --json` |
| List panes in a session | `ratspace -s work pane list` |
| Switch the viewer from work to docs | `ratspace -s work switch docs` |
| Disconnect the current viewer | `ratspace detach work` |
| End the session and close its apps | `ratspace session stop work` |

One viewer can attach at a time, on the same machine. The desktop resizes to
fit the viewer and keeps its last size while detached. On a virtual console,
Ratspace uses direct output if built with the `tty` feature.

Inside a session, `ratspace detach` works without a name. If you have a custom
`[bindings.multiplexer]` key list, add `{ key = "d", action = "Detach" }` to it.

## Run without a display

Start a build in the background and check it from another shell.

```sh
ratspace open work --headless
ratspace -s work run --label build -- cargo build
ratspace -s work wait build
ratspace -s work capture -b build
```

`open` also stays in the background with `--json` or when no display or console
is available. To require a fresh session, use
`ratspace session create work --size 1280x720`. The default size is 1920x1080.
Graphical apps need Wayland shared-memory support.

To supervise the compositor yourself, run `ratspace --headless --session work`
in the foreground. Omit `--session work` for a temporary workspace you control
through the [CLI](api.md) or [API](protocol.md). Use the printed
`RATSPACE_SOCKET` to target it. Press <kbd>Ctrl</kbd>+<kbd>C</kbd> to stop it.

## Session lifetime

Closing the last pane brings you back to the splash screen. Press
<kbd>Enter</kbd> to start a new shell. Stopping the compositor or rebooting
ends the session. A plain `ratspace` launch still exits when you close its window.

With a systemd user manager and `systemd-run`, Ratspace starts a user scope.
To keep it running after your last logout, enable lingering with
`loginctl enable-linger "$USER"`. Elsewhere, logout behavior depends on your
login manager.
