# API and CLI

Control a running desktop from any local shell. Use `ratspace -s work …` to target the [session](sessions.md) named `work`. Add `--json` for scripts.

## Find a pane

```sh
ratspace tab list
ratspace pane list
ratspace app list
```

An asterisk marks the focused row. Use the IDs from these tables in the commands below. IDs last until Ratspace exits.

| Action | Command |
| --- | --- |
| Switch tabs | `ratspace tab focus 2` |
| Reveal a terminal | `ratspace pane focus pane-1` |
| Focus an app | `ratspace app focus app-1` |
| Save a PNG | `ratspace screenshot app-1` or `ratspace screenshot pane-1` |
| Fit the tab in Space | `ratspace mode space --fit` |
| Return to tiles | `ratspace mode multiplexer` |
| Inspect the current pane | `ratspace pane inspect` |
| Check the rendering path, frame counts and cumulative host render time | `ratspace workspace stats` |
| Inspect the desktop | `ratspace workspace snapshot --json` |

## Drive a terminal

Run `ratspace -s work spawn` to open a shell in the active tab, even after
closing the last pane. Use `--tab 3` to pick a tab or `--cwd ~/project` to
choose a directory.

Start a command, answer its prompt and read the output.

```sh
ratspace run --label greet -- sh -c 'echo "Name?"; read -r name; echo "Hello, $name!"'
ratspace send -b greet --submit Ada
ratspace wait greet --timeout 30
ratspace capture -b greet
```

- `send` types text. Add `--submit` for <kbd>Enter</kbd> or use `--key ctrl+c` to interrupt.
- `wait` returns the exit code. A timeout leaves the command running.
- `capture` reads visible text. Both `send` and `capture` target the shell even when an app covers it.

Use [`--resume`](sessions.md#resume-a-command) to offer a restart after reboot.

## Group windows by tab

### Move a window with the keyboard

Press <kbd>Super</kbd>+<kbd>Shift</kbd>+<kbd>1</kbd> through <kbd>9</kbd> to move and follow a pane. Its apps move with it.

### Group panes from a script

Start two panes on tab 3, then move the server to tab 2 without restarting it.

```sh
ratspace run --tab 3 --label server -- python3 -m http.server --bind 127.0.0.1
ratspace spawn --tab 3
ratspace move server --tab 2
```

### Sticky panes

<kbd>Super</kbd>+<kbd>P</kbd> pins a pane to all tabs, including new ones. Press again to keep it here. Closing the pane closes it everywhere.

```sh
ratspace pin pane-1 --tabs 1,3
ratspace pin pane-1 --all
ratspace unpin pane-1
```

### Group apps automatically

Find the exact `app_id` with `ratspace app list --json`. Add rules to [ratspace.toml](configuration.md) and run `ratspace reload`.

```toml
[window_groups]
firefox = 2
discord = [1, 3]
spotify = "*"
```

`"*"` means all tabs. Rules apply to the first window from each shell. An explicit `--tab` wins.

## Snapshots

[Save and reuse a group of panes](snapshots.md) in Space.

```sh
ratspace snapshot save review --panes pane-1,pane-2
ratspace snapshot list
ratspace snapshot duplicate review second
ratspace snapshot restore second
ratspace snapshot delete second
```

## Native components

Run `ratspace component list` to see the [built-in components](components.md). In a Git project with modified files, try connecting Explorer to Diff. Replace the example pane IDs with the ones each command prints.

```sh
ratspace component run explorer --pane pane-1
ratspace component run diff --pane pane-1
ratspace component connect pane-2 pane-3
```

Select a modified file in Explorer to see its patch in Diff. Replace `connect` with `disconnect` to unlink them.

To [paste output](components.md#paste-into-a-terminal-or-app), use the same order. For example, `ratspace component connect pane-2 pane-1` sends Explorer's selection to the original terminal when you press <kbd>Ctrl</kbd>+<kbd>Y</kbd>.

### Test on save

Run these in a project terminal.

```sh
ratspace component run watcher --pane "$RATSPACE_PANE"
ratspace component run runner --pane pane-2
```

In [Watcher](components.md#watcher), enter `**/*.rs` and press <kbd>Enter</kbd>. In [Runner](components.md#runner), type `cargo test` and press <kbd>Ctrl</kbd>+<kbd>A</kbd>. Save a Rust file to run the tests.

### Build a prompt

Connect a browser screenshot to [Prompt Builder](components.md#prompt-builder) in an agent's pane.

```sh
ratspace component run prompt-builder --pane pane-1
ratspace component run window-capture --pane pane-2
ratspace component connect pane-4 pane-3
```

### Component ports

A port is a named input or output. Try sending a path to Explorer from a shell script. Explorer reads the latest value of `file` when it opens. The last command asks it to refresh.

```sh
ratspace component state "$RATSPACE_PANE" file --text "$PWD/README.md"
ratspace component run explorer --pane "$RATSPACE_PANE"
ratspace component signal "$RATSPACE_PANE" refresh
```

Use `ratspace component ports pane-1` to inspect [ports](protocol.md#component-ports). Add `--json` to `component ports` or `component inputs` to read the published values. Follow raw output with `ratspace component watch pane-1 terminal.output` **from another pane**.

## Program status

Report progress to [Notifications](components.md#notifications) from a Ratspace terminal. Outside Ratspace, add `--pane pane-1`.

```sh
ratspace status working "Compiling" --app cargo --progress 37
ratspace status done "Build complete"
```

Use `blocked` for input requests, `error` for failures and `--id` to track separate tasks.

```sh
ratspace status blocked "Deploy?" --id deploy --kind permission
ratspace status clear --id deploy
```

<kbd>Super</kbd>+<kbd>A</kbd> jumps to a pane that needs attention. Add <kbd>Shift</kbd> to return.

### Ask for approval

Run tests only if you approve the request in [Notifications](notifications.md#read-and-respond).

```sh
ratspace ask "Run the UI tests?" && npm test
```

To answer from another pane, find the request number with `ratspace pane inspect pane-1`. Run `ratspace answer pane-1 1 approve` or replace `approve` with `deny`.

## Session costs

[Costs](components.md#costs) reads local Codex and Claude Code logs. Other tools can report **cumulative totals** from their pane.

```sh
ratspace cost report --session-id review --usd 0.125 --input-tokens 500 --output-tokens 80
ratspace cost list
```

Reports replace previous totals for that session and pane. The CLI lists explicit reports only.

## Watch for changes

`ratspace events` prints the workspace followed by one JSON update per line. Use `ratspace timeline` for recent changes.

## Socket protocol

Run `ratspace api list` or see the [JSON-RPC reference](protocol.md).

## Remote workspaces

[Connect over SSH or P2P](remotes.md). Use `-s` to choose the local session that receives the remote tabs.

```sh
ratspace remotes
ratspace remotes server
ratspace -s personal workspace browse server:work
ratspace -s personal workspace import server:work --pane pane-2
ratspace -s personal workspace import server:work --tab 1
ratspace -s personal workspace import server:work
ratspace -s personal workspace imports
ratspace -s personal workspace reconnect server:work
ratspace -s personal workspace disconnect server:work
```

Reconnect retries an offline workspace immediately. Disconnect removes the imported panes and keeps the original session running.
