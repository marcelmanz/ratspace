# Changelog

### ratspace v0.3.0 🐀🌌

- **[Persistent sessions](https://ratspace.io/docs/sessions.html)** keep terminals, graphical apps and components running. Start with `ratspace open work`, detach with `Super+D` and return with `ratspace attach work`.
- **[Session recovery](https://ratspace.io/docs/sessions.html#restore-after-a-restart)** restores layouts, directories, Space positions and component connections after a reboot. Ratspace [asks before resuming](https://ratspace.io/docs/sessions.html#resume-a-command) agents and saved commands.
- The **[session picker](https://ratspace.io/docs/sessions.html#switch-sessions)** lets you switch, reload or [delete sessions](https://ratspace.io/docs/sessions.html#delete-a-session) from the CLI or the Sessions component.
- **[Headless mode](https://ratspace.io/docs/sessions.html#run-without-a-display)** runs desktops without a display. On a [Linux console](https://ratspace.io/docs/#run-ratspace), plain `ratspace` now detects TTY mode automatically.
- **[Super is the new default leader](https://ratspace.io/docs/#configuration)** across all modes. Existing leader settings still take precedence.
- **[Window grouping](https://ratspace.io/docs/api.html#group-windows-by-tab)** lets you move a pane to another tab with `Super+Shift` and a number from 1 to 9, script tab layouts or group apps automatically by Wayland app ID.
- **[Graphical apps](https://ratspace.io/docs/#graphical-apps)** now open child dialogs in linked panes. Firefox extension popups stay inside the browser and Electron apps like Discord detect Wayland.
- **[Live config reload](https://ratspace.io/docs/sessions.html#reload-settings)** applies edits with `ratspace reload`. Tune [animation timings](https://ratspace.io/docs/#animations) and two-finger scrolling without restarting.
- The **[component picker](https://ratspace.io/docs/components.html#open-a-component)** supports `hjkl` and `/` search. Built-ins launch from any directory and [connections](https://ratspace.io/docs/components.html#connect-panes) light up as data moves.
- **Rendering** is faster for terminal text and the Space starfield. Apps using enhanced keyboard input can distinguish `Shift+Enter` from `Ctrl+Enter`.
- **[Building Ratspace](https://ratspace.io/docs/#install-ratspace)** now requires Rust 1.101 or newer.

### ratspace v0.2.0 🐀🌌

- **[Native components](https://ratspace.io/docs/components.html)**: Explorer, Preview, Activity, Costs, Processes, Ports, Artifacts and Worktrees.
- **[Connected workflows](https://ratspace.io/docs/components.html#connect-panes)**: Drag connections between panes and components to share live data.
- **[Component SDK](https://ratspace.io/docs/component-sdk.html)**: Build your own desktop components with [Ratatui](https://ratatui.rs/) and [ratcn](https://ratcn.com/).
- **[Workspace API and CLI](https://ratspace.io/docs/api.html)**: Control your desktop programmatically, run commands, capture output and subscribe to events.
- **[Program status](https://ratspace.io/docs/api.html#program-status)**: Report progress, errors and attention requests directly from programs.
- **[Desktop improvements](https://ratspace.io/docs/#configuration)**: Clipboard support, independent pane font sizes, keyboard move mode and XDG configuration.
- **[New website and documentation](https://ratspace.io/)**: Interactive demos and a visual tour of the architecture.
