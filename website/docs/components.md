# Components

A component is a small program with its own pane. It can use data from a terminal, a graphical app or another component.

In a Git project, connect **Explorer** to **Diff**. Explorer sends the path of the selected file to Diff. As you move through modified files, the patch updates beside the file list.

<div id="component-picker"></div>

<div class="component-start">
<section>

## Open a component

Press <kbd>Super</kbd>+<kbd>C</kbd>. Browse with the arrows or search with <kbd>/</kbd>. Press <kbd>Enter</kbd> to open a component connected to the focused pane.

</section>
<section>

## Connect panes

In Space (<kbd>Super</kbd>+<kbd>Space</kbd>), drag **⊕** from sender to receiver. Drag from an unconnected local pane to empty Space to choose a component. Yellow dots show updates. Click **⊖**, then a new pane to reconnect or empty space to disconnect.

</section>
</div>

## Try it with two apps

1. Open a browser and a chat app in separate panes. Click the chat's message box.
2. Focus the browser and open **Window Capture**. It takes a screenshot.
3. In Space, drag **⊕** from Window Capture to the chat pane. If the app accepts pasted images, the screenshot appears in your draft.

## How panes share updates

| Kind | What the receiver gets | Example |
| --- | --- | --- |
| State | The latest value, even if you connect later | Explorer's selected file |
| Signal | An event after you connect | Watcher reports a save |
| Stream | New output as it arrives | Runner's test log |

In Notifications, Processes and Costs, press <kbd>Tab</kbd> to switch between connected panes and the **workspace** (all panes in this session).

<details id="component-ports">
<summary>Component inputs and outputs</summary>

