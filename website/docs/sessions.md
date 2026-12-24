# Sessions

Run `ratspace open work` to start a local desktop in the background.
Run it again to reuse the same shells, Wayland apps, components and Space layout.
For now, you control these desktops through the CLI or API. A graphical viewer is planned.

```sh
ratspace open work
ratspace -s work run --label build -- cargo build
```

Close that terminal. In a new one, check the build and read its output.

```sh
ratspace session list
ratspace -s work wait build
ratspace -s work capture -b build
```

| To | Run |
| --- | --- |
| Create a new session and fail if it exists | `ratspace session create work --size 1280x720` |
| Find its sockets and process ID | `ratspace session inspect work --json` |
| List panes in a specific session | `ratspace --session work pane list` |
| End the session and close its panes | `ratspace session stop work` |

Use `-s` or `--session` with workspace commands to target an existing session.
A missing name returns an error.
`open` only applies `--size` to a new desktop. Closing the last pane leaves
the session available for another command.

## Session lifetime

A session lives as long as its compositor. Stopping it or rebooting loses its state.
On systems with a systemd user manager and `systemd-run`, Ratspace starts a user
scope. To keep it running after your last logout, enable lingering for your
account with `loginctl enable-linger "$USER"`. Elsewhere, logout behavior depends
on your login manager.

To supervise the process yourself, run `ratspace --headless --session work`
in the foreground.

## Run without a display

Start a local workspace on a virtual Wayland output. The default size is
1920x1080. You can pick a different size at launch.

```sh
ratspace --headless --size 1280x720
```

Leave it running and open another shell on the same machine. If several
workspaces are running, set `export RATSPACE_SOCKET=/path/to/api.sock`
using the path Ratspace printed.

```sh
ratspace component run explorer --pane pane-1
ratspace component inspect pane-2
ratspace run --label hello -- echo "Hello from Ratspace"
ratspace wait hello
ratspace capture -b hello
```

To try a graphical app, run `ratspace run -- alacritty` and check
`ratspace app list`. Apps need Wayland shared-memory support. The virtual
output has no viewer yet. Closing all panes keeps the workspace available
for new commands. Press <kbd>Ctrl</kbd>+<kbd>C</kbd> in the first shell to stop it.
