# Getting started

Ratspace is a Wayland desktop for Linux with a built-in terminal multiplexer. A browser and a shell can share a tab, and both keep running when you detach.

[Try the walkthrough](#try-it-out) · [Watch the recording](https://github.com/orhun/ratspace#ratspace) · [Why use Ratspace?](faq.md)

## Install Ratspace

[Find a package for your distribution on Repology](https://repology.org/project/ratspace/versions).

**Cargo** (Rust 1.101 or newer)

```sh
cargo install ratspace
```

TTY support is on by default. Cargo needs the development libraries for libinput, libseat and libudev.

**[Release binary](https://github.com/orhun/ratspace/releases)** (x86-64 Linux, when available)

Install the libseat and libinput runtime libraries first, even on a headless server.

```sh
curl -fsSLO https://ratspace.io/install.sh && sh install.sh
export PATH="$HOME/.local/bin:$PATH"
```

**Nix**

```sh
nix run github:orhun/ratspace
```

<details>
<summary>Build from source</summary>

```sh
cargo install --git https://github.com/orhun/ratspace ratspace
```

To skip TTY support and keep P2P, add `--no-default-features --features p2p` to either Cargo command.

</details>

## Run Ratspace

Run `ratspace` in a terminal to try it in a window, or from a Linux console (TTY) to use it as your desktop.

Press <kbd>Enter</kbd> on the welcome screen to open your first terminal.

## Try it out

Change to a project directory. The default [shortcuts](configuration.md#key-bindings) use <kbd>Super</kbd> (the Windows key).

1. Run `firefox`. Use <kbd>Super</kbd>+<kbd>Shift</kbd>+<kbd>Enter</kbd> to switch between Firefox and its shell in the same pane.
2. Press <kbd>Super</kbd>+<kbd>N</kbd> to open a terminal beside Firefox.
3. Press <kbd>Super</kbd>+<kbd>C</kbd> and choose [Explorer](components.md#explorer). Select a project file and press <kbd>p</kbd> to preview it.
4. Press <kbd>Super</kbd>+<kbd>Space</kbd> to see your panes on a canvas. Drag a pane by its title. Press the shortcut again to return to tiles.

<div id="walkthrough">

[Play the interactive walkthrough](https://ratspace.io/demo/guide.html)

</div>

**To leave programs running**, press <kbd>Super</kbd>+<kbd>D</kbd>. Run `ratspace attach` to return to your [session](sessions.md). Closing the window stops it by default.
