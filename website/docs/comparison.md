# Comparison

Ratspace is both a terminal multiplexer and a Wayland desktop for Linux.

## Terminal workspaces

| Tool | What runs in a pane? | Can I reattach? |
| --- | --- | --- |
| Ratspace | A terminal, a Wayland app or a [Ratatui component](components.md) | Yes, [reattach locally](sessions.md) or [restore a layout](sessions.md#restore-after-a-restart) after reboot. |
| [Rex](https://www.superlogical.com/rex/docs/what-is-rex) | A terminal block on a Rex server | Yes, even over SSH or Tailscale. |
| [Zellij](https://zellij.dev/documentation/cli-actions.html#detach) | A terminal or a [Wasm plugin](https://zellij.dev/documentation/plugins.html) | Yes, from a terminal or [browser](https://zellij.dev/documentation/web-client.html). |
| [tmux](https://github.com/tmux/tmux/wiki/Getting-Started#attaching-and-detaching) | A terminal | Yes, with `tmux attach` on the host. |

## Platforms

| Workspace | Where sessions run | Mobile access |
| --- | --- | --- |
| Ratspace | Linux (Wayland), [headless](sessions.md#run-without-a-display) | iOS and Android planned |
| [Rex](https://www.superlogical.com/rex/docs/what-is-rex) | macOS, Linux, FreeBSD, Windows | iOS app for iPhone and iPad |
| [Zellij](https://zellij.dev/documentation/installation.html) | Linux, macOS, Windows | [Web client](https://zellij.dev/documentation/web-client.html) |
| [tmux](https://github.com/tmux/tmux) | Linux, macOS, BSD and other Unix systems | Via an SSH app |

## Wayland desktops

| Desktop | Run `firefox` in a shell | Layout |
| --- | --- | --- |
| [Ratspace](./#try-it-out) | Switch between Firefox and its shell in one pane. | Tile panes or drag them around in Space. |
| [Sway](https://swaywm.org/) | Firefox opens in a separate window. | Split, stack or tab windows. |
| [Hyprland](https://wiki.hypr.land/configuring/layouts/) | Firefox opens in a separate window. | Dwindle, master, scrolling or monocle. |
| [niri](https://github.com/niri-wm/niri) | Firefox opens in a new column by default. | Scroll sideways through columns. |
