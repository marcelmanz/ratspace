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

Use `ratspace open work` every time. It finds the running session, restores a
saved desktop or creates one. `attach` only connects to a running session.
Leave out the name to pick from a list.

## Switch sessions

Press <kbd>Leader</kbd>+<kbd>C</kbd> and choose **Sessions**.
Select a **Detached** or **Saved** session with <kbd>↑</kbd> and <kbd>↓</kbd> or
<kbd>j</kbd> and <kbd>k</kbd>. Press <kbd>Enter</kbd> to switch, or click a row.
Press <kbd>n</kbd> to name a new session or <kbd>Esc</kbd> to cancel.

[![The Sessions component with a running desktop and saved workspaces](../components/sessions.png)](../components/sessions.png)

Switching keeps the same window or console. The session you leave keeps
running. If you started with plain `ratspace`, detaching from the named
session takes you back to your original desktop.

## Reload settings

Highlight a running session and press <kbd>r</kbd> in **Sessions**, `ratspace open`
or `ratspace attach`. You can also run `ratspace -s work reload` from any terminal.
The desktop applies your [config](./#configuration) without switching
sessions or restarting programs.

## Delete a session

Highlight a session in the Sessions component, `ratspace open` or `ratspace attach`.
Press <kbd>d</kbd> and confirm with <kbd>y</kbd>. Cancel with <kbd>n</kbd> or <kbd>Esc</kbd>.

Deleting a session stops its running programs and removes its saved layout.
Your project files stay on disk.

## Restore after a restart

Ratspace saves named desktops automatically as you work. Try stopping one
from another terminal and opening it again.

```sh
ratspace session stop work
ratspace open work
```

Your tabs, splits, floating panes, font sizes, Space positions and component
connections return. Each terminal starts a fresh shell in its previous directory.
If a directory disappeared, the shell opens in your home directory.

**Detach** to keep programs running. A reboot or `session stop` ends them.
Reopen graphical apps from their terminals. Unsaved edits, shell variables
and scrollback won't return.

### Resume a command

Ratspace offers to resume Codex and Claude Code in their panes. If it can't
identify a single conversation, the agent opens its own session picker.
For another command, opt in when you start it.

```sh
ratspace -s work run --resume --label server -- npm run dev
```

After a restart, review the command and press <kbd>y</kbd> then <kbd>Enter</kbd>
to run it. Press <kbd>Enter</kbd> alone for a shell. Built-in components reopen
automatically. Custom components ask before launching.

Ratspace saves the arguments you pass with `--resume` in plain text. Keep secrets
out of them. Checkpoints live in `$XDG_STATE_HOME/ratspace/sessions/`, usually
`~/.local/state/ratspace/sessions/`.

## Manage sessions

| To | Run |
| --- | --- |
| See which sessions have a viewer | `ratspace session list` |
| Find a session's sockets and process ID | `ratspace session inspect work --json` |
| List panes in a session | `ratspace -s work pane list` |
| Switch the viewer from work to docs | `ratspace -s work switch docs` |
| Disconnect the current viewer | `ratspace detach work` |
| Save the layout immediately | `ratspace session save work` |
| List saved desktops | `ratspace session saved` |
| Delete a stopped desktop's checkpoint | `ratspace session forget work` |
| Save the layout and close all apps | `ratspace session stop work` |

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
`ratspace session create docs --size 1280x720`. This requires an unused name.
New sessions default to 1920x1080. Restored sessions reuse their last size.
Graphical apps need Wayland shared-memory support. While a named session is
detached, Ratspace limits Wayland frame callbacks to 10 per second. Terminals
and the API stay responsive.

To supervise the compositor yourself, run `ratspace --headless --session work`
in the foreground. Omit `--session work` for a temporary workspace you control
through the [CLI](api.md) or [API](protocol.md). Use the printed
`RATSPACE_SOCKET` to target it. Press <kbd>Ctrl</kbd>+<kbd>C</kbd> to stop it.

## Session lifetime

Closing the last pane brings you back to the splash screen. Press
<kbd>Enter</kbd> to start a new shell. A plain `ratspace` launch exits when
you close its window and doesn't save a checkpoint.

With a systemd user manager and `systemd-run`, Ratspace starts a user scope.
To keep it running after your last logout, enable lingering with
`loginctl enable-linger "$USER"`. Elsewhere, logout behavior depends on your
login manager.
