# FAQ

## Why use Ratspace instead of Sway and tmux?

With Sway and tmux, you split a terminal in tmux and move a browser in Sway. In Ratspace, the same shortcuts work on both panes. When you [detach](sessions.md), the browser stays in the session alongside your shells.

If you only need persistent shells, tmux or Zellij may already cover your needs.

## Is it like EXWM?

Yes. [EXWM](https://github.com/emacs-exwm/exwm) manages X windows as Emacs buffers. Ratspace manages Wayland windows as panes in a terminal multiplexer.

Launch a browser from a shell and it takes over that pane. Press <kbd>Super</kbd>+<kbd>Shift</kbd>+<kbd>Enter</kbd> to switch between the two while both are running.

## How does it compare to Rex or Herdr?

Like [Rex](https://www.superlogical.com/rex/docs/what-is-rex) and [Herdr](https://herdr.dev/core/), Ratspace lets you reconnect to running terminals. Ratspace also acts as the Wayland compositor. A regular Linux app like Firefox can run inside the same remote session as your editor. [Compare platforms and clients](comparison.md#terminal-workspaces).

## Do I have to replace my desktop?

No. [Run Ratspace in a window](./#run-ratspace) on Linux. Panes tile by default. Press <kbd>Super</kbd>+<kbd>Space</kbd> if you want to arrange them freely.

## What do the arrows between panes do?

Follow an arrow to see where a component sends data. For example, **Watcher** sends a list of changed files to **Runner**, which can [run your tests on save](api.md#test-on-save).

## Can I connect any two programs?

You need a component that can read what one app provides and send what the other accepts. **Window Capture** can [paste a browser screenshot into a chat app](components.md#try-it-with-two-apps). It can't read the browser's list of open tabs.

Ordinary shell pipelines like `git log | less` stay in one pane. Ratspace doesn't draw arrows for every subprocess.

## Can I run graphical apps on a server without a monitor?

Yes. [Start a headless session](sessions.md#run-without-a-display). The programs run on the server.

- In an [SSH terminal](remotes.md#from-an-ssh-terminal), colored blocks represent graphical windows.
- In Ratspace, [open the full desktop](remotes.md#open-the-full-remote-desktop) or [bring a remote pane into a local tab](remotes.md#import-into-your-current-desktop).

## Are sessions sandboxed?

No. Programs and components run with your account's permissions. Only [pair devices](remotes.md#pair-devices) you trust to run commands.

## What survives a reboot?

Ratspace can [restore tabs, directories and component connections](sessions.md#restore-after-a-restart). Shells start fresh. Save your work before rebooting.
