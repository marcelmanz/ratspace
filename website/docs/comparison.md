# Comparison

Ratspace manages shells and Wayland windows in the same tabs.

![Ratspace sits where terminal workspaces, coding workspaces and desktop environments overlap.](comparison.svg)

See the [frequently asked questions](faq.md).

## Coding workspaces

| Tool | Where you work | What you can do |
| --- | --- | --- |
| [Ratspace](components.md) | Terminals, apps and components | Connect panes to run tests on save and review changes in [Diff](components.md#diff) |
| [Terminal Graph](https://terminalgraph.com/) | A canvas on macOS | Connect terminal and browser nodes and let an agent control them over MCP |
| [cmux](https://cmux.com/) | Split panes and vertical tabs | Keep an agent chat beside Chromium and see which tab needs attention |
| [Warp](https://www.warp.dev/terminal) | A terminal with a code editor | Review the agent's changes and send comments back for another pass |
| [Zed](https://zed.dev/blog/terminal-threads) | A code editor with terminal threads | Track CLI agents and running builds alongside agent conversations |
| [Wave Terminal](https://www.waveterm.dev/) | A terminal workspace | Open a web view beside a shell and edit files in the same workspace |

## Terminal workspaces

| Tool | Session host | Reattach and mobile access |
| --- | --- | --- |
| [Ratspace](sessions.md) | Linux (Wayland or [headless](sessions.md#run-without-a-display)) | Locally or over [SSH and P2P](remotes.md). iOS and Android planned. |
| [Tern](https://github.com/stencil-hq/tern) | macOS, Linux, Windows | Desktop or browser. [iPhone and iPad via TestFlight, Android via APK](https://docs.stencil.so/tern/guides/mobile.html) |
| [Rex](https://www.superlogical.com/rex/docs/what-is-rex) | macOS, Linux, FreeBSD, Windows | SSH or Tailscale. iPhone and iPad. |
| [Herdr](https://herdr.dev/core/) | macOS, Linux, Windows | Locally or over SSH, including [iPhone, iPad and Android](https://herdr.dev/mobile/) |
| [Zellij](https://zellij.dev/documentation/installation.html) | Linux, macOS, Windows | [Terminal](https://zellij.dev/documentation/cli-actions.html#detach) or [web browser](https://zellij.dev/documentation/web-client.html) |
| [tmux](https://github.com/tmux/tmux) | Linux, macOS, BSD and other Unix systems | [Attach](https://github.com/tmux/tmux/wiki/Getting-Started#attaching-and-detaching) on the host or use an SSH app |

## Desktop environments and window managers

| Project | Display | How you arrange windows |
| --- | --- | --- |
| [Ratspace](./#try-it-out) | Wayland | Tile apps alongside terminals or arrange them freely in Space |
| [Sway](https://swaywm.org/) | Wayland | Split, stack or tab windows |
| [Hyprland](https://wiki.hypr.land/configuring/layouts/) | Wayland | Choose a dwindle, master, scrolling or monocle layout |
| [niri](https://github.com/niri-wm/niri) | Wayland | Scroll horizontally through columns |
| [Emacs + EXWM](https://github.com/emacs-exwm/exwm) | X11 | Manage graphical apps alongside editor buffers in Emacs |
| [ratpoison](https://ratpoison.sourceforge.net/docs/Commands.html) | X11 | Split the screen into frames and switch windows by number |
