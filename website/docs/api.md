# Workspace API and CLI

Ratspace starts its API when you open the desktop. You can use the CLI from
any shell on the same machine. For a [named session](sessions.md),
add `-s NAME` before the command.

If you started Ratspace with `cargo run`, run this in a Ratspace terminal
to try the examples.

```sh
alias ratspace='"$RATSPACE_BIN"'
```

## Reload settings

Run `ratspace reload` in the current desktop or `ratspace -s work reload` from
another terminal. The running desktop reads its own [config file](./#configuration).

## Find a pane

```sh
ratspace tab list
ratspace pane list
ratspace app list
```

Use the IDs from the lists in place of `pane-1` and `app-1`. IDs last until
Ratspace exits. You can also focus a tab by its number.

| To | Run |
| --- | --- |
| Switch to the second tab | `ratspace tab focus 2` |
| Reveal a terminal | `ratspace pane focus pane-1` |
| Bring a window forward | `ratspace app focus app-1` |
| Fit the current tab in Space | `ratspace mode space --fit` |
| Tile the panes again | `ratspace mode multiplexer` |
| Inspect the current pane | `ratspace pane inspect` |
| Get the entire workspace | `ratspace workspace snapshot --json` |

## Group windows by tab

Press <kbd>Super</kbd>+<kbd>Shift</kbd>+<kbd>3</kbd> to move the focused pane
to tab 3 and follow it. Ratspace creates the tab if needed. An app moves
with its shell.

To start a server and a shell side by side, run both in the same tab.

```sh
ratspace run --tab 3 --label server -- python3 -m http.server
ratspace run --tab 3 -- sh
```

Move a running command by label, a pane by ID or a window by ID.

```sh
ratspace move server --tab 2
ratspace move pane-1 --tab 2
ratspace move app-1 --tab 2
```

To group apps automatically, find their exact `app_id` with
`ratspace app list --json`. Add rules to [ratspace.toml](./#configuration)
and run `ratspace reload`.

```toml
[window_groups]
firefox = 2
discord = 3
```

Rules apply when the first window opens from a Ratspace shell.
They leave existing windows in place. An explicit `run --tab` takes priority.

## Drive a terminal

Start a command in a new tab, answer its prompt and read the result.

```sh
ratspace run --label greet -- sh -c 'echo "Name?"; read -r name; echo "Hello, $name!"'
ratspace send -b greet --submit Ada
ratspace wait greet --timeout 30
ratspace capture -b greet
```

You should see `Hello, Ada!`. The label lets you refer to the same command
after it exits. Use the pane ID if you plan to reuse the label.

- `send` types one line. Use `--submit` for <kbd>Enter</kbd> or `--key ctrl+c` for <kbd>Ctrl</kbd>+<kbd>C</kbd>.
- `wait` returns the command's exit code. A timeout leaves it running.
- `capture` reads visible text. If a graphical app covers the terminal,
  `send` and `capture` still target the terminal underneath.

In a named session, [use `run --resume`](sessions.md#resume-a-command) to
save the command and ask before running it again after a restart.

## Native components

Open [Explorer and Preview](components.md#explore-a-project) beside the same pane.

```sh
ratspace component run explorer --pane pane-1
ratspace component run preview --pane pane-1
```

Use the two IDs printed above. If Explorer is `pane-2` and Preview is
`pane-3`, connect them with these commands.

```sh
ratspace component connect pane-2 pane-3
ratspace component inputs pane-3
```

Select a file in Explorer. Preview now follows your selection. Run
`ratspace component disconnect pane-2 pane-3` to remove the link.

Use `ratspace component list` for all built-ins. To monitor every pane,
try `ratspace component run activity --scope workspace`.

## Program status

Press <kbd>Super</kbd>+<kbd>A</kbd> to open Activity. Run this in the original Ratspace terminal
and watch the build go from 37% to complete.

```sh
(
  ratspace status working "Compiling" --app cargo --progress 37
  sleep 3
  ratspace status done "Build complete"
)
```

Use `blocked` to request input, `error` to report a failure and `idle` to
mark a task as inactive. Track multiple tasks with `--id`.

```sh
ratspace status blocked "Deploy?" --id deploy --kind permission
ratspace status clear --id deploy
```

Outside Ratspace, pass `--pane pane-1` to choose a terminal.

## Session costs

[Costs](components.md#costs) reads local Codex and Claude Code logs.
If several Codex sessions share a directory, use `codex resume <session-id>`
to pick one. For other tools, report **cumulative** totals from their pane.

```sh
ratspace cost report --session review --usd 0.125 --input-tokens 500 --output-tokens 80
ratspace cost list
```

Each report replaces the previous totals for that session in that pane.
The CLI lists explicit reports only.

## Watch for changes

Run `ratspace events` and open a pane. You'll get the initial workspace,
then one JSON update per line. Use `ratspace timeline` for recent changes.

## Socket protocol

Add `--json` to a command for scripts. To use the API directly, see the
[JSON-RPC reference](protocol.md) or run `ratspace api list`.
