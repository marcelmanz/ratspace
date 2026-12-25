# Build a component

A native component runs as a separate program. Ratspace sends it input and
displays the cells it draws with Ratatui. There's no shell or PTY in the pane.

## Run the counter

In a Ratspace terminal, create a project from the
[counter example](../../crates/ratspace-component/examples/counter.rs).
If you installed a release binary, clone [Ratspace](https://github.com/orhun/ratspace)
and add `--sdk /path/to/ratspace/crates/ratspace-component` to the first command.

```sh
"$RATSPACE_BIN" component new my-panel
"$RATSPACE_BIN" component run my-panel
```

Click the button or press <kbd>Enter</kbd>. Try changing its label in `my-panel/src/main.rs`,
then run the second command again. The counter resets in the same pane.
If the build fails, the previous version keeps running.

To try the component in a regular terminal, run `cargo run` inside `my-panel`.
Press <kbd>Ctrl</kbd>+<kbd>C</kbd> to exit the preview.

The generated project uses the SDK in your checkout. Keep that directory in place.

> Only run components you trust. They have the same permissions as your shell.

## Draw a widget

Replace `my-panel/src/main.rs` with this example. It combines a Ratatui
paragraph with a [ratcn](https://ratcn.com/) progress bar.

```rust
use ratspace_component::prelude::*;

struct Build;

impl Component for Build {
    fn render(&mut self, buffer: &mut Buffer) {
        let [title, bar] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(buffer.area);
        Paragraph::new("Building Ratspace").bold().render(title, buffer);
        ProgressWidget::new(0.75).render(bar, buffer);
    }
}

fn main() -> std::io::Result<()> {
    run(Build)
}
```

| Method | When to use it |
| --- | --- |
| `render` | Draw the pane. The SDK sends only changed cells. |
| `event` | Handle keyboard, mouse, paste, focus and resize events. |
| `tick` | Check for updates between input events. |

Return `true` from `event` or `tick` to redraw. Mouse coordinates start at
`(0, 0)` in the pane's content area. For interactive [ratcn](https://ratcn.com/) controls, see how
the counter pairs `render_into` with `handle_event`.

Call `workspace::set_title("README.md")?` when the selected file changes.
The caption appears next to the component name. Pass `""` to clear it.

Use stderr for logs. The SDK uses stdin and stdout for its
[display protocol](protocol.md#display-protocol).

## Connect panes and share data

Explorer publishes a path whenever you select a file. Preview reads that
path from its inputs. To send a path from your component, run
`cargo add serde_json` inside `my-panel` and add this function.

```rust
fn select_file(path: &str) -> std::io::Result<()> {
    workspace::publish(&serde_json::json!({"file": path}))
}
```

Pass an absolute path. Each update replaces the previous value (up to 8 KiB).

- Read `workspace::inputs()?` in `tick` for each source's directory and latest value.
- Store `Scope::current()` at startup. Call `scope.snapshot()?` for the panes, apps and tabs.
- To switch views, call `Scope::Workspace.activate()?` or `Scope::Pane.activate()?`
  before updating the stored scope.

Scope controls which data the SDK requests. Your component still has access
to the [workspace API](api.md).

## Give an agent a task

Try this prompt in an agent running inside Ratspace.

> Create a component with `"$RATSPACE_BIN" component new git-summary`.
> Edit its `src/main.rs` to show the current branch and changed file count.
> Run `"$RATSPACE_BIN" component run git-summary --json`, then use the returned
> pane ID with `"$RATSPACE_BIN" component inspect ID` to verify the result.

The CLI waits up to five seconds for the first frame. If it times out, check
`ratspace pane list` before retrying. The component may still be starting.

## Add a shortcut

In [your config](./#configuration), add a binding to the `keys` array
under `[bindings.multiplexer]`. If you don't have a `keys` array yet, copy it
from the [default config](../../crates/ratspace/config/ratspace.toml) to keep
the other shortcuts. Use the executable path from `component run --json`.

```toml
{ key = "u", action = "ToggleComponent", component = "/absolute/path/to/my-panel" },
```

Run `ratspace reload`. With the default leader, <kbd>Super</kbd>+<kbd>U</kbd> now opens and closes your component.
