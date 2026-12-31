//! Run the real binary and protocols without a window system, GPU or physical seat.
#[path = "headless/client.rs"]
mod client;

use ratspace_component::workspace::request;
use serde_json::{Value, json};
use smithay::reexports::rustix::process::{Pid, Signal, kill_process};
use std::{
    fs::{self, File},
    io::BufRead,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_ratspace");

struct Workspace {
    child: Child,
    ready: Value,
    home: tempfile::TempDir,
}

impl Workspace {
    fn start() -> Self {
        Self::start_binary(Path::new(BIN))
    }

    fn start_binary(binary: &Path) -> Self {
        let home = tempfile::tempdir().unwrap();
        let info = home.path().join("ready.json");
        let child = Command::new(binary)
            .current_dir(home.path())
            .args(["--headless", "--json", "--size", "1280x720"])
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("XDG_CACHE_HOME", home.path())
            .env("XDG_STATE_HOME", home.path())
            .env("XDG_CONFIG_DIRS", home.path())
            .env("SHELL", "/bin/sh")
            .env("XDG_SESSION_TYPE", "tty")
            .env_remove("XKB_DEFAULT_LAYOUT")
            .env_remove("XKB_DEFAULT_OPTIONS")
            .env_remove("XKB_DEFAULT_VARIANT")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .stdin(Stdio::null())
            .stdout(File::create(&info).unwrap())
            .spawn()
            .unwrap();
        let mut host = Self {
            child,
            ready: Value::Null,
            home,
        };
        until(|| {
            assert!(
                host.child.try_wait().unwrap().is_none(),
                "workspace exited during startup"
            );
            let Ok(ready) = serde_json::from_slice(&fs::read(&info).unwrap()) else {
                return false;
            };
            host.ready = ready;
            true
        });
        host
    }

    fn socket(&self) -> &Path {
        Path::new(self.ready["socket"].as_str().unwrap())
    }

    fn cli(&self, args: &[&str]) -> Value {
        let output = Command::new(BIN)
            .arg("--socket")
            .arg(self.socket())
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn shutdown(&mut self) {
        kill_process(Pid::from_raw(self.child.id() as i32).unwrap(), Signal::TERM).unwrap();
        until(|| self.child.try_wait().unwrap().is_some_and(|s| s.success()));
        assert!(!self.socket().parent().unwrap().exists());
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for workspace");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn standalone_host_advertises_a_working_x11_display_when_available() {
    if !Command::new("xwayland-satellite")
        .arg("--test-listenfd-support")
        .status()
        .is_ok_and(|status| status.success())
    {
        return;
    }
    let mut host = Workspace::start();
    let wl = Path::new(host.ready["wayland_display"].as_str().unwrap());
    let nonce = wl
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("wl-")
        .unwrap();
    let display = fs::read_to_string(wl.with_file_name(format!("x11-{nonce}"))).unwrap();
    let number: u32 = display.trim().strip_prefix(':').unwrap().parse().unwrap();
    let mut client = UnixStream::connect(format!("/tmp/.X11-unix/X{number}")).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    use std::io::{Read, Write};
    client
        .write_all(b"l\x00\x0b\x00\x00\x00\x00\x00\x00\x00\x00\x00")
        .unwrap();
    let mut status = [0];
    client.read_exact(&mut status).unwrap();
    assert_eq!(status, [1]);
    drop(client);
    host.shutdown();
}

#[test]
fn shells_advertise_wayland_even_when_started_from_a_tty() {
    let host = Workspace::start();
    host.cli(&[
        "send",
        "-b",
        "pane-1",
        "--submit",
        r#"echo "$XDG_SESSION_TYPE/$ELECTRON_OZONE_PLATFORM_HINT""#,
    ]);
    until(|| {
        host.cli(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains("wayland/wayland")
    });
}

#[test]
fn isolated_workspaces_manage_shells_components_and_the_empty_desktop() {
    let mut host = Workspace::start();
    let mut other = Workspace::start();
    assert_ne!(host.socket(), other.socket());
    assert_eq!(
        host.socket().metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let initial = host.cli(&["workspace", "snapshot"]);
    assert_eq!(
        initial["output"],
        json!({"headless":true,"attached":false,"width":1280,"height":720})
    );
    assert!(host.ready["name"].is_string());
    // The test workspaces share a runtime registry even with separate homes.
    assert_ne!(host.ready["name"], other.ready["name"]);
    assert_eq!(initial["session"], host.ready["name"]);
    assert_eq!(initial["panes"][0]["id"], "pane-1");
    let component = host.cli(&["component", "run", "explorer", "--pane", "pane-1"]);
    assert_eq!(component["ready"], true);
    let frame = host.cli(&["component", "inspect", "pane-2"]);
    assert_eq!(frame["source_pane"], "pane-1");
    assert!(!frame["text"].as_str().unwrap().trim().is_empty());
    assert_eq!(other.cli(&["pane", "list"]).as_array().unwrap().len(), 1);
    other.shutdown();

    host.cli(&["mode", "space", "--fit"]);
    assert_eq!(host.cli(&["workspace", "snapshot"])["mode"], "space");
    host.cli(&["mode", "multiplexer"]);
    host.cli(&["close", "pane-1"]);
    until(|| host.cli(&["pane", "list"]) == json!([]));
    host.cli(&[
        "run",
        "--label",
        "job",
        "--",
        "sh",
        "-c",
        "read -r name; printf 'received=%s\\n' \"$name\"",
    ]);
    host.cli(&["send", "-b", "job", "--submit", "ratspace"]);
    host.cli(&["wait", "job", "--timeout", "5"]);
    assert!(
        host.cli(&["capture", "-b", "job"])["text"]
            .as_str()
            .unwrap()
            .contains("received=ratspace")
    );
    host.shutdown();
}

#[test]
fn idle_subscriber_receives_delayed_output_and_exit_after_pty_eof() {
    let mut host = Workspace::start();
    let (_, mut reader) = request(
        UnixStream::connect(host.socket()).unwrap(),
        "events.subscribe",
        &json!({}),
    )
    .unwrap();
    // No API calls after launch until the compositor reports the exit. A reader
    // must wake the loop even if its only signal was coalesced with other data.
    let script = "sleep .15; yes x | head -c 100000; echo last-line; \
                  exec </dev/null >/dev/null 2>&1; sleep .1; exit 7";
    let job = host.cli(&["run", "--", "sh", "-c", script]);
    let id = job["id"].as_str().unwrap();
    let mut present = false;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        let event: Value = serde_json::from_str(&line).unwrap();
        let panes = event["params"]["workspace"]["panes"].as_array().unwrap();
        if panes.iter().any(|pane| pane["id"] == id) {
            present = true;
        } else if present {
            break;
        }
    }
    let capture = host.cli(&["capture", "-b", id]);
    assert_eq!(capture["exit_code"], 7);
    assert!(capture["text"].as_str().unwrap().contains("last-line"));
    host.shutdown();
}

#[test]
fn popup_receives_frames_without_an_attached_viewer() {
    let host = Workspace::start();
    client::exercise_children(
        UnixStream::connect(host.ready["wayland_display"].as_str().unwrap()).unwrap(),
        false,
        || assert_eq!(host.cli(&["app", "list"]).as_array().unwrap().len(), 1),
        || assert_eq!(host.cli(&["app", "list"]).as_array().unwrap().len(), 2),
    );
}

#[test]
fn app_rules_respect_explicit_tabs_and_background_focus() {
    // Re-enter as a real Wayland client launched in a Ratspace PTY.
    if let Some(trigger) = std::env::var_os("RATSPACE_TEST_WINDOW") {
        until(|| Path::new(&trigger).exists());
        let socket = UnixStream::connect(std::env::var_os("WAYLAND_DISPLAY").unwrap()).unwrap();
        client::exercise(socket, || {});
        return;
    }
    let host = Workspace::start();
    let config = host.home.path().join("ratspace");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("ratspace.toml"),
        r#"[window_groups]
"org.ratspace.Test" = [4, 5]
"#,
    )
    .unwrap();
    host.cli(&["reload"]);
    let exe = std::env::current_exe().unwrap();
    for (explicit, expected) in [(false, "4"), (true, "6")] {
        let trigger = host.home.path().join(expected);
        let gate = format!("RATSPACE_TEST_WINDOW={}", trigger.display());
        let mut args = vec!["run"];
        if explicit {
            args.extend(["--tab", expected]);
        }
        args.extend([
            "--",
            "env",
            &gate,
            exe.to_str().unwrap(),
            "--exact",
            "app_rules_respect_explicit_tabs_and_background_focus",
        ]);
        let pane = host.cli(&args)["id"].as_str().unwrap().to_owned();
        if !explicit {
            host.cli(&["pane", "focus", "pane-1"]);
        }
        fs::write(trigger, "").unwrap();
        until(|| host.cli(&["app", "list"])[0]["pane"] == pane);
        let tabs = host.cli(&["tab", "list"]);
        let tab = tabs
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["number"] == expected)
            .unwrap();
        assert_eq!(tab["panes"], json!([pane]));
        assert_eq!(tab["focused"], explicit);
        assert_eq!(
            tabs.as_array()
                .unwrap()
                .iter()
                .any(|t| t["number"] == "5" && t["panes"] == json!([pane])),
            !explicit
        );
        assert_eq!(host.cli(&["app", "list"])[0]["focused"], explicit);
        host.cli(&["close", &pane]);
        until(|| host.cli(&["app", "list"]) == json!([]));
    }
}

#[test]
fn restored_windows_receive_the_pane_size_on_first_configure() {
    let host = Workspace::start();
    let socket = || UnixStream::connect(host.ready["wayland_display"].as_str().unwrap()).unwrap();
    client::check_initial_size(socket(), (1280, 720));
}

#[test]
fn reload_changes_the_keyboard_layout_sent_to_apps() {
    use smithay::input::keyboard::xkb;

    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let host = Workspace::start();
    let config = host.home.path().join("ratspace");
    fs::create_dir_all(&config).unwrap();
    for (layout, expected) in [("fr", "a"), ("us(dvorak)", "'"), ("us", "q")] {
        fs::write(
            config.join("ratspace.toml"),
            format!("[keyboard]\nlayout = \"{layout}\"\n"),
        )
        .unwrap();
        host.cli(&["reload"]);
        let socket = UnixStream::connect(host.ready["wayland_display"].as_str().unwrap()).unwrap();
        // XKB can serialize the same symbol as a name or a number.
        let keymap = xkb::Keymap::new_from_string(
            &context,
            client::keymap(socket).trim_end_matches('\0').to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let key = keymap.key_by_name("AD01").unwrap();
        assert_eq!(
            xkb::State::new(&keymap).key_get_utf8(key),
            expected,
            "{layout}"
        );
    }
}

#[test]
fn reload_changes_keyboard_options_sent_to_apps() {
    use smithay::input::keyboard::xkb;

    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let host = Workspace::start();
    let config = host.home.path().join("ratspace");
    fs::create_dir_all(&config).unwrap();
    for (options, expected) in [
        ("caps:escape", xkb::Keysym::Escape),
        ("", xkb::Keysym::Caps_Lock),
    ] {
        fs::write(
            config.join("ratspace.toml"),
            format!("[keyboard]\noptions = \"{options}\"\n"),
        )
        .unwrap();
        host.cli(&["reload"]);
        let socket = UnixStream::connect(host.ready["wayland_display"].as_str().unwrap()).unwrap();
        let keymap = xkb::Keymap::new_from_string(
            &context,
            client::keymap(socket).trim_end_matches('\0').to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let key = keymap.key_by_name("CAPS").unwrap();
        assert_eq!(
            xkb::State::new(&keymap).key_get_one_sym(key),
            expected,
            "{options}"
        );
    }
}

#[test]
fn virtual_output_drives_a_native_wayland_window() {
    let mut host = Workspace::start();
    let socket = || UnixStream::connect(host.ready["wayland_display"].as_str().unwrap()).unwrap();
    assert_eq!(client::output_scale(socket()), 1);
    client::exercise(socket(), || {
        let apps = host.cli(&["app", "list"]);
        assert_eq!(apps[0]["title"], "Virtual window");
        let png = host.cli(&["screenshot", "app-1"]);
        let image = image::open(png["path"].as_str().unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(image.dimensions(), (64, 64));
        assert_eq!(image.get_pixel(0, 0).0, [222, 17, 3, 255]);
        assert_eq!(image.get_pixel(0, 63).0, [0, 0, 0, 255]);
        assert_eq!(apps[0]["pane"], "pane-1");
        host.cli(&["app", "focus", "app-1"]);
        host.cli(&["move", "app-1", "--tab", "4"]);
        assert_eq!(host.cli(&["tab", "list"])[0]["number"], "4");
        assert_eq!(host.cli(&["app", "list"])[0]["focused"], true);
        host.cli(&["mode", "space", "--fit"]);
        assert!(host.cli(&["app", "inspect", "app-1"])["space"].is_object());
        thread::sleep(Duration::from_millis(100));
        host.cli(&["close", "pane-1"]);
    });
    until(|| host.cli(&["app", "list"]) == json!([]));
    host.shutdown();
}

#[test]
fn bundled_components_survive_replacing_the_executable_and_removing_the_pane_directory() {
    // Use a private hard link to simulate a package upgrade without copying the debug binary.
    let install = tempfile::tempdir_in(Path::new(BIN).parent().unwrap()).unwrap();
    let bin = install.path().join("ratspace");
    fs::hard_link(BIN, &bin).unwrap();
    let mut host = Workspace::start_binary(&bin);
    fs::remove_file(bin).unwrap();
    let picker = host.cli(&["component", "pick", "--pane", "pane-1"]);
    assert_eq!(picker["ready"], true);
    let id = picker["id"].as_str().unwrap();
    let explorer = host.cli(&["component", "run", "explorer", "--pane", id]);
    assert_eq!(explorer["ready"], true);
    assert_eq!(explorer["id"], id);

    let project = host.home.path().join("project");
    fs::create_dir(&project).unwrap();
    host.cli(&[
        "send",
        "-b",
        "pane-1",
        "--submit",
        "cd project && touch ../entered",
    ]);
    until(|| host.home.path().join("entered").exists());
    fs::remove_dir(project).unwrap();
    let activity = host.cli(&["component", "run", "notifications", "--pane", "pane-1"]);
    assert_eq!(activity["ready"], true);
    host.shutdown();
}

#[test]
fn window_capture_shares_only_a_path_with_prompt_builder() {
    let mut host = Workspace::start();
    let socket = UnixStream::connect(host.ready["wayland_display"].as_str().unwrap()).unwrap();
    client::exercise(socket, || {
        let open = |name| {
            host.cli(&["component", "run", name, "--pane", "pane-1"])["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let capture = open("window-capture");
        let prompt = open("prompt-builder");
        host.cli(&["component", "connect", &capture, &prompt]);
        let key = |id: &str, key: &str| host.cli(&["send", "-b", id, "--key", key]);
        let state = |id: &str| host.cli(&["component", "ports", id])["state"].clone();
        until(|| state(&capture)["screenshot"].is_string());
        let file = state(&capture)["screenshot"].as_str().unwrap().to_owned();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o077, 0);
        until(|| {
            host.cli(&["component", "inspect", &prompt])["text"]
                .as_str()
                .unwrap()
                .contains("PNG")
        });
        key(&prompt, "x");
        key(&prompt, "Enter");
        key(&prompt, "Enter");
        until(|| {
            state(&prompt)["prompt"]
                .as_str()
                .is_some_and(|text| text.contains(&file))
        });
        let diff = host.cli(&["component", "run", "diff", "--pane", &capture])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        key(&diff, "b");
        until(|| {
            state(&diff)["diff"]
                .as_str()
                .is_some_and(|s| s.starts_with("0 changed pixels"))
        });
        let previous = state(&diff)["screenshot"].clone();
        key(&capture, "Enter");
        until(|| state(&capture)["screenshot"] != file && state(&diff)["screenshot"] != previous);
        let comparison = state(&diff);
        assert!(
            comparison["diff"]
                .as_str()
                .unwrap()
                .starts_with("0 changed pixels")
        );
        assert!(image::open(comparison["screenshot"].as_str().unwrap()).is_ok());
        host.cli(&["close", "pane-1"]);
    });
    host.shutdown();
}

#[test]
fn snapshot_remembers_a_wayland_executable_without_its_arguments() {
    if std::env::var_os("RATSPACE_SNAPSHOT_CLIENT").is_some() {
        let socket = UnixStream::connect(std::env::var_os("WAYLAND_DISPLAY").unwrap()).unwrap();
        client::exercise(socket, || {});
        return;
    }
    let host = Workspace::start();
    let exe = std::env::current_exe().unwrap();
    let pane = host.cli(&[
        "run",
        "--",
        "env",
        "RATSPACE_SNAPSHOT_CLIENT=1",
        exe.to_str().unwrap(),
        "--exact",
        "snapshot_remembers_a_wayland_executable_without_its_arguments",
    ]);
    until(|| host.cli(&["app", "list"])[0]["pane"] == pane["id"]);
    host.cli(&["mode", "space"]);
    host.cli(&[
        "snapshot",
        "save",
        "gui",
        "--panes",
        pane["id"].as_str().unwrap(),
    ]);
    let saved = fs::read(host.home.path().join("ratspace/snapshots/gui.json")).unwrap();
    let snapshot: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(snapshot["panes"][0]["resume"], json!([exe]));
    let restored = host.cli(&["snapshot", "restore", "gui"]);
    until(|| {
        host.cli(&["capture", "-b", restored["panes"][0].as_str().unwrap()])["text"]
            .as_str()
            .unwrap()
            .contains("Run again?")
    });
}
