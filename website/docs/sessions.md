# Sessions

A session is a running desktop, including its tabs, shells, apps and components.

- **Start or return** with `ratspace open work`. Here `work` is the session name.
- **Detach** with <kbd>Super</kbd>+<kbd>D</kbd> to leave programs running. Return with `ratspace attach work`.
- **Choose a session** with <kbd>o</kbd> on the welcome screen or `ratspace open` in a shell.

Closing the window stops your programs. To detach instead, set `detach_on_close = true` under `[compositor]` in your [config](configuration.md).

## Switch sessions

Press <kbd>Super</kbd>+<kbd>C</kbd> and choose **Sessions**. Switching leaves the previous session running.

To use two sessions side by side, [import panes](remotes.md#import-into-your-current-desktop) from **Remotes → This machine**.

[![Sessions with running and saved desktops](../components/sessions.png)](../components/sessions.png)

| Key | Action |
| --- | --- |
| <kbd>Enter</kbd> | Switch sessions |
| <kbd>n</kbd> | Create a session. Leave the name blank for a random one. |
| <kbd>F2</kbd> | Rename a session |
| <kbd>r</kbd> | Reload settings |
| <kbd>d</kbd> then <kbd>y</kbd> | Stop programs and delete the saved layout. Project files stay on disk. |

## Restore after a restart

Run `ratspace open work` after a reboot or session stop. Ratspace restores tabs, pane positions and component connections. Each shell starts fresh in its previous directory.

Reopen graphical apps manually. Unsaved edits and scrollback are lost.

### Resume a command

Ratspace offers to resume Codex and Claude Code. For other commands, add `--resume`.

```sh
ratspace -s work run --resume --label server -- npm run dev
```

Press <kbd>y</kbd> then <kbd>Enter</kbd> to rerun, or <kbd>Enter</kbd> for a shell. **Keep secrets out of arguments.** Ratspace saves them in plain text.

## Manage sessions

| Action | Command |
| --- | --- |
| List running sessions | `ratspace session list` |
| List saved layouts | `ratspace session saved` |
| Open a terminal, even in an empty session | `ratspace -s work spawn` |
| Rename | `ratspace session rename work orbit` |
| Reload settings | `ratspace -s work reload` |
| Switch | `ratspace -s work switch docs` |
| Detach | `ratspace detach work` |
| Stop and save | `ratspace session stop work` |

## Run without a display

```sh
ratspace open work --headless
ratspace -s work run --label build -- cargo build
ratspace -s work wait build
ratspace -s work capture -b build
```

Attach locally with `ratspace attach work` or [connect from another computer](remotes.md). One local display and multiple remote viewers can share the session.
