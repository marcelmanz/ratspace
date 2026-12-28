# Remotes

<nav class="remote-tree" aria-label="Choose a remote workflow">
  <strong>Are you running Ratspace on this device?</strong>
  <ul>
    <li>
      <small>Yes</small>
      <strong>Do you want to keep your local panes visible?</strong>
      <ul>
        <li><small>Yes</small> <a href="#import-into-your-current-desktop">Import panes</a></li>
        <li><small>No</small> <a href="#open-the-full-remote-desktop">Full desktop</a></li>
      </ul>
    </li>
    <li><small>No</small> <a href="#from-an-ssh-terminal">Use an SSH terminal</a></li>
  </ul>
</nav>

## From Ratspace

Run `ratspace open work --headless` on the server to start a session named `work`. Skip this step if a session is already running.

On your computer, press <kbd>Super</kbd>+<kbd>C</kbd> and open [Remotes](components.md#remotes).

- **This machine** lists your other running sessions.
- **SSH** works without pairing if you can log in without a prompt. Press <kbd>n</kbd> to add `user@server` or <kbd>S</kbd> to show SSH aliases.
- **P2P** works without SSH. [Pair your devices](#pair-devices) once.

Press <kbd>Enter</kbd> on a machine to list sessions. Press <kbd>r</kbd> to refresh.

<details>
<summary>Install Ratspace over SSH or forget a host</summary>

If the server needs Ratspace, press <kbd>y</kbd> to copy your local build to `~/.local/bin/ratspace` on a compatible Linux server. Press <kbd>Esc</kbd> to cancel.

<kbd>Delete</kbd> forgets a saved host. Your SSH config and live panes stay intact.

</details>

### Pair devices

For P2P, [install Ratspace](./#install-ratspace) on both machines. Run `ratspace pair` on the server, then run the printed `ratspace join` command on your laptop.

> Only pair devices you trust. Either can see your screen and run commands. Keep the single-use invitation private. It expires in five minutes.

<div data-remote-demo="pair"></div>

Run `ratspace remotes` to see paired devices and SSH hosts. **Paired** means this computer trusts the device, even when it's offline. If a name matches both, Ratspace uses P2P.

Use `ratspace devices` for full device IDs and `ratspace devices --revoke laptop` to revoke access.

### Import into your current desktop

[Open Remotes](#from-ratspace), expand a machine and press <kbd>i</kbd> on a session, tab or pane. Press <kbd>w</kbd> anywhere inside a session to import it all.

<div data-remote-demo="import"></div>

The programs keep running on the server. Each pane title shows its source. You can import from several sessions at once.

Press <kbd>Super</kbd>+<kbd>Q</kbd> to remove a pane locally (<kbd>R</kbd>) or close it on the server (<kbd>C</kbd>).

<details>
<summary>Import from the CLI</summary>

Find pane IDs and tab numbers with `browse`, then choose one import command.

```sh
ratspace workspace browse server:work
ratspace workspace import server:work --pane pane-2
ratspace workspace import server:work --tab 1
ratspace workspace import server:work
```

For a session on this machine, use `ratspace workspace import local:work`. To import in reverse, run `ratspace workspace import laptop:personal` on the server.

</details>

<details>
<summary>Focus, resize or reconnect a pane</summary>

- Press <kbd>Enter</kbd> on a ✓ pane to focus it.
- Resizing updates the remote terminal unless a display on the server controls its size.
- Offline panes dim while Ratspace retries. Press <kbd>R</kbd> on the connection to retry or <kbd>D</kbd> to disconnect. Import again if the session was replaced.

</details>

#### Give a machine a name and color

Select the machine in Remotes and press <kbd>e</kbd>. Type a name, choose a color with <kbd>←</kbd> or <kbd>→</kbd> and press <kbd>Enter</kbd>. Pane titles update immediately.

#### Use components with remote panes

Press <kbd>Super</kbd>+<kbd>C</kbd> on an imported pane. [Explorer](components.md#explorer), [Processes and ports](components.md#processes-and-ports) and [Costs](components.md#costs) use remote data. [Notifications](notifications.md) brings remote alerts to your desktop.

### Open the full remote desktop

[Open Remotes](#from-ratspace) and press <kbd>a</kbd> on a session to see its tabs, panes and apps. To open the session `work` on `server` from the command line, run this locally.

```sh
ratspace attach server:work
```

<div data-remote-demo="attach"></div>

Press <kbd>Super</kbd>+<kbd>D</kbd> to return to your previous Ratspace session. Remote programs keep running.

## From an SSH terminal

Only the server needs Ratspace. SSH in, then attach. Skip the `open` command if the [session](sessions.md) already exists.

```sh
ssh server
ratspace open work --headless
ratspace attach work
```

<div data-remote-demo="ssh"></div>

Use <kbd>Alt</kbd>+<kbd>Space</kbd> to arrange panes and <kbd>Alt</kbd>+<kbd>D</kbd> to detach. Your programs keep running.

<details>
<summary>Terminal controls and graphics</summary>

| Hold <kbd>Alt</kbd> and press | Action |
| --- | --- |
| <kbd>?</kbd> | Show key bindings. Press <kbd>Esc</kbd> to close. |
| <kbd>N</kbd> or <kbd>Enter</kbd> | Open a terminal. In an empty session, <kbd>Enter</kbd> alone works too. |
| <kbd>T</kbd> / <kbd>C</kbd> | Open a tab or pick a component |
| <kbd>H</kbd> / <kbd>L</kbd> | Focus a pane |
| <kbd>1</kbd> to <kbd>9</kbd> | Switch tabs |
| <kbd>M</kbd> / <kbd>R</kbd> | Move or resize with arrows. Press <kbd>Enter</kbd> to finish |
| Arrow keys | Pan in Space |
| <kbd>=</kbd> / <kbd>-</kbd> / <kbd>0</kbd> | Zoom in, out or reset |

Set the [terminal leader](configuration.md#key-bindings) separately. Force terminal mode with `ratspace attach --tui work`.

Graphical apps use colored blocks and accept clicks and typing. For a sharper focused app on terminals with Kitty Unicode placeholders, try `RATSPACE_TUI_GRAPHICS=kitty ratspace attach --tui work`.

</details>

## Share text or a port

After [importing](#import-into-your-current-desktop), select the session in Remotes.

### Share clipboard text

Sharing is off by default. Run `ratspace -s work workspace clipboard on` on the server and press <kbd>c</kbd> in Remotes on your laptop. Only new text up to 128 KiB syncs. Press <kbd>c</kbd> again to stop.

### Forward a port

Open a remote dev server in your local browser.

1. For P2P, run `ratspace allow-port laptop 3000` on the server. SSH uses its forwarding policy.
2. On your laptop, press <kbd>f</kbd> and enter `8080:3000` (local port first).
3. Open `http://127.0.0.1:8080`.

<div data-remote-demo="port"></div>

To stop, press <kbd>s</kbd> and enter `8080`. Revoke P2P access with `ratspace allow-port laptop 3000 --remove` on the server.

See [Session architecture](session-architecture.md) for implementation details.
