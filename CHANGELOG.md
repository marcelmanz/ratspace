# Changelog

### ratspace v0.3.0 🐀🌌

- **[Persistent sessions](https://ratspace.io/docs/sessions.html)** keep terminals, graphical apps and components running after you detach with `Leader+D`.
- The **[session switcher](https://ratspace.io/docs/sessions.html#switch-sessions)** lets you switch desktops from the CLI or the Sessions component.
- **[Live config reload](https://ratspace.io/docs/sessions.html#reload-settings)** applies edits with `ratspace reload` or `r` in the session picker.
- **[Session resurrection](https://ratspace.io/docs/sessions.html#restore-after-a-restart)** restores tabs, layouts, directories, Space positions and component connections after a reboot.
- **[Command recovery](https://ratspace.io/docs/sessions.html#resume-a-command)** asks before resuming Codex, Claude Code or commands saved with `--resume`.
- **[Headless mode](https://ratspace.io/docs/sessions.html#run-without-a-display)** runs desktops without a display. Detached sessions use less CPU and memory.
- **[Automatic TTY detection](https://ratspace.io/docs/#run-ratspace)** lets you skip `--tty` on Linux consoles. Press `Enter` to start or `q` to quit at the splash screen.
- The **[component picker](https://ratspace.io/docs/components.html#open-a-component)** supports `hjkl` navigation and `/` search. [Connections](https://ratspace.io/docs/components.html#connect-panes) light up as data moves between panes.

### ratspace v0.2.0 🐀🌌

- **[Native components](https://ratspace.io/docs/components.html)**: Explorer, Preview, Activity, Costs, Processes, Ports, Artifacts and Worktrees.
- **[Connected workflows](https://ratspace.io/docs/components.html#connect-panes)**: Drag connections between panes and components to share live data.
- **[Component SDK](https://ratspace.io/docs/component-sdk.html)**: Build your own desktop components with [Ratatui](https://ratatui.rs/) and [ratcn](https://ratcn.com/).
- **[Workspace API and CLI](https://ratspace.io/docs/api.html)**: Control your desktop programmatically, run commands, capture output and subscribe to events.
- **[Program status](https://ratspace.io/docs/api.html#program-status)**: Report progress, errors and attention requests directly from programs.
- **[Desktop improvements](https://ratspace.io/docs/#configuration)**: Clipboard support, independent pane font sizes, keyboard move mode and XDG configuration.
- **[New website and documentation](https://ratspace.io/)**: Interactive demos and a visual tour of the architecture.
