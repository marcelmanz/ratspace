# Components

Components are interactive panes. For example, you can connect Explorer to
Preview to read files as you browse a project. All built-in components ship in
the `ratspace` binary. You can launch them from any directory.

<div class="component-grid">
<section>

## Open a component

Press <kbd>Leader</kbd>+<kbd>C</kbd> to open the picker for the focused pane. Use <kbd>j</kbd> and <kbd>k</kbd>
to move down and up. Press <kbd>l</kbd> or <kbd>Enter</kbd> to open the selection, or click
a result. The selected component replaces the picker. Press <kbd>h</kbd> or <kbd>Esc</kbd>
to close the picker without opening a component.

Press <kbd>/</kbd> to search by name or description. Use <kbd>Tab</kbd> to move through
matches and <kbd>Enter</kbd> to open one. <kbd>Esc</kbd> clears the search and returns to
navigation with the same component highlighted. Customize the shortcut under
`[bindings.multiplexer]` with `action = "ToggleComponent", component = "picker"`.

The component opens beside your program, which keeps running.

</section>

[![Component picker with Explorer selected](../components/picker.png)](../components/picker.png)

<section>

## Connect panes

In Space, hover over the middle of a pane's edge. Drag **⊕** to a component.
Repeat to disconnect, or press <kbd>Esc</kbd> to cancel.

You can link several panes. When the last one closes, only components in
the workspace view stay open.

</section>
</div>

## Explore a project

<div class="component-grid">
<section>

### Explorer

[![Explorer showing Git changes in a project tree](../components/explorer.png)](../components/explorer.png)

Press <kbd>Leader</kbd>+<kbd>E</kbd> to browse the terminal's current directory. Try `cd src` in
the terminal. Explorer follows along. Press <kbd>c</kbd> to see changes and <kbd>d</kbd>
to view a diff.

</section>
<section>

### Preview

[![Preview rendering a Markdown checklist and table](../components/preview.png)](../components/preview.png)

Press <kbd>p</kbd> on a file in Explorer. Preview follows your selection and reloads
the file when it changes. It supports plain text, Markdown and JSON.

</section>
<section>

### Artifacts

[![Artifacts listing recently changed files and their sizes](../components/artifacts.png)](../components/artifacts.png)

Find the files a build or agent just changed. Artifacts lists modified and
untracked files, newest first. Press <kbd>Enter</kbd> to preview one.

</section>
<section>

### Worktrees

[![Worktrees showing Git branches and checkout paths](../components/worktrees.png)](../components/worktrees.png)

Select a Git worktree and press <kbd>Enter</kbd> to open a terminal there in a new
tab. Your current checkout stays on the same branch.

</section>
</div>

## Monitor your workspace

Press <kbd>Tab</kbd> in any of these components to switch between the linked panes
and the whole workspace. Press <kbd>Enter</kbd> on a row to focus its pane.

<div class="component-grid">
<section>

### Activity

[![Activity showing an approval request and build progress](../components/activity.png)](../components/activity.png)

Press <kbd>Leader</kbd>+<kbd>A</kbd> to see which tasks need your attention. Activity shows
[status reports](api.md#program-status) from programs, with blocked tasks first.

</section>
<section>

### Costs

[![Costs showing a session breakdown and token counts](../components/costs.png)](../components/costs.png)

Track Codex and Claude Code sessions from local logs. **≈** marks an estimate.
For other tools, [report session totals](api.md#session-costs).

</section>
<section>

### Ports

[![Ports showing Python services listening on localhost](../components/ports.png)](../components/ports.png)

Press <kbd>Leader</kbd>+<kbd>P</kbd> to see which ports a program uses. With Firefox in front,
you'll see its connections. Switch to the terminal to see the shell's services.

</section>
<section>

### Processes

[![Processes showing process IDs, state and memory use](../components/processes.png)](../components/processes.png)

See which processes a command started and how much memory each one uses.
Press <kbd>r</kbd> to refresh the list.

</section>
</div>

## Sessions

[![Sessions showing live and saved desktops](../components/sessions.png)](../components/sessions.png)

Switch [local sessions](sessions.md#switch-sessions) in the same window or console.
Click a detached session to resume it or a saved one to restore its layout.
Press <kbd>n</kbd> to create a session or <kbd>d</kbd> to [delete one](sessions.md#delete-a-session).
You can also open the switcher with `ratspace component run sessions`.

## Create a component

Run these commands in a Ratspace terminal to open a counter you can click.

```sh
"$RATSPACE_BIN" component new my-panel
"$RATSPACE_BIN" component run my-panel
```

[Build your own component](component-sdk.md) with Ratatui and [ratcn](https://ratcn.com/).
