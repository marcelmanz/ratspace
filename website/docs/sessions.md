# Sessions

Start a named desktop from a terminal or Linux console.

```sh
ratspace open work
```

Press <kbd>Super</kbd>+<kbd>D</kbd> or close the window to detach. Your terminals,
graphical apps and components keep running. Run `ratspace open work` again to
return. Only one window or console can show a session at a time.

`ratspace attach work` connects only to a running session.
Plain `ratspace` starts a temporary desktop that ends when you close the window.

## Switch sessions

Press <kbd>Super</kbd>+<kbd>C</kbd> and choose **Sessions**, or run `ratspace open`
without a name. Select a session and press <kbd>Enter</kbd> to switch.

[![Sessions with running and saved desktops](../components/sessions.png)](../components/sessions.png)

Press <kbd>r</kbd> to reload a running session's [configuration](./#configuration).
In the Sessions component, press <kbd>n</kbd> to create a session.

## Restore after a restart

After a reboot or `ratspace session stop work`, run `ratspace open work`.
Ratspace restores your tabs, pane layout, Space positions and component
connections. Each terminal starts a fresh shell in its previous directory.

Reopen graphical apps manually. Unsaved edits and scrollback don't survive a restart.

### Resume a command

Ratspace offers to resume Codex and Claude Code. To get the same prompt for
another command, start it with `--resume`.

```sh
ratspace -s work run --resume --label server -- npm run dev
```

Press <kbd>y</kbd> then <kbd>Enter</kbd> to run it again, or <kbd>Enter</kbd>
alone for a shell. Ratspace saves arguments in plain text, so keep secrets out of them.

## Manage sessions

| To | Run |
| --- | --- |
| List running sessions | `ratspace session list` |
| List saved layouts | `ratspace session saved` |
| Reload a session's settings | `ratspace -s work reload` |
| Switch from work to docs | `ratspace -s work switch docs` |
| Detach and leave programs running | `ratspace detach work` |
| Stop programs and save the layout | `ratspace session stop work` |

Run `ratspace session --help` for more commands.

### Delete a session

Select a session in the picker, press <kbd>d</kbd> and confirm with <kbd>y</kbd>.
This stops its programs and deletes the saved layout. Your project files stay on disk.

## Run without a display

Start a build in the background and read its output from the [CLI](api.md).

```sh
ratspace open work --headless
ratspace -s work run --label build -- cargo build
ratspace -s work wait build
ratspace -s work capture -b build
```

Use `ratspace attach work` to view the desktop later on the same machine.
