use super::{Home, until};
use std::{
    fs,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

fn satellite_available() -> bool {
    Command::new("xwayland-satellite")
        .arg("--test-listenfd-support")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn open_window(display: &str) -> x11rb::rust_connection::RustConnection {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass},
    };
    let (conn, screen) = x11rb::connect(Some(display.trim())).unwrap();
    let root = conn.setup().roots[screen].root;
    let id = conn.generate_id().unwrap();
    conn.create_window(
        0,
        id,
        root,
        0,
        0,
        200,
        120,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::default().background_pixel(0),
    )
    .unwrap()
    .check()
    .unwrap();
    conn.map_window(id).unwrap().check().unwrap();
    conn
}

#[test]
fn delayed_x11_window_keeps_its_launch_pane_without_stealing_focus() {
    // Re-enter this test as an X11 client inside a real pane. Only connect
    // after the parent has moved focus to a different tab.
    if let Some(trigger) = std::env::var_os("RATSPACE_TEST_X11_WINDOW") {
        until(|| Path::new(&trigger).exists());
        let _window = open_window(&std::env::var("DISPLAY").unwrap());
        until(|| !Path::new(&trigger).exists());
        return;
    }
    if !satellite_available() {
        return;
    }
    let home = Home::new();
    home.run(&["open", "work", "--headless", "--size", "800x480"]);
    let trigger = home.0.path().join("open-window");
    let gate = format!("RATSPACE_TEST_X11_WINDOW={}", trigger.display());
    let exe = std::env::current_exe().unwrap();
    let launch = home.run(&[
        "-s",
        "work",
        "run",
        "--",
        "env",
        &gate,
        exe.to_str().unwrap(),
        "--exact",
        "viewer::xwayland::delayed_x11_window_keeps_its_launch_pane_without_stealing_focus",
    ]);
    let active = home.run(&["-s", "work", "spawn", "--tab", "2"]);
    fs::write(&trigger, "").unwrap();
    let apps = || home.run(&["-s", "work", "app", "list"]);
    until(|| apps()[0]["pane"].is_string());
    let app = &apps()[0];
    assert_eq!(app["pane"], launch["id"]);
    assert_eq!(app["focused"], false);
    assert_eq!(
        home.run(&["-s", "work", "pane", "inspect"])["id"],
        active["id"]
    );
    fs::remove_file(trigger).unwrap();
}

#[test]
fn independent_x11_clients_open_on_their_own_active_tabs() {
    if !satellite_available() {
        return;
    }
    let home = Home::new();
    let info = home.run(&["open", "work", "--headless", "--size", "800x480"]);
    let wl = Path::new(info["wayland_display"].as_str().unwrap());
    let display = fs::read_to_string(x11_marker_for(wl)).unwrap();
    let apps = || home.run(&["-s", "work", "app", "list"]);
    let _first = open_window(&display);
    until(|| apps()[0]["pane"] == "pane-1");
    home.run(&["-s", "work", "spawn", "--tab", "2"]);
    let _second = open_window(&display);
    until(|| apps().as_array().unwrap().len() == 2);
    let apps = apps();
    for pane in ["pane-1", "pane-2"] {
        assert!(
            apps.as_array()
                .unwrap()
                .iter()
                .any(|app| app["pane"] == pane),
            "{apps}"
        );
    }
}

fn x11_marker_for(wl: &Path) -> PathBuf {
    let nonce = wl
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("wl-"))
        .expect("wl-<nonce> socket");
    wl.with_file_name(format!("x11-{nonce}"))
}

#[test]
fn socket_activates_xwayland_satellite_and_cleans_up() {
    if !satellite_available() {
        return;
    }
    let home = Home::new();
    let info = home.run(&["open", "--headless", "--size", "800x480"]);
    let name = info["name"].as_str().unwrap();
    let wl = Path::new(info["wayland_display"].as_str().unwrap());
    let marker = x11_marker_for(wl);
    let display = fs::read_to_string(&marker)
        .expect("x11 marker file")
        .trim()
        .to_owned();
    let number: u32 = display
        .strip_prefix(':')
        .expect("DISPLAY starts with ':'")
        .parse()
        .expect("numeric display");

    home.run(&[
        "--session",
        name,
        "send",
        "-b",
        "pane-1",
        "--submit",
        r#"echo "XDISP=$DISPLAY""#,
    ]);
    let expected = format!("XDISP={display}");
    until(|| {
        home.run(&["--session", name, "capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains(&expected)
    });

    let unix_path = PathBuf::from(format!("/tmp/.X11-unix/X{number}"));
    let lock_path = PathBuf::from(format!("/tmp/.X{number}-lock"));
    assert!(unix_path.exists());
    assert!(lock_path.exists());

    // First X11 client wakes the lazy socket and gets a valid X11 setup reply.
    let mut client = UnixStream::connect(&unix_path).expect("connect to X11 socket");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .write_all(b"l\x00\x0b\x00\x00\x00\x00\x00\x00\x00\x00\x00")
        .unwrap();
    let mut reply = [0u8; 8];
    client.read_exact(&mut reply).expect("X11 setup reply");
    assert_eq!(reply[0], 1, "expected X11 setup success, got {reply:?}");
    drop(client);

    home.run(&["session", "stop", name]);
    assert!(!unix_path.exists(), "X11 socket should be removed on stop");
    assert!(
        !lock_path.exists(),
        "X11 lockfile should be removed on stop"
    );
    assert!(!marker.exists(), "x11 marker should be removed on stop");
}

#[test]
fn explicit_display_env_skips_automatic_xwayland() {
    let home = Home::new();
    home.config("[env]\nDISPLAY = \":99\"\n");
    let info = home.run(&["open", "--headless", "--size", "800x480"]);
    let name = info["name"].as_str().unwrap();
    let wl = Path::new(info["wayland_display"].as_str().unwrap());
    assert!(!x11_marker_for(wl).exists());

    home.run(&[
        "--session",
        name,
        "send",
        "-b",
        "pane-1",
        "--submit",
        r#"echo "XDISP=$DISPLAY""#,
    ]);
    until(|| {
        home.run(&["--session", name, "capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains("XDISP=:99")
    });
}
