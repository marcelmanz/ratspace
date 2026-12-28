# API reference

Ratspace accepts JSON-RPC 2.0 requests over a local Unix socket. For shell
scripts, start with the [CLI examples](api.md).

## Connect

Each Ratspace terminal inherits these variables.

| Variable | Value |
| --- | --- |
| `RATSPACE_BIN` | Path to the running Ratspace executable |
| `RATSPACE_SESSION` | Session name when this program started |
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
and `message`. `events.subscribe`, `component.watch` and `approval.request` keep the connection open.
Ratspace doesn't accept batches or client notifications.

For a foreground [headless desktop](sessions.md#run-without-a-display), run
`ratspace --headless --json`. The first line contains `name`, `pid`, `socket`, `attached`,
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
| `snapshot.list` | None | List saved snapshot names |
| `snapshot.select` | None | Enter Space and start drawing a snapshot |
| `snapshot.duplicate` | `name`, optional `copy` | Save a copy and return its new name |
| `snapshot.delete` | `name` | Delete the saved snapshot and leave its panes running |
| `snapshot.save` | Optional `name` and `panes` list | Save selected pane IDs in Space. Defaults to the active tab |
| `snapshot.restore` | `name` | Open a fresh tab and return the new pane IDs |
| `workspace.mode` | `mode`, optional `fit` | Switch to `multiplexer` or `space` |
| `tab.list`, `pane.list`, `app.list` | None | All matching objects |
| `tab.get`, `pane.get`, `app.get` | Optional `id` | Selected object by default |
| `tab.focus`, `pane.focus`, `app.focus` | `id` | Focus the target |
| `pane.pin` | `id`, `tabs` (number, list or `"*"`) | Share a pane across tabs. Inspect `tabs` and `pinned_all` on the pane |
| `pane.unpin` | `id` | Keep only the current membership or the first if outside the current tab |
| `pane.move`, `app.move` | `id`, positive integer `tab` | Move and focus the owning pane. Returns its `id` and tab number |
| `pane.cwd` | `id` | Foreground job or shell directory, or `null` |
| `timeline.list` | Optional pane `id` | Recent events, newest first |
| `notification.settings` | None | Current [banner settings](notifications.md#configuration) |
| `notification.configure` | The fields from `notification.settings` | Save to the user config and apply immediately to this session |
| `notification.list` | None | Desktop messages, newest first, with display `kind` (`message`, `success`, `warning` or `alert`), action labels and source pane and window IDs when known |
| `notification.dismiss` | Numeric `id`, `revision` | Remove the message |
| `notification.invoke` | Numeric `id`, `revision`, zero-based `action` index | Send the selected action to the app |
| `events.subscribe` | None | Snapshot and live updates |

Snapshots include `output.width` and `output.height` in pixels. The `session`
field gives the desktop name. Check `output.attached` for a connected viewer.
The session host always runs headless.

A filtered snapshot contains only the requested pane, its tabs and its apps.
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
| `pane.spawn` | Optional `tab` and absolute `cwd` | New shell pane ID |
| `pane.run` | `argv`, absolute `cwd`, optional `label`, `resume` and `tab` | New pane ID and label |
| `pane.dismiss` | Pane `id` | Clear the stored command when declining a restart |
| `pane.send` | `id`, either `key` or `text` with optional `submit` | Queue input |
| `app.stage` | App `id`, owning `pane` and either `text` or absolute `path`, optional `auto_paste` | Offer a private paste on the next Ctrl+V. A newer transfer replaces the pending one. |
| `app.capture` | App `id` | PNG `path`, `width` and `height` for one window |
| `pane.capture` | `id` | Screen text and cursor. Set `selection` to prefer selected text. |
| `pane.wait` | `id` | Poll `done` and read `exit_code` on completion |
| `pane.close` | `id` | Request closure |

`pane.spawn` opens a shell in the active tab and inherits the focused pane's
directory when available. It creates a tab if the session is empty.

`pane.run` passes arguments directly to the executable. Set `tab` to a positive
integer to [group panes](api.md#group-windows-by-tab) in an existing or new tab.
Omit it to create a new tab. Labels must be unique
among running commands, at most 96 bytes and can't start with `pane-`.
Ratspace keeps up to 64 KiB of text for each of the last 32 completed commands in memory.
Set `resume` to `true` to save the arguments in plain text and
prompt before restarting the command. The default is `false`.

A successful send means the input is queued. Components accept keys only.
Use `paste: true` with `text` alone for a draft. Terminals with bracketed paste
keep newlines. Other terminals receive spaces in their place.

Use `app.stage` for text, PNG, JPEG and WebP images (up to 16 MiB each) or a file URI for other files. With `auto_paste: true`, Ratspace sends Ctrl+V if the app has keyboard focus and the keyboard is idle. `paste_requested` tells you whether Ratspace sent the shortcut. If false, the paste stays pending.

Set `visible: true` on `pane.capture` or `pane.send` to reject a hidden terminal.

`pane.capture` reads terminal or component text. `app.capture` saves graphical pixels.

## Components

| Method | Parameters | Result |
| --- | --- | --- |
| `component.list` | None | Built-in names and descriptions |
| `component.open` | `component`, optional source `id`, `scope`, `file` | Launch or reload a pane |
| `component.get` | `id`, optional `text` | Metadata, readiness and up to 64 KiB of text |
| `component.scope` | `id`, `scope` | Set the component's lifetime |
| `component.received` | Destination `id`, array of `sources` | Animate updates read outside the port stream |
| `component.connect`, `component.disconnect` | Destination `id`, `source` | Link or unlink an input or paste destination |
| `component.inputs` | `id` | Source IDs, visible `app` IDs, titles, directories, legacy `data` and named `state` values |
| `component.ports` | Source `id` | Inputs, outputs, retained state and optional paste `destination` |
| `component.register` | Component `id`, `pid`, `ports` | Declare ports once per process |
| `component.emit` | Source `id`, `name`, `kind`, `data`, optional `type`, `pid`, `batch` | Last sequence, accepted and dropped pane deliveries |
| `component.watch` | Source `id`, output `name` | Port, latest state and live notifications |
| `component.title` | `id`, `title` | Set a one-line caption next to the component name. Use an empty string to clear it. |
| `component.publish` | `id`, JSON `data` | Replace output, up to 8 KiB |
| `component.snapshot` | `id` | Workspace filtered to linked panes |

```json
{"jsonrpc":"2.0","id":1,"method":"component.open","params":{"component":"explorer","id":"pane-1"}}
```

Use a built-in name or an absolute path to an executable you own. Explorer
accepts an absolute `file` path. Reopening the same component from the same
source in the same tab replaces its process. The API returns at launch.
The CLI also waits for `component.get` to report the new PID and `ready: true`.

`source_panes` lists live inputs in order. `source_pane` is the first or
`null`. Input links can't form cycles. Disconnecting the last input keeps the
component open with its current scope. Closing the last connected source
also closes a `pane`-scoped component. A `workspace` component stays open.

A component can also send to one terminal or app. Its `destination` holds the pane ID and the visible app ID, if any. This live link is separate from `source_panes` and is not restored from snapshots.

### Component ports

The SDK registers `ports.inputs` and `ports.outputs` as arrays of declarations
like `{"name":"file","kind":"state","type":"string"}`. Each direction allows
32 unique names. Names and types use 1 to 64 ASCII letters, digits, dots,
underscores or hyphens. Only matching declarations on connected panes receive data.

```json
{"jsonrpc":"2.0","id":1,"method":"component.emit","params":{"id":"pane-1","name":"file","kind":"state","data":"/tmp/example.md"}}
```

- **State** retains the latest distinct value. Pending changes can coalesce.
- **Signal** sends each action once without replay. Use `null` for a unit signal.
- **Stream** sends ordered samples without replay. Set `batch: true` to send
  an array of 1 to 64 samples. Ratspace validates the entire batch first.

Each sample can contain up to 8 KiB of JSON. Terminals declare outputs on first
use. Ratspace infers `string`, `bool`, `number`, `unit` for empty signals or
`json` for other values. Specify `type` for `i64`, `u64` or custom Serde payloads.
The receiver validates custom payloads. The read-only `terminal.output` stream
uses `bytes` with base64-encoded PTY chunks. Read-only JSON outputs include
`program.status` and `program.usage` (state) plus `program.attention` and `program.completed` (signals).

`component.watch` returns `id`, `port` and `latest` (a message or `null`).
Each `component.message` notification has `source`, `port`, `sequence` and `data`
in `params`. Sequences are per output. A slow component may miss samples or
signals. Check `dropped` in the emit receipt. It counts rejected pane deliveries,
while `delivered` counts queued deliveries, independent of external watchers.

Slow socket readers disconnect. Up to eight watchers and event subscribers
can share a workspace. Closing or replacing a source ends its subscriptions
and clears its state. Session recovery restores links, never payloads.

## Clipboard

| Method | Parameters | Result |
| --- | --- | --- |
| `clipboard.list` | None | Entries, newest first |
| `clipboard.select` | `id` | Make the entry the current clipboard |
| `clipboard.delete` | `id` | Remove the entry from the history |

Entries include an `id`, the number of `lines` and up to 1 KiB of `text`.

## Program status

Use `pane.status` with a pane `id` and a `status` object. The result indicates
whether the records changed. With `status.session_id`, you can pass an optional
`params.resume` argument array for confirmation on restore.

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

### Approvals

Call `approval.request` with the pane `id` and a single-line `question` (up to 512 bytes).
The reply includes `id` and a numeric `request`. Keep the connection open.
Each pane can have one pending request, visible in its `approval` field.

Call `approval.respond` with the same `id`, `request` and an `approved` boolean.
The waiting client receives one `approval.decision` notification with those fields.
A closed connection cancels the request. Any local API client can respond.
Use this for coordination, never as an authorization boundary.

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
| `session.get` | None | Connected session |
| `session.create` | Optional `name` and `size` | New session, or an error if the name is taken |
| `session.open` | Optional `name` and `size` | Running session, restored desktop or new session |
| `session.rename` | Current `name` and unused `new_name` | Rename the connected session and its checkpoint. Returns `{"name":"orbit"}` |
| `session.save` | None | Save the layout and return `{"saved":"work"}` |
| `session.saved` | None | Array of names with checkpoints, including live sessions |
| `session.forget` | `name` | Remove a stopped session's checkpoint and return `{"forgotten":"work"}` |
| `session.switch` | `name` of a running session | `{"switching":"docs"}` once the target accepts the connection |
| `session.detach` | None | `{"detached":true}` if a viewer disconnected, otherwise `{"detached":false}` |
| `session.stop` | `name` of the connected session | Acknowledges shutdown with `{"stopping":"work"}` |
| `session.delete` | `name` and expected `attached` boolean of the connected session | Stop the session, delete its layout and return `{"deleted":"work"}` |

Session records include `name`, `pid`, `socket`, `wayland_display`, `width`, `height`
and `attached`. Omit `name` on create or open to get a new, automatically named
session. Names are case-sensitive. Use 1 to 32 ASCII letters, digits,
dots, underscores or hyphens, starting with a letter or digit. Pass `size`
as a string such as `"1280x720"` when creating or restoring a session.

- **Switch** from the current desktop to a running session without a viewer.
  Call `session.open` first for a saved layout. The socket still controls the original desktop.
- **Stop** replies before shutdown. A restarted session gets a new socket.
- **Delete** only after confirmation. Use the socket you inspected and its
  `attached` value. A mismatch cancels deletion. For stopped sessions, use `session.forget`.

## Display protocol

The [component SDK](component-sdk.md) reads newline-delimited JSON input and
tick requests on stdin. Components that register inputs also receive batches
of port messages and disconnection notices. It writes binary frames to stdout in order, resetting
on resize and sending only changed cells, images or settings. Identical frames produce no output.

Version 2 uses a little-endian 32-bit length followed by up to 8 MiB of
payload. A frame starts with the grid width and height (two `u16` values) and a flags byte.
Bit 0 resets the cells. Bit 1 replaces the image and bit 2 clears it. Otherwise the previous image stays in place.

When `RATSPACE_COMPONENT_SNAPSHOTS=1`, bit 3 indicates a settings change. A `u16` byte count and up to 16 KiB of UTF-8 JSON follow the flags, before any image. JSON `null` clears the settings. On restore the host sends `{"Restore":{...}}` before the first resize if settings were saved.

A replacement contains the cell rectangle (`x`, `y`, `width`, `height`) and pixel dimensions (all `u16`), then at most 6 MiB of premultiplied RGBA pixels.
Runs of cells with the same style follow. The grid holds up to 262,144 cells. See the
[codec](../../crates/ratspace-component/src/protocol.rs) for the wire format.

## Remote workspaces

These methods operate on the local session. A `target` is a machine and session name, for example `server:work`.

| Method | Parameters | Result |
| --- | --- | --- |
| `workspace.browse` | `target` | Session generation, tabs and pane IDs, titles and kinds |
| `workspace.import` | `target`, optional `tab` or `pane` and `generation` | Session name and imported tab and pane counts |
| `workspace.imports` | None | Targets, transport, connection state, clipboard, forwards, followed tabs and remote-to-local pane IDs |
| `workspace.reconnect` | `target` | Immediate retry for an offline import |
| `workspace.disconnect` | `target` | Removed target |
| `workspace.clipboard` | `enabled`, optional `target` | Update sharing on this host or one import |
| `workspace.forward` | `target`, `port`, `local`, `stop` | Start or stop a loopback listener |

Use the string IDs from `workspace.browse` and pass its `generation` to reject a selection if the remote session restarts. A tab number also works. Omit both selectors to follow the whole workspace.

### Session stream

See [Session architecture](session-architecture.md) for how the host schedules updates and how viewers reconnect.

Send `session.stream` on the private socket to upgrade directly to binary frames. Use `ratspace-client` for the handshake, subscriptions and grid updates. This protocol is experimental.

1. The host writes `RSPC`, a little-endian 16-bit version (1) and 32-bit capability flags. The client replies with the shared capabilities. Both ends require cell updates.
2. Each packet starts with a kind (1 byte), pane ID (8 bytes), wire length and decoded length (4 bytes each). Integers are little-endian. Different lengths indicate an LZ4 block. Channel zero carries session control.
3. Read the workspace description, then subscribe to visible pane IDs and set an image size limit. Apply each binary grid update before acknowledging its pane. The host keeps one update in flight per pane and coalesces changes while waiting.
4. After reconnecting, check the session generation before reusing pane IDs. Discard old grids and subscribe again. Never replay pending input.

The local graphical viewer keeps its separate shared-memory and DMA-BUF path.
