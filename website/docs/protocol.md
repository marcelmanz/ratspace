# API reference

Ratspace accepts JSON-RPC 2.0 requests over a local Unix socket. For shell
scripts, start with the [CLI examples](api.md).

## Connect

Each Ratspace terminal has three environment variables.

| Variable | Value |
| --- | --- |
| `RATSPACE_BIN` | Path to the running Ratspace executable |
| `RATSPACE_SOCKET` | Socket for this desktop |
| `RATSPACE_PANE` | ID of the calling pane |

Choose a desktop with `--session NAME` or `--socket PATH`. Either option
overrides `RATSPACE_SOCKET` and ignores the inherited pane ID. Otherwise the
CLI uses `RATSPACE_SOCKET` or discovers a single workspace in
`$XDG_RUNTIME_DIR` or `/tmp`.

> Keep the socket private. Anyone with access can read screens, send input
> and run commands as your user.

Send one request per connection, ending with a newline. Include a request
ID. The limit is 64 KiB including the newline, with a five-second deadline.

```json
{"jsonrpc":"2.0","id":1,"method":"pane.list","params":{}}
```

The reply echoes the ID and includes either `result` or `error` with `code`
and `message`. Only [event subscriptions](#events) keep the connection open.
Ratspace doesn't accept batches or client notifications.

For a temporary [headless desktop](sessions.md#run-without-a-display), run
`ratspace --headless --json`. The first line contains `pid`, `socket`,
`wayland_display`, `width` and `height`. Use `wayland_display` as `WAYLAND_DISPLAY` for apps.

## Workspace

Use string IDs from the list methods. A tab number such as `"2"` also
works for `tab.focus`. Raw API calls don't read the caller's environment.

| Method | Parameters | Result |
| --- | --- | --- |
| `ping` | None | API version |
| `api.list` | None | Methods and descriptions |
| `config.reload` | None | Reload the connected desktop's config and return `{"reloaded":true}` |
| `workspace.snapshot` | Optional pane `id` | View, output, tabs, panes and apps |
| `workspace.mode` | `mode`, optional `fit` | Switch to `multiplexer` or `space` |
| `tab.list`, `pane.list`, `app.list` | None | All matching objects |
| `tab.get`, `pane.get`, `app.get` | Optional `id` | Selected object by default |
| `tab.focus`, `pane.focus`, `app.focus` | `id` | Focus the target |
| `pane.move`, `app.move` | `id`, positive integer `tab` | Move and focus the owning pane. Returns its `id` and tab number |
| `pane.cwd` | `id` | Foreground job or shell directory, or `null` |
| `timeline.list` | Optional pane `id` | Recent events, newest first |
| `events.subscribe` | None | Snapshot and live updates |

Snapshots include `output.width` and `output.height` in pixels. Named sessions
also include the name in `session`. Check `output.attached` for a connected
viewer, since `output.headless` stays true in named sessions.

A filtered snapshot contains only the requested pane, its tab and its apps.
A closed pane returns empty lists. If focus fails with `-32000`, exit Move
or Resize mode or wait for the drag or view transition to finish, then retry.

- **Tabs** include `layout` and pane IDs. A tab number can be reused after closing it.
- **Panes** report `active` for the selected pane and `focused` for terminal
  keyboard input. `geometry` uses multiplexer cells. For a transient window,
  `dialog` is true and `source_pane` identifies the parent pane.
- **Apps** include the owning pane and client PID when available.
  `frontmost` identifies the top app. `hidden_by_terminal` means the shell covers it.
- In Space, `space` includes position and size in world cells, stacking order
  and selection. In the multiplexer it's `null`.

## Commands

| Method | Parameters | Result |
| --- | --- | --- |
| `pane.run` | `argv`, absolute `cwd`, optional `label`, `resume` and `tab` | New pane ID and label |
| `pane.dismiss` | Pane `id` | Clear the stored command when declining a restart |
| `pane.send` | `id`, either `key` or `text` with optional `submit` | Queue input |
| `pane.capture` | `id` | Screen text and cursor when available |
| `pane.wait` | `id` | Poll `done` and read `exit_code` on completion |
| `pane.close` | `id` | Request closure |

`pane.run` passes arguments directly to the executable. Set `tab` to a positive
integer to [group panes](api.md#group-windows-by-tab) in an existing or new tab.
Omit it to create a new tab. Labels must be unique
among running commands, at most 96 bytes and can't start with `pane-`.
Ratspace keeps up to 64 KiB of text for each of the last 32 completed commands in memory.
Set `resume` to `true` in a named session to save the arguments in plain text and
prompt before restarting the command. The default is `false`.

A successful send means the input is queued. Components accept keys only.
Capture reads text from terminals and components, never graphical pixels.

## Components

| Method | Parameters | Result |
| --- | --- | --- |
| `component.list` | None | Built-in names and descriptions |
| `component.open` | `component`, optional source `id`, `scope`, `file` | Launch or reload a pane |
| `component.get` | `id`, optional `text` | Metadata, readiness and up to 64 KiB of text |
| `component.scope` | `id`, `scope` | Set the component's lifetime |
| `component.connect`, `component.disconnect` | Destination `id`, `source` | Add or remove one input |
| `component.inputs` | `id` | Sources, directories and published values |
| `component.title` | `id`, `title` | Set a one-line caption next to the component name. Use an empty string to clear it. |
| `component.publish` | `id`, JSON `data` | Replace output, up to 8 KiB |
| `component.snapshot` | `id` | Workspace filtered to linked panes |

```json
{"jsonrpc":"2.0","id":1,"method":"component.open","params":{"component":"explorer","id":"pane-1"}}
```

Use a built-in name or an absolute path to an executable you own. Preview
accepts an absolute `file` path. Reopening the same component from the same
source in the same tab replaces its process. The API returns at launch.
The CLI also waits for `component.get` to report the new PID and `ready: true`.

`source_panes` lists live inputs in order. `source_pane` is the first or
`null`. Links can't form cycles. In `pane` scope, the last input can't be
disconnected manually. Closing it closes the component. In `workspace`
scope the component can stay open without inputs.

## Program status

Use `pane.status` with a pane `id` and a `status` object. The result indicates
whether the records changed.

```json
{
  "jsonrpc": "2.0", "id": 1, "method": "pane.status",
  "params": {
    "id": "pane-1",
    "status": {"id": "build", "state": "working", "progress": 37, "message": "Compiling"}
  }
}
```

| State | Marker | Optional fields |
| --- | --- | --- |
| `blocked` | ? | `progress`, `kind` (`permission`, `question`, `auth`) |
| `error` | ! | |
| `working` | ● | `progress` from 0 to 100 |
| `done` | ✓ | |
| `idle` | None | |
| `clear` | None | Removes the task and its children |

The first matching state above wins in the tab bar and Space. Omit
`status.id` to update the root. Children inherit the nearest `app`.

- Each pane keeps 64 records. IDs allow eight slash-separated segments
  and 128 bytes total. Each segment and app name matches `[A-Za-z0-9_.+-]{1,32}`.
- Titles and messages allow 192 and 2,048 bytes of single-line UTF-8 respectively.
  Other API clients can see them, so keep secrets out of reports.

### Report over SSH

If the terminal stream passes through unchanged, programs can write
[OSC 7501](https://www.superlogical.com/rex/docs/build/program-status)
to the PTY. Encode `msg` and `title` in base64 for OSC only.

```sh
printf '\033]7501;state=working:progress=37:app=cargo:msg=QnVpbGQ=\007'
printf '\033]7501;state=clear\007'
```

A shell prompt marker (OSC 133 A) clears working and blocked tasks.
Otherwise, clear transient reports on exit. A terminal reset or root clear
restores the OSC 9;4 progress fallback.

## Session costs

| Method | Parameters | Result |
| --- | --- | --- |
| `cost.report` | Pane `id`, `session`, `usd_micros`, optional `model`, `input_tokens`, `output_tokens` | Replace session totals |
| `cost.list` | Optional pane `id` | Total and individual sessions |

Use integer millionths of a US dollar. Omitted token counts reset to zero.
Poll `cost.list` for the 256 most recently updated pane and session pairs,
including closed panes.

## Events

Keep the connection open after `events.subscribe`. The first result contains
`sequence` and `workspace`. Each subsequent `event` notification has
`params.type` set to `workspace.changed`, a new sequence, a replacement
snapshot and a `changes` array. Here's one entry from a layout change.

```json
{"kind":"tab","id":"tab-1","change":"updated","fields":["layout"]}
```

Changes cover workspaces, tabs, panes and apps. Updates name the changed
fields. Snapshots exclude screen text. Changes within about 50 ms may merge.
Reconnect after a disconnect for a fresh snapshot. There's no replay.

## Named sessions

Run [`ratspace open work --json`](sessions.md) and connect to the returned `socket`.

| Method | Parameters | Result |
| --- | --- | --- |
| `session.list` | None | Running named sessions |
| `session.get` | None | Connected session or `null` for an unnamed desktop |
| `session.create` | `name`, optional `size` | New session, or an error if the name is taken |
| `session.open` | `name`, optional `size` | Running session, restored desktop or new session |
| `session.save` | None | Save the layout and return `{"saved":"work"}` |
| `session.saved` | None | Array of names with checkpoints, including live sessions |
| `session.forget` | `name` | Remove a stopped session's checkpoint and return `{"forgotten":"work"}` |
| `session.switch` | `name` of a running session | `{"switching":"docs"}` once the target accepts the connection |
| `session.detach` | None | `{"detached":true}` if a viewer disconnected, otherwise `{"detached":false}` |
| `session.stop` | `name` of the connected session | Acknowledges shutdown with `{"stopping":"work"}` |
| `session.delete` | `name` and expected `attached` boolean of the connected session | Stop the session, delete its layout and return `{"deleted":"work"}` |

Session records include `name`, `pid`, `socket`, `wayland_display`, `width`, `height`
and `attached`. Names are case-sensitive. Use 1 to 32 ASCII letters, digits,
dots, underscores or hyphens, starting with a letter or digit. Pass `size`
as a string such as `"1280x720"` when creating or restoring a session.

- **Switch** from the current desktop to a running session without a viewer.
  Call `session.open` first for a saved layout. The socket still controls the original desktop.
- **Stop** replies before shutdown. A restarted session gets a new socket.
- **Delete** only after confirmation. Use the socket you inspected and its
  `attached` value. A mismatch cancels deletion. For stopped sessions, use `session.forget`.

## Display protocol

The [component SDK](component-sdk.md) reads newline-delimited JSON input and
tick requests on stdin. It writes binary frames to stdout in order, resetting
on resize and sending only changed cells. Identical frames produce no output.

Version 2 uses a little-endian 32-bit length followed by up to 8 MiB of
payload. A frame contains width, height, a reset flag and runs of cells
with the same style. The grid holds up to 262,144 cells. See the
[codec](../../crates/ratspace-component/src/protocol.rs) for the wire format.
