# Changelog

### ratspace v0.5.0 🐀🌌

Watch [Ratspace First Look](https://www.youtube.com/watch?v=bAwZyfR4qH8) for a hands-on tour of graphical apps, connected components and remote sessions.

- **[Remote desktops](https://ratspace.io/docs/remotes.html#open-the-full-remote-desktop)**: Connect to Ratspace sessions over SSH or encrypted P2P.
- **[Remotes component](https://ratspace.io/docs/components.html#remotes)**: Browse sessions in a live tree, install Ratspace over SSH or [pair devices](https://ratspace.io/docs/remotes.html#pair-devices) with a one-time invitation or QR code.
- **[Remote workflows](https://ratspace.io/docs/remotes.html#use-components-with-remote-panes)**: Inspect remote files, processes and agent costs. Receive notifications and answer approvals locally. Opt in to [clipboard sharing or port forwarding](https://ratspace.io/docs/remotes.html#share-text-or-a-port).
- **[Workspace imports](https://ratspace.io/docs/remotes.html#import-into-your-current-desktop)**: Mix panes, tabs or whole workspaces from multiple local and remote sessions.
- **[TUI frontend](https://ratspace.io/docs/remotes.html#from-an-ssh-terminal)**: Run `ratspace attach work` over SSH to use Space, components and graphical apps in a terminal.
- **[Session architecture](https://ratspace.io/docs/session-architecture.html)**: Multiple viewers can share one session. The [session protocol](https://ratspace.io/docs/protocol.html#session-stream) sends changed cells and scaled app images independently to each viewer.
- **[Pane controls](https://ratspace.io/docs/configuration.html#key-bindings)**: Use `Super+Z` for fullscreen or the fullscreen button in Wayland apps. In the multiplexer, focus panes with `Super+Arrow` and choose split directions with `SplitRight` and `SplitDown` bindings.
- **[Command shortcuts](https://ratspace.io/docs/configuration.html#run-a-command)**: Bind `Exec` to run a background command or `ExecPopup` to toggle a floating program.
- **[Terminal](https://ratspace.io/docs/configuration.html#key-bindings)**: Copy and paste now default to `Ctrl+Alt+C` and `Ctrl+Alt+V`. Shift+click opens highlighted links. Programs in the focused terminal can copy text via OSC 52, even over SSH.
- **[API and CLI](https://ratspace.io/docs/api.html#remote-workspaces)**: Script workspace imports and open a shell in an empty session with [`ratspace -s work spawn`](https://ratspace.io/docs/sessions.html#manage-sessions). CLI help groups commands by task. Lists now use tables.
- **Screen sharing**: Record or share your screen, current tab, a visible pane area or a custom region. TTY sessions use PipeWire and [xdg-desktop-portal-wlr](https://github.com/emersion/xdg-desktop-portal-wlr) 0.8 or newer.
- **[Installation](https://ratspace.io/docs/#install-ratspace)**: `cargo install ratspace` now includes TTY and P2P support by default. A Nix flake is available with `nix run github:orhun/ratspace`.

### ratspace v0.4.0 🐀🌌

- **[Snapshots](https://ratspace.io/docs/snapshots.html)**: Press `Super+S` in Space and draw around panes to save a workflow. Move the group together or use the [Snapshots component](https://ratspace.io/docs/components.html#snapshots) to open a fresh copy. [Share workflows as JSON](https://ratspace.io/docs/snapshots.html#share-a-workflow).
- **[New components](https://ratspace.io/docs/components.html)**: Run tests on save with [Watcher](https://ratspace.io/docs/components.html#watcher) and [Runner](https://ratspace.io/docs/components.html#runner), review changes in [Diff](https://ratspace.io/docs/components.html#diff) or send a screenshot from [Window Capture](https://ratspace.io/docs/components.html#window-capture) to [Prompt Builder](https://ratspace.io/docs/components.html#prompt-builder).
- **[Notifications](https://ratspace.io/docs/components.html#notifications)** replaces Activity. Review [desktop alerts](https://ratspace.io/docs/notifications.html), program reports and [approval requests](https://ratspace.io/docs/api.html#ask-for-approval) in one inbox. Press `Super+A` to jump to a request and `Super+Shift+A` to return.
- **[Space](https://ratspace.io/docs/components.html#connect-panes)**: Cycle across tabs with `Super+H` and `Super+L`, rewire connections from either end and [paste component outputs](https://ratspace.io/docs/components.html#paste-into-a-terminal-or-app) directly into terminals and apps.
- **[Sticky panes](https://ratspace.io/docs/api.html#sticky-panes)**: Press `Super+P` to pin a pane across all tabs or choose specific tabs with the CLI and [window rules](https://ratspace.io/docs/api.html#group-apps-automatically).
- **[Terminal](https://ratspace.io/docs/configuration.html#key-bindings)**: New panes and tabs inherit the current directory. Use `Ctrl+Shift+Space` for Vi mode, `Super+E` to edit scrollback or Ctrl+click to open URLs and file references.
- **[Explorer](https://ratspace.io/docs/components.html#explorer)** replaces Preview and Artifacts with inline file previews, native images and sorting by modification time. [Processes](https://ratspace.io/docs/components.html#processes-and-ports) now shows listening ports.
- **[Desktop](https://ratspace.io/docs/configuration.html#wallpaper)**: Set a wallpaper and pane opacity. Wayland dialogs float over their parent without resizing it. Zooming in Space keeps app layouts stable.
- **[Sessions](https://ratspace.io/docs/sessions.html)**: Closing the window now stops the session by default. Press `Super+D` to detach or set `detach_on_close = true` under `[compositor]`. Every desktop gets a name. Rename or switch sessions from the [picker](https://ratspace.io/docs/sessions.html#switch-sessions).
- **[Shortcut changes](https://ratspace.io/docs/configuration.html#key-bindings)**: Unused tab numbers open an empty tab. `Super+Enter` opens a terminal. `Super+Shift+Enter` switches between an app and its shell. Use `Super+C` for all components, with recent picks first.
- **[Component SDK](https://ratspace.io/docs/component-sdk.html#connect-panes-and-share-data)**: Connect typed state, signals and streams. Render native images, [save component settings](https://ratspace.io/docs/component-sdk.html#snapshot-settings) and [publish or watch ports from the CLI](https://ratspace.io/docs/api.html#component-ports).
- **[Rendering](https://ratspace.io/docs/configuration.html#animations)**: GPU frame sharing, smaller redraws and fewer updates for hidden apps. Set `output.max_fps` to adjust the 60 FPS default. Check the rendering path with `ratspace workspace stats`.
- **[Comparison](https://ratspace.io/docs/comparison.html)**: See how Ratspace fits alongside terminal tools, coding workspaces and Wayland desktops.

### ratspace v0.3.0 🐀🌌

- **[Persistent sessions](https://ratspace.io/docs/sessions.html)**: Start with `ratspace open work`, detach with `Super+D` and reconnect with `ratspace attach work`. Terminals, apps and components keep running on the same machine.
- **[Session recovery](https://ratspace.io/docs/sessions.html#restore-after-a-restart)**: After a reboot, `ratspace open work` restores your layout, directories and component connections. Ratspace asks before resuming agents and saved commands.
- **[Session picker](https://ratspace.io/docs/sessions.html#switch-sessions)**: Switch desktops, reload settings or delete sessions from the CLI or the Sessions component.
- **[Headless mode](https://ratspace.io/docs/sessions.html#run-without-a-display)**: Run a desktop without a display using `ratspace open work --headless`. On a [Linux console](https://ratspace.io/docs/#run-ratspace), `ratspace` now detects TTY mode automatically.
- **[Shortcuts](https://ratspace.io/docs/configuration.html#key-bindings)**: Super is the new default leader. Existing settings take precedence. Move a pane with `Super+Shift` and a tab number or [group apps automatically](https://ratspace.io/docs/api.html#group-windows-by-tab).
- **[Live config reload](https://ratspace.io/docs/configuration.html)**: Tune [animation timings](https://ratspace.io/docs/configuration.html#animations) and two-finger scrolling, then run `ratspace reload` without restarting your apps.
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
- **[Desktop improvements](https://ratspace.io/docs/configuration.html)**: Clipboard support, independent pane font sizes, keyboard move mode and XDG configuration.
- **[New website and documentation](https://ratspace.io/)**: Interactive demos and a visual tour of the architecture.