| Component | Input | Output |
| --- | --- | --- |
| [Watcher](#watcher) | Directory and glob | Watched root and file changes (signal) |
| [Runner](#runner) | Root, file changes or run signal | Logs (streams), latest output, errors and exit signal |
| [Window Capture](#window-capture) | App, terminal or capture trigger | PNG screenshot |
| [Prompt Builder](#prompt-builder) | Files, screenshots, diffs, logs or text | Reviewed prompt |
| [Diff](#diff) | Git changes, files, text or screenshots | Patch or image comparison |
| [Explorer](#explorer) | Directory, file, screenshot, diff or refresh signal | Selected path and refresh signal |
| [Notifications](#notifications) | Alerts, reports and requests | Dismissals and replies |
| [Worktrees](#worktrees) | Git repository | Terminal in a worktree |
| [Processes and ports](#processes-and-ports) | Panes or workspace | Processes and listening ports |
| [Costs](#costs) | Usage reports | Token counts and cost estimates |
| [Snapshots](#snapshots) | Selected panes | Reusable workflow |
| [Sessions](#sessions) | Running and saved desktops | Attached session |
| [Remotes](#remotes) | SSH hosts and paired devices | Live panes, tabs or workspaces |

</details>

### Paste into a terminal or app

Connect the component to the destination pane. **Window Capture** pastes immediately. **Prompt Builder** waits for review.

Press <kbd>Ctrl</kbd>+<kbd>Y</kbd> to paste from **Explorer** (selected file), **Diff** (patch), **Runner** (last output) or **Watcher** (directory).

Terminals receive file paths for attachments. If the destination app didn't get focus, switch to it and press <kbd>Ctrl</kbd>+<kbd>V</kbd>.

## Automate a project

### Watcher

Try `**/*.rs !**/generated/**` to watch Rust files outside generated directories. <kbd>Enter</kbd> starts or pauses watching. Watcher respects `.gitignore` and `.ignore`.

<div class="component-demo" data-example="watcher"></div>

### Runner

With Watcher focused, open Runner. Type `cargo test` or choose a preset with <kbd>Tab</kbd>. Press <kbd>Enter</kbd> to run once.

To run on each matching save, press <kbd>Ctrl</kbd>+<kbd>A</kbd> while editing or <kbd>a</kbd> after a run. Press <kbd>Esc</kbd> to stop the command and turn off auto-run.

<div class="component-demo" data-example="runner"></div>

## Work with an agent

### Window Capture

Connect a pane for an instant screenshot. <kbd>Tab</kbd> switches targets, <kbd>Enter</kbd> captures again and <kbd>a</kbd> captures changes.

<div class="component-demo" data-example="window-capture"></div>

Press <kbd>r</kbd> to crop. Move with the arrows and hold <kbd>Shift</kbd> to resize.

### Prompt Builder

Connect an agent terminal and Window Capture. Type `Explain {{screenshot}}`. Review opens when all inputs are ready. Press <kbd>?</kbd> for examples or <kbd>Ctrl</kbd>+<kbd>T</kbd> for templates.

<div class="component-demo" data-example="prompt-builder"></div>

Check the destination before sending. A connection from Prompt Builder sets the destination. Otherwise, press <kbd>Tab</kbd> to choose one. In review, <kbd>Enter</kbd> pastes a draft.

**<kbd>Ctrl</kbd>+<kbd>P</kbd> submits once when the inputs are ready.** A shell may execute the prompt as a command.

### Notifications

Review messages and [approvals](api.md#ask-for-approval) with <kbd>Enter</kbd>. Press <kbd>s</kbd> for [banner settings](notifications.md#visibility).

<div class="component-demo" data-example="notifications"></div>

### Diff

Review Git changes or compare two files, text sources or screenshots. <kbd>b</kbd> pins a baseline. <kbd>g</kbd> returns to Git.

<div class="component-demo" data-example="diff"></div>

## Explore a project

### Explorer

Browse the terminal's directory. <kbd>Enter</kbd> previews text, Markdown and images. <kbd>Esc</kbd> goes back. Use <kbd>c</kbd> for Git changes and <kbd>d</kbd> for a diff.

<div class="component-demo" data-example="explorer"></div>

### Worktrees

Press <kbd>Enter</kbd> to open a terminal in the selected Git worktree.

<div class="component-demo" data-example="worktrees"></div>

## Monitor your workspace

### Processes and ports

Check memory use. Press <kbd>p</kbd> to see which processes own each port.

<div class="component-demo" data-example="processes-and-ports"></div>

### Costs

Track Codex and Claude Code token usage, estimated costs and [reported totals](api.md#session-costs).

<div class="component-demo" data-example="costs"></div>

## Snapshots

[Save a group of panes](snapshots.md) with <kbd>n</kbd>. Press <kbd>Enter</kbd> to open a fresh copy.

<div class="component-demo" data-example="snapshots"></div>

## Sessions

[Switch desktops](sessions.md#switch-sessions) while your programs keep running.

<div class="component-demo" data-example="sessions"></div>

## Clipboard

Press <kbd>Super</kbd>+<kbd>Y</kbd> to search [text you copied](configuration.md#clipboard-history). <kbd>Enter</kbd> copies an entry again and <kbd>Delete</kbd> removes it.

<div class="component-demo" data-example="clipboard"></div>

Type words in any order to filter. Search covers the first 1 KiB of each entry.

Copies marked as sensitive by a password manager stay inside Ratspace and aren't saved.

## Remotes

Press <kbd>n</kbd> to add a [remote machine](remotes.md) or <kbd>S</kbd> to show SSH aliases. Select a pane and press <kbd>Enter</kbd> to import or focus it. Press <kbd>?</kbd> for shortcuts or <kbd>e</kbd> to [name and color a machine](remotes.md#give-a-machine-a-name-and-color).

<div class="component-demo" data-example="remotes"></div>

## Create a component

Use the [CLI](api.md#component-ports) to send data from a script. To build a pane with its own interface, use the [component SDK](component-sdk.md) with [Ratatui](https://ratatui.rs/) and [ratcn](https://ratcn.com/).
