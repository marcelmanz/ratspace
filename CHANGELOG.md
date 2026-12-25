# Changelog

### ratspace v0.3.0 🐀🌌

- **[Persistent sessions](https://ratspace.io/docs/sessions.html)**: Start with `ratspace open work`, detach with `Super+D` and reconnect with `ratspace attach work`. Terminals, apps and components keep running on the same machine.
- **[Session recovery](https://ratspace.io/docs/sessions.html#restore-after-a-restart)**: After a reboot, `ratspace open work` restores your layout, directories and component connections. Ratspace asks before resuming agents and saved commands.
- **[Session picker](https://ratspace.io/docs/sessions.html#switch-sessions)**: Switch desktops, reload settings or delete sessions from the CLI or the Sessions component.
- **[Headless mode](https://ratspace.io/docs/sessions.html#run-without-a-display)**: Run a desktop without a display using `ratspace open work --headless`. On a [Linux console](https://ratspace.io/docs/#run-ratspace), `ratspace` now detects TTY mode automatically.
- **[Shortcuts](https://ratspace.io/docs/#key-bindings)**: Super is the new default leader. Existing settings take precedence. Move a pane with `Super+Shift` and a tab number or [group apps automatically](https://ratspace.io/docs/api.html#group-windows-by-tab).
- **[Live config reload](https://ratspace.io/docs/#configuration)**: Tune [animation timings](https://ratspace.io/docs/#animations) and two-finger scrolling, then run `ratspace reload` without restarting your apps.
- **Wayland apps**: Child dialogs open in linked panes. Firefox extension popups stay inside the browser. Electron apps can detect the Wayland session.
- **[Components](https://ratspace.io/docs/components.html#open-a-component)**: Search with `/`, navigate with `hjkl` and see data travel along [connections](https://ratspace.io/docs/components.html#connect-panes). Built-ins launch from any directory.
- **Desktop**: The splash screen now accepts `Enter` and `q`. Terminal text and stars render faster. Apps with enhanced keyboard input can distinguish `Shift+Enter` from `Ctrl+Enter`.
- **[Website](https://ratspace.io/)**: Watch Ratspace launch from a TTY and try a [coding agent workflow](https://ratspace.io/#components) with connected components.
- **[Building from source](https://ratspace.io/docs/#install-ratspace)**: Ratspace now requires Rust 1.101 or newer.

### ratspace v0.2.0 🐀🌌

- **[Native components](https://ratspace.io/docs/components.html)**: Explorer, Preview, Activity, Costs, Processes, Ports, Artifacts and Worktrees.
- **[Connected workflows](https://ratspace.io/docs/components.html#connect-panes)**: Drag connections between panes and components to share live data.
- **[Component SDK](https://ratspace.io/docs/component-sdk.html)**: Build your own desktop components with [Ratatui](https://ratatui.rs/) and [ratcn](https://ratcn.com/).
- **[Workspace API and CLI](https://ratspace.io/docs/api.html)**: Control your desktop programmatically, run commands, capture output and subscribe to events.
- **[Program status](https://ratspace.io/docs/api.html#program-status)**: Report progress, errors and attention requests directly from programs.
- **[Desktop improvements](https://ratspace.io/docs/#configuration)**: Clipboard support, independent pane font sizes, keyboard move mode and XDG configuration.
- **[New website and documentation](https://ratspace.io/)**: Interactive demos and a visual tour of the architecture.
