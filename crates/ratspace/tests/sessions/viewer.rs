//! Exercise the real session host without requiring a graphics stack in CI.
#[path = "viewer/cast.rs"]
mod cast;
#[path = "viewer/notifications.rs"]
mod notifications;
#[path = "viewer/xwayland.rs"]
mod xwayland;
use super::{Home, client, until};
use ratspace_component::workspace::request;
use rustix::net::{
    self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketAddrUnix,
    SocketFlags, SocketType,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{IoSliceMut, Read, Write},
    mem::MaybeUninit,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    thread,
    time::Duration,
};

const SUPER_L: u32 = 133;

struct Viewer(UnixStream);

impl Viewer {
    fn connect(info: &Value) -> Self {
        let socket = Path::new(info["socket"].as_str().unwrap());
        let path = socket.with_file_name(
            socket
                .file_name()
                .unwrap()
                .to_string_lossy()
                .replacen("api-", "ui-", 1),
        );
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        net::connect(&fd, &SocketAddrUnix::new(path).unwrap()).unwrap();
        let stream = UnixStream::from(fd);
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Self(stream)
    }

    fn send(&self, packet: Value) {
        (&self.0).write_all(packet.to_string().as_bytes()).unwrap();
    }

    fn receive(&self) -> (Value, Option<File>) {
        let mut bytes = [0; 1024];
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut storage);
        let msg = net::recvmsg(
            &self.0,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        )
        .unwrap();
        let file = control.drain().find_map(|msg| match msg {
            RecvAncillaryMessage::ScmRights(mut fds) => fds.next().map(File::from),
            _ => None,
        });
        (serde_json::from_slice(&bytes[..msg.bytes]).unwrap(), file)
    }

    fn attach(info: &Value) -> Self {
        let peer = Self::connect(info);
        assert_eq!(peer.receive().0, json!({"Hello":1}));
        peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
        let (msg, file) = peer.receive();
        assert_eq!(msg["Frame"]["damage"], json!([0, 0, 800, 480]));
        let mut bytes = Vec::new();
        let mut file = file.unwrap();
        assert!(
            file.set_len(1).is_err(),
            "viewer can truncate server buffer"
        );
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len(), 800 * 480 * 4);
        assert!(
            bytes.as_chunks::<4>().0.iter().any(|p| p != &bytes[..4]),
            "blank frame"
        );
        peer
    }

    fn key(&self, code: u32, pressed: bool) {
        self.send(json!({"Key":{"code":code,"pressed":pressed,"time":123456}}));
    }

    fn shortcut(&self, key: u32, shift: bool) {
        self.key(SUPER_L, true);
        if shift {
            self.key(50, true);
        }
        self.key(key, true);
        self.key(key, false);
        if shift {
            self.key(50, false);
        }
        self.key(SUPER_L, false);
    }

    fn move_to_tab(&self, number: u32) {
        self.key(SUPER_L, true);
        self.key(50, true); // Shift
        self.key(9 + number, true);
        self.key(9 + number, false);
        self.key(50, false);
        self.key(SUPER_L, false);
    }
}

#[test]
fn attaching_does_not_change_the_saved_clipboard_limit() {
    let home = Home::new();
    home.config("clipboard.history_entries = 5");
    home.run(&["open", "work"]);
    home.config("clipboard.history_entries = 0");
    let output = home
        .binary()
        .args(["attach", "work"])
        .env("WAYLAND_DISPLAY", "missing")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("initialize nested Winit output"), "{error}");

    let path = home.0.path().join("ratspace/clipboard.db");
    let limit: i64 = rusqlite::Connection::open(path)
        .unwrap()
        .query_row("SELECT max_entries FROM settings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(limit, 5);
}

#[test]
fn clipboard_history_is_saved_to_disk_only_when_configured() {
    let home = Home::new();
    let on_disk = home.0.path().join("state/ratspace/clipboard.db");
    home.run(&["open", "work"]);
    assert!(home.0.path().join("ratspace/clipboard.db").exists());
    assert!(!on_disk.exists());

    home.config("clipboard.persist = true");
    home.run(&["open", "saved"]);
    assert!(on_disk.exists());

    // A temporary session must leave another session's active transaction intact.
    let saved = rusqlite::Connection::open(&on_disk).unwrap();
    saved
        .execute_batch(
            "BEGIN IMMEDIATE; INSERT INTO entries (text, lines, position) VALUES ('saved', 1, 1)",
        )
        .unwrap();
    home.config("clipboard.persist = false");
    home.run(&["open", "unsaved"]);
    saved.execute_batch("COMMIT").unwrap();

    let count = |path| {
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row("SELECT count(*) FROM entries", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(count(on_disk), 1);
    assert_eq!(count(home.0.path().join("ratspace/clipboard.db")), 0);
}

#[test]
fn a_locked_clipboard_history_does_not_block_other_requests() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let call = |method: &str, params: Value| {
        let socket = UnixStream::connect(info["socket"].as_str().unwrap()).unwrap();
        request(socket, method, &params).map(|(result, _)| result)
    };
    let ids = || {
        let entries = call("clipboard.list", json!({})).unwrap();
        let entries = entries.as_array().unwrap().iter();
        entries.map(|entry| entry["id"].clone()).collect::<Vec<_>>()
    };
    let path = home.0.path().join("ratspace/clipboard.db");
    let database = rusqlite::Connection::open(path).unwrap();
    database
        .execute_batch(
            "INSERT INTO entries (text, lines, position) VALUES ('one', 1, 1), ('two', 1, 2)",
        )
        .unwrap();
    assert_eq!(ids(), ["clip-2", "clip-1"]);
    call("clipboard.select", json!({"id": "clip-1"})).unwrap();
    until(|| ids() == ["clip-1", "clip-2"]);

    database.execute_batch("BEGIN EXCLUSIVE").unwrap();
    thread::scope(|scope| {
        for method in ["clipboard.list", "clipboard.select", "clipboard.delete"] {
            let blocked = scope.spawn(move || call(method, json!({"id": "clip-1"})));
            thread::sleep(Duration::from_millis(100));
            call("ping", json!({})).unwrap();
            assert!(!blocked.is_finished(), "{method} did not wait");
            assert!(blocked.join().unwrap().is_err(), "{method} hid the error");
        }
    });
    database.execute_batch("COMMIT").unwrap();

    call("clipboard.delete", json!({"id": "clip-1"})).unwrap();
    assert_eq!(ids(), ["clip-2"]);
    assert!(call("clipboard.delete", json!({"id": "clip-1"})).is_err());
    assert!(call("clipboard.select", json!({"id": "clip-1"})).is_err());
}

#[test]
fn holding_delete_removes_one_clipboard_entry() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let path = home.0.path().join("ratspace/clipboard.db");
    let database = rusqlite::Connection::open(path).unwrap();
    database
        .execute_batch(
            "INSERT INTO entries (text, lines, position)
             VALUES ('one', 1, 1), ('two', 1, 2), ('three', 1, 3)",
        )
        .unwrap();
    let count = || -> i64 {
        database
            .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
            .unwrap()
    };
    let viewer = Viewer::attach(&info);
    home.run(&["component", "run", "clipboard", "--pane", "pane-1"]);
    until(|| home.run(&["pane", "inspect", "pane-2"])["component_ready"] == true);
    viewer.key(119, true); // Delete
    until(|| count() == 2);
    thread::sleep(Duration::from_millis(600));
    viewer.key(119, false);
    assert_eq!(count(), 2);
    viewer.key(119, true);
    viewer.key(119, false);
    until(|| count() == 1);
}

#[test]
fn deleting_a_clipboard_entry_that_is_already_gone_removes_its_row() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let path = home.0.path().join("ratspace/clipboard.db");
    let database = rusqlite::Connection::open(path).unwrap();
    database
        .execute_batch(
            "INSERT INTO entries (text, lines, position)
             VALUES ('one', 1, 1), ('two', 1, 2), ('three', 1, 3)",
        )
        .unwrap();
    let texts = || -> Vec<String> {
        let mut query = database.prepare("SELECT text FROM entries").unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let viewer = Viewer::attach(&info);
    home.run(&["component", "run", "clipboard", "--pane", "pane-1"]);
    until(|| home.run(&["pane", "inspect", "pane-2"])["component_ready"] == true);
    database
        .execute_batch("DELETE FROM entries WHERE text = 'three'")
        .unwrap();
    for _ in 0..2 {
        viewer.key(119, true); // Delete
        viewer.key(119, false);
    }
    until(|| texts() == ["one"]);
}

#[test]
fn reload_changes_the_clipboard_history_only_when_the_config_is_accepted() {
    let home = Home::new();
    home.run(&["open", "work"]);
    let path = home.0.path().join("ratspace/clipboard.db");
    let database = rusqlite::Connection::open(path).unwrap();
    database
        .execute_batch("INSERT INTO entries (text, lines, position) VALUES ('one', 1, 1)")
        .unwrap();
    let saved = || -> (i64, i64) {
        database
            .query_row(
                "SELECT max_entries, (SELECT count(*) FROM entries) FROM settings",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    };
    let disabled = "clipboard.history_entries = 0";
    home.config(&format!(
        "{disabled}\n[bindings.multiplexer]\nleader = 'bogus'"
    ));
    home.fails(&["-s", "work", "reload"]);
    assert_eq!(saved(), (100, 1));

    home.config(disabled);
    database.execute_batch("BEGIN IMMEDIATE").unwrap();
    let output = home.command(&["-s", "work", "reload"]).output().unwrap();
    database.execute_batch("COMMIT").unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("limit was not saved"), "{error}");
    assert_eq!(saved(), (100, 1));

    home.run(&["-s", "work", "reload"]);
    assert_eq!(saved(), (0, 0));
}

#[test]
fn closing_stops_the_host_unless_configured_to_detach() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&info);
    let shell = || home.run(&["-s", "work", "pane", "list"])[0]["pid"].clone();
    let pid = shell();
    home.config("compositor.detach_on_close = true");
    home.run(&["-s", "work", "reload"]);
    viewer.send(json!("Close"));
    until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
    let next = Viewer::attach(&info);
    assert_eq!(shell(), pid);

    home.config("");
    home.run(&["-s", "work", "reload"]);
    next.send(json!("Close"));
    assert_eq!(next.receive().0, json!("Quit"));
    until(|| home.run(&["session", "list"]) == json!([]));
    assert_eq!(home.run(&["session", "saved"]), json!(["work"]));
}

fn startup_viewer(home: &Home) -> (std::process::Child, Value, Viewer) {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    let mut host = home
        .command(&["host", "--splash"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(host.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let info: Value = serde_json::from_str(&line).unwrap();
    let viewer = Viewer::attach(&info);
    (host, info, viewer)
}

#[test]
fn quitting_at_startup_leaves_no_running_or_saved_desktop() {
    for close_window in [true, false] {
        let home = Home::new();
        // An explicit q must still quit when the window normally detaches.
        home.config(&format!(
            "bar.command = []\ncompositor.detach_on_close = {}",
            !close_window
        ));
        let (mut host, _, viewer) = startup_viewer(&home);
        if close_window {
            viewer.send(json!("Close"));
        } else {
            viewer.key(24, true); // q
        }
        assert_eq!(viewer.receive().0, json!("Quit"));
        until(|| host.try_wait().unwrap().is_some());
        assert!(host.wait().unwrap().success());
        assert_eq!(home.run(&["session", "list"]), json!([]));
        assert_eq!(home.run(&["session", "saved"]), json!([]));
    }
}

#[test]
fn a_held_key_reaches_components_as_one_press_then_repeats() {
    let home = Home::new();
    let recorder = home.0.path().join("recorder");
    let received = home.0.path().join("received");
    fs::write(
        &recorder,
        format!("#!/bin/sh\nexec cat 3>&1 > '{}'\n", received.display()),
    )
    .unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    let info = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&info);
    let stream = UnixStream::connect(info["socket"].as_str().unwrap()).unwrap();
    request(
        stream,
        "component.open",
        &json!({"component": recorder, "id": "pane-1"}),
    )
    .unwrap();
    let received = || fs::read_to_string(&received).unwrap_or_default();
    until(|| received().contains("FocusGained"));
    let kinds = || -> Vec<Value> {
        received()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .map(|request| request["Input"]["Key"]["kind"].clone())
            .filter(|kind| !kind.is_null())
            .collect()
    };
    viewer.key(116, true); // Down
    until(|| kinds().len() >= 3);
    viewer.key(116, false);
    let kinds = kinds();
    assert_eq!(kinds[0], "Press");
    assert!(kinds[1..].iter().all(|kind| kind == "Repeat"), "{kinds:?}");
}

#[test]
fn autogenerated_desktop_detaches_with_the_leader_and_keeps_its_shell() {
    let home = Home::new();
    let info = home.run(&["session", "create"]);
    let name = info["name"].as_str().unwrap();
    let viewer = Viewer::attach(&info);
    let inspect = || home.run(&["session", "inspect", name]);
    let shell = || home.run(&["-s", name, "pane", "list"])[0]["pid"].clone();
    let pid = shell();
    assert!(pid.is_number());
    until(|| inspect()["attached"] == true);
    viewer.key(SUPER_L, true);
    viewer.key(40, true); // D
    until(|| inspect()["attached"] == false);
    let _next = Viewer::attach(&info);
    assert_eq!(shell(), pid);
    home.run(&["session", "stop", name]);
    assert!(
        home.run(&["session", "saved"])
            .as_array()
            .unwrap()
            .contains(&info["name"])
    );
}

#[test]
fn detach_without_a_target_requires_a_single_attached_desktop() {
    let home = Home::new();
    let first = home.run(&["open", "work"]);
    let second = home.run(&["open", "other"]);
    home.fails(&["detach"]);
    let _a = Viewer::attach(&first);
    let b = Viewer::attach(&second);
    let attached = |name| home.run(&["session", "inspect", name])["attached"] == true;
    until(|| attached("work") && attached("other"));
    home.fails(&["detach"]);
    assert!(attached("work") && attached("other"));
    drop(b);
    until(|| !attached("other"));
    assert_eq!(home.run(&["detach"]), json!({"detached": true}));
    until(|| !attached("work"));
}

#[test]
fn edit_scrollback_keeps_the_live_shell_and_cleans_up_on_both_exit_paths() {
    use std::fs;
    let home = Home::new();
    let script = home.0.path().join("test editor");
    fs::write(
        &script,
        r#"
        printf '%s' "$1" > "$HOME/path"
        grep -qx 'history-1' "$1" && echo editing-history
        touch "$HOME/ready"
        read -r line
    "#,
    )
    .unwrap();
    home.config(&format!("env.EDITOR = \"sh '{}'\"", script.display()));
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    let shortcut = |code| {
        viewer.key(SUPER_L, true);
        viewer.key(code, true);
        viewer.key(code, false);
        viewer.key(SUPER_L, false);
    };
    let capture = || {
        home.run(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let original = home.run(&["pane", "list"])[0]["pid"].clone();
    home.run(&["send", "-b", "pane-1", "--submit",
        r#"for n in $(seq 1 80); do echo history-$n; done; while [ ! -e "$HOME/ready" ]; do sleep .02; done; echo still-"running""#]);
    until(|| capture().contains("history-80"));
    assert!(!capture().contains("history-1"));
    for force_close in [false, true] {
        shortcut(26); // E
        until(|| capture().contains("editing-history"));
        let path = fs::read_to_string(home.0.path().join("path")).unwrap();
        let directory = Path::new(&path).parent().unwrap();
        assert_eq!(
            directory.metadata().unwrap().permissions().mode() & 0o077,
            0
        );
        if force_close {
            shortcut(24); // Q
        } else {
            viewer.key(36, true); // Enter
            viewer.key(36, false);
        }
        until(|| capture().contains("still-running"));
        assert!(!directory.exists());
        let panes = home.run(&["pane", "list"]);
        assert_eq!(panes.as_array().unwrap().len(), 1);
        assert_eq!(panes[0]["pid"], original);
    }
}

#[test]
fn continuous_pty_output_yields_to_keyboard_input_in_another_pane() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    // Keep the frame outstanding to exercise input independently of presentation.
    let job = home.run(&["run", "--", "yes", "busy"]);
    let busy = job["id"].as_str().unwrap();
    let capture = |pane: &str| {
        home.run(&["capture", "-b", pane])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    until(|| capture(busy).contains("busy"));
    home.run(&["pane", "focus", "pane-1"]);
    peer.key(38, true);
    peer.key(38, false);
    until(|| capture("pane-1").trim_end().ends_with('a'));
    home.run(&["send", "-b", busy, "--key", "ctrl+c"]);
    until(|| home.run(&["pane", "list"]).as_array().unwrap().len() == 1);
}

#[test]
fn same_pixel_count_resize_draws_the_bottom_border_at_the_new_height() {
    let home = Home::new();
    home.config("compositor.style.active_border_color = '#ff0000'\nbar.command = []");
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    // Swap dimensions while the 800x480 frame is still in flight.
    viewer.send(json!({"Resize":{"width":480,"height":800,"scale":1.0}}));
    viewer.send(json!("Ready"));
    let (frame, file) = viewer.receive();
    assert_eq!(frame["Frame"]["damage"], json!([0, 0, 480, 800]));
    let mut pixels = Vec::new();
    file.unwrap().read_to_end(&mut pixels).unwrap();
    let rows = pixels.as_chunks::<4>().0.as_chunks::<480>().0;
    let red = |pixel: &&[u8; 4]| pixel[0] > 100 && pixel[1] < 60 && pixel[2] < 60;
    assert!(
        rows[720..]
            .iter()
            .any(|row| row.iter().filter(red).count() > 240),
        "missing bottom border after rotating the window"
    );
}

#[test]
fn session_pacing_respects_both_display_and_config() {
    let home = Home::new();
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let stats = || home.run(&["workspace", "stats"]);
    assert_eq!(stats()["frame_limit_mhz"], 60_000);
    // A pending frame must not block changes to the next frame's rate.
    for (refresh, limit) in [(48_000, 48_000), (144_000, 60_000)] {
        peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0,"refresh_mhz":refresh}}));
        until(|| stats()["refresh_mhz"] == refresh);
        assert_eq!(stats()["frame_limit_mhz"], limit);
    }
    home.config("output.max_fps = 120");
    home.run(&["reload"]);
    assert_eq!(stats()["frame_limit_mhz"], 120_000);
}

#[test]
fn layout_reload_keeps_caps_and_num_lock() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&info);
    let types = |code, text: &str| {
        viewer.key(code, true);
        viewer.key(code, false);
        until(|| {
            home.run(&["-s", "work", "capture", "-b", "pane-1"])["text"]
                .as_str()
                .unwrap()
                .trim_end()
                .ends_with(text)
        });
    };
    for lock in [66, 77] {
        viewer.key(lock, true);
        viewer.key(lock, false);
    }
    types(38, "A");
    types(79, "A7"); // Keypad 7
    home.config("[keyboard]\nlayout = 'fr'\n");
    home.run(&["-s", "work", "reload"]);
    types(38, "A7Q");
    types(79, "A7Q7");

    // Releasing Caps Lock must also survive a layout change independently of Num Lock.
    viewer.key(66, true);
    viewer.key(66, false);
    home.config("[keyboard]\nlayout = 'us'\n");
    home.run(&["-s", "work", "reload"]);
    types(38, "A7Q7a");
    types(79, "A7Q7a7");
}

#[test]
fn single_viewer_backpressure_resize_and_detach() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let stats = || home.run(&["workspace", "stats"]);
    assert_eq!(stats(), json!({"attached": false}));
    let peer = Viewer::attach(&info);
    assert_eq!(stats()["frames"]["sent"], 1);
    assert_eq!(Viewer::connect(&info).receive().0, "Busy");
    let inspect = || home.run(&["session", "inspect", "work"]);
    until(|| inspect()["attached"] == true);
    assert_eq!(inspect()["width"], 800);
    // Keep the frame outstanding. The API and PTY must still make progress.
    peer.send(json!({"Resize":{"width":960,"height":600,"scale":1.0}}));
    peer.key(38, true); // A
    peer.key(38, false);
    until(|| {
        home.run(&["-s", "work", "capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .trim_end()
            .ends_with('a')
    });
    assert_eq!(inspect()["width"], 800);
    peer.send(json!("Ready"));
    let (frame, file) = peer.receive();
    assert_eq!(stats()["frames"]["sent"], 2);
    assert_eq!(frame["Frame"]["damage"], json!([0, 0, 960, 600]));
    assert_eq!(file.unwrap().metadata().unwrap().len(), 960 * 600 * 4);
    peer.send(json!("Ready"));
    assert_eq!(home.run(&["detach", "work"]), json!({"detached":true}));
    until(|| inspect()["attached"] == false);
    assert_eq!(inspect()["pid"], info["pid"]);
    assert_eq!(
        home.run(&["-s", "work", "detach"]),
        json!({"detached":false})
    );
    let second = Viewer::attach(&info);
    second.key(SUPER_L, true); // default leader
    second.key(40, true); // D
    until(|| inspect()["attached"] == false);
    let third = Viewer::attach(&info);
    third.key(42 + 8, true); // Simulate a crash while holding Shift.
    drop(third);
    until(|| inspect()["attached"] == false);
    let fourth = Viewer::attach(&info);
    fourth.key(56, true); // B
    fourth.key(56, false);
    until(|| {
        home.run(&["-s", "work", "capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .trim_end()
            .ends_with("ab")
    });
}

#[test]
fn independent_windows_share_one_shell_across_close_orders() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let _peer = Viewer::attach(&info);
    let shell = home.run(&["pane", "list"])[0].clone();
    for mode in ["multiplexer", "space"] {
        home.run(&["mode", mode]);
        for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0]] {
            client::exercise_windows(
                UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
                order,
                |remaining| {
                    let snapshot = home.run(&["workspace", "snapshot"]);
                    let panes = snapshot["panes"].as_array().unwrap();
                    let apps = snapshot["apps"].as_array().unwrap();
                    assert_eq!(apps.len(), remaining);
                    assert_eq!(panes.len(), remaining.max(1));
                    assert_eq!(panes[0]["id"], shell["id"]);
                    assert_eq!(panes[0]["pid"], shell["pid"]);
                    for pair in panes.windows(2) {
                        let child = &pair[1];
                        assert_eq!(child["source_pane"], pair[0]["id"]);
                        assert_eq!(child["dialog"], false);
                        assert_eq!(child["floating"], false);
                        assert!(child["pid"].is_null());
                        assert_ne!(pair[0]["geometry"], child["geometry"]);
                        if mode == "space" {
                            assert_ne!(pair[0]["space"], child["space"]);
                        }
                    }
                    if remaining == 0 {
                        assert_eq!(panes[0]["focused"], true);
                    } else {
                        assert!(apps.iter().any(|a| a["focused"] == true));
                        for pane in panes {
                            assert!(apps.iter().any(|a| a["pane"] == pane["id"]));
                        }
                    }
                },
            );
        }
    }
}

#[test]
fn popups_stay_in_the_app_and_dialog_panes_restore_keyboard_focus() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let _peer = Viewer::attach(&info);
    for mode in ["multiplexer", "space"] {
        home.run(&["mode", mode]);
        let parent = home.run(&["pane", "list"])[0].clone();
        client::exercise_children(
            UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
            true,
            || {
                let snapshot = home.run(&["workspace", "snapshot"]);
                assert_eq!(snapshot["panes"].as_array().unwrap().len(), 1);
                assert_eq!(snapshot["apps"].as_array().unwrap().len(), 1);
            },
            || {
                let snapshot = home.run(&["workspace", "snapshot"]);
                let panes = snapshot["panes"].as_array().unwrap();
                assert_eq!(panes.len(), 2);
                assert_eq!(panes[0]["geometry"], parent["geometry"]);
                assert_eq!(panes[1]["dialog"], true);
                assert_eq!(panes[1]["floating"], true);
                assert!(panes[1]["pid"].is_null());
                assert_eq!(panes[1]["source_pane"], panes[0]["id"]);
                assert_eq!(snapshot["apps"][1]["pane"], panes[1]["id"]);
                assert_eq!(snapshot["apps"][1]["focused"], true);
                if mode == "space" {
                    assert_ne!(panes[0]["space"]["x"], panes[1]["space"]["x"]);
                    assert_eq!(snapshot["apps"][1]["space"]["selected"], true);
                }
                home.run(&["session", "save", "work"]);
            },
        );
        assert_eq!(home.run(&["pane", "list"]).as_array().unwrap().len(), 1);
    }
}

#[test]
fn viewer_loss_preserves_wayland_apps_and_components() {
    let home = Home::new();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let explorer = home.run(&[
        "-s",
        "work",
        "component",
        "run",
        "explorer",
        "--pane",
        "pane-1",
    ]);
    client::exercise(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            let apps = || home.run(&["-s", "work", "app", "list"]);
            let initial = apps();
            let names = || home.run(&["session", "inspect", "work"])["app_names"].clone();
            assert_eq!(names(), json!(["Test"]));
            let peer = Viewer::attach(&info);
            drop(peer);
            until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
            assert_eq!(names(), json!(["Test"]));
            let second = Viewer::attach(&info);
            second.send(json!("Ready"));
            home.config("font.size = 23.0\ncompositor.style.border = 'none'\nbar.command = []");
            home.run(&["-s", "work", "reload"]);
            assert_eq!(initial, apps());
            let panes = home.run(&["-s", "work", "pane", "list"]);
            assert_eq!(panes[1]["pid"], explorer["pid"]);
            home.run(&["-s", "work", "close", initial[0]["pane"].as_str().unwrap()]);
        },
    );
    until(|| home.run(&["session", "inspect", "work"])["app_names"].is_null());
}

#[test]
fn invalid_viewer_is_disconnected_without_losing_the_shell() {
    let home = Home::new();
    let info = home.run(&["session", "create", "work"]);
    let mut peer = Viewer::connect(&info);
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":9999999,"height":1,"scale":1.0}}));
    assert_eq!(peer.0.read(&mut [0; 16]).unwrap(), 0);
    assert_eq!(home.run(&["session", "inspect", "work"]), info);
    let _peer = Viewer::attach(&info);
}

#[test]
fn canceling_the_startup_picker_returns_to_the_splash_and_keeps_the_shell() {
    let home = Home::new();
    home.config("bar.command = []");
    let (mut host, info, viewer) = startup_viewer(&home);
    let name = info["name"].as_str().unwrap();
    let panes = || home.run(&["-s", name, "pane", "list"]);
    let shell = panes()[0]["pid"].clone();
    viewer.key(32, true); // o
    viewer.key(32, false);
    until(|| panes()[1]["component_ready"] == true);
    assert_eq!(panes()[1]["component"], "sessions");
    viewer.key(9, true); // Esc
    viewer.key(9, false);
    until(|| panes().as_array().unwrap().len() == 1);
    assert_eq!(panes()[0]["pid"], shell);
    viewer.key(24, true); // q on the splash quits instead of typing into the shell
    assert_eq!(viewer.receive().0, json!("Quit"));
    until(|| host.try_wait().unwrap().is_some());
    assert_eq!(home.run(&["session", "saved"]), json!([]));
}

#[test]
fn opening_from_an_empty_splash_switches_viewers_without_spawning_a_shell() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let info = home.run(&["open", "work"]);
    home.run(&["open", "other"]);
    let viewer = Viewer::attach(&info);
    home.run(&["-s", "work", "close", "pane-1"]);
    let snapshot = || home.run(&["-s", "work", "workspace", "snapshot"]);
    until(|| snapshot()["mode"] == "splash");
    viewer.key(32, true);
    viewer.key(32, false);
    until(|| snapshot()["panes"][0]["component_ready"] == true);
    let panes = snapshot()["panes"].clone();
    assert_eq!(panes.as_array().unwrap().len(), 1);
    assert_eq!(panes[0]["component"], "sessions");
    assert_eq!(panes[0]["source_panes"], json!([]));
    viewer.key(36, true); // Enter
    viewer.key(36, false);
    let (message, socket) = viewer.receive();
    assert_eq!(message, "Switch");
    assert!(socket.is_some());
    drop(viewer);
    until(|| snapshot()["mode"] == "splash" && snapshot()["output"]["attached"] == false);
}

#[test]
fn empty_session_can_detach_and_restart_from_the_splash() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    home.run(&["-s", "work", "close", "pane-1"]);
    let snapshot = || home.run(&["-s", "work", "workspace", "snapshot"]);
    until(|| snapshot()["mode"] == "splash");
    let viewer = Viewer::attach(&info);
    viewer.key(SUPER_L, true);
    viewer.key(40, true);
    until(|| snapshot()["output"]["attached"] == false);
    let next = Viewer::attach(&info);
    next.send(json!("Ready"));
    next.key(36, true); // Enter
    next.key(36, false);
    until(|| snapshot()["mode"] == "multiplexer");
    assert_eq!(snapshot()["panes"].as_array().unwrap().len(), 1);
}

#[test]
fn empty_desktop_shortcuts_spawn_on_the_attached_machine_only() {
    for desktop in [true, false] {
        let home = Home::new();
        let info = home.run(&["open", "viewer"]);
        home.run(&["open", "server"]);
        let snapshot = |name| home.run(&["-s", name, "workspace", "snapshot"]);
        home.run(&["-s", "server", "close", "pane-1"]);
        until(|| snapshot("server")["mode"] == "splash");
        ratspace_component::workspace::request(
            UnixStream::connect(info["socket"].as_str().unwrap()).unwrap(),
            "workspace.import",
            &json!({"target":"local:server", "desktop":desktop}),
        )
        .unwrap();
        home.run(&["-s", "viewer", "close", "pane-1"]);
        until(|| snapshot("viewer")["mode"] == "splash");
        let viewer = Viewer::attach(&info);
        viewer.send(json!("Ready"));
        viewer.shortcut(if desktop { 36 } else { 57 }, false);
        until(|| snapshot("viewer")["mode"] == "multiplexer");
        let panes = snapshot("viewer")["panes"].clone();
        assert_eq!(panes.as_array().unwrap().len(), 1);
        assert_eq!(panes[0]["remote"].is_object(), desktop);
        assert_eq!(
            snapshot("server")["panes"].as_array().unwrap().len(),
            usize::from(desktop)
        );
    }
}

#[test]
fn open_picker_in_a_pane_switches_the_existing_viewer() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&work);
    // The shell still has the old RATSPACE_SESSION after a rename.
    home.run(&["session", "rename", "work", "orbit"]);
    home.run(&["open", "other"]);
    home.run(&[
        "-s",
        "orbit",
        "send",
        "-b",
        "pane-1",
        "--submit",
        r#""$RATSPACE_BIN" open"#,
    ]);
    until(|| {
        let capture = home.run(&["-s", "orbit", "capture", "-b", "pane-1"]);
        let text = capture["text"].as_str().unwrap();
        text.contains("Current") && text.contains("other") && text.contains("Switch")
    });
    viewer.key(36, true); // Enter
    viewer.key(36, false);
    let (msg, socket) = viewer.receive();
    assert_eq!(msg, "Switch");
    assert!(socket.is_some());
    drop(viewer);
    until(|| home.run(&["session", "inspect", "orbit"])["attached"] == false);
    assert_eq!(
        home.run(&["session", "inspect", "orbit"])["pid"],
        work["pid"]
    );
    assert_eq!(home.run(&["-s", "orbit", "app", "list"]), json!([]));
}

#[test]
#[ignore = "requires a Wayland client with EGL and software rendering"]
fn remote_detach_returns_the_live_viewer_to_the_same_session_after_rename() {
    let home = Home::new();
    // Use another isolated Ratspace host as the display for a real winit viewer.
    let outer = home.run(&["open", "outer"]);
    let work = home.run(&["open", "work"]);
    let remote = home.run(&["open", "remote"]);
    let mut viewer = home
        .binary()
        .env(
            "WAYLAND_DISPLAY",
            outer["wayland_display"].as_str().unwrap(),
        )
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env_remove("SSH_TTY")
        .args(["attach", "work"])
        .spawn()
        .unwrap();
    let inspect = |name| home.run(&["session", "inspect", name]);
    until(|| inspect("work")["attached"] == true);
    home.run(&[
        "-s",
        "work",
        "send",
        "-b",
        "pane-1",
        "--submit",
        r#""$RATSPACE_BIN" attach local:remote"#,
    ]);
    until(|| inspect("work")["attached"] == false);
    home.run(&["session", "rename", "work", "renamed"]);
    let sessions = home.run(&["session", "list"]);
    let projection = sessions
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] != "outer" && s["name"] != "renamed" && s["name"] != "remote")
        .unwrap();
    let name = projection["name"].as_str().unwrap();
    until(|| inspect(name)["attached"] == true);
    let socket = UnixStream::connect(projection["socket"].as_str().unwrap()).unwrap();
    let inbox = ratspace_component::workspace::request(socket, "notification.list", &json!({}))
        .unwrap()
        .0;
    assert!(
        inbox[0]["body"].as_str().unwrap().contains("Super+D"),
        "{inbox}"
    );
    home.run(&["detach", name]);
    until(|| inspect("renamed")["attached"] == true);
    assert_eq!(inspect("renamed")["pid"], work["pid"]);
    assert_eq!(inspect("remote")["pid"], remote["pid"]);
    home.run(&["detach", "renamed"]);
    until(|| viewer.try_wait().unwrap().is_some_and(|s| s.success()));
}

#[test]
fn switch_reserves_the_next_host_without_interrupting_a_busy_session() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let other = home.run(&["open", "other"]);
    let peer = Viewer::attach(&work);
    let busy = Viewer::attach(&other);
    home.fails(&["-s", "work", "switch", "other"]);
    home.fails(&["-s", "work", "switch", "work"]);
    home.fails(&["-s", "work", "switch", "missing"]);
    assert_eq!(Viewer::connect(&work).receive().0, "Busy");
    assert_eq!(Viewer::connect(&other).receive().0, "Busy");
    drop(busy);
    until(|| home.run(&["session", "inspect", "other"])["attached"] == false);

    let result = home.run(&["-s", "work", "switch", "other"]);
    assert_eq!(result["switching"], "other");
    let (msg, socket) = peer.receive();
    assert_eq!(msg, "Switch");
    assert_eq!(Viewer::connect(&other).receive().0, "Busy");
    let next = Viewer(UnixStream::from(std::os::fd::OwnedFd::from(
        socket.unwrap(),
    )));
    next.0.set_nonblocking(false).unwrap();
    next.0
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    next.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
    let (msg, frame) = next.receive();
    assert_eq!(msg["Frame"]["width"], 800);
    assert!(frame.is_some());
    drop(peer);
    until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
    assert_eq!(
        home.run(&["session", "inspect", "work"])["pid"],
        work["pid"]
    );
    assert_eq!(
        home.run(&["session", "inspect", "other"])["pid"],
        other["pid"]
    );
    home.fails(&["-s", "work", "switch", "work"]);
    let _resumed = Viewer::attach(&work);
}

#[test]
fn sessions_component_deletes_saved_and_live_desktops_in_place() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&work);
    let press = |code| {
        viewer.key(code, true);
        viewer.key(code, false);
    };
    for saved in [true, false] {
        home.run(&["session", "create", "other"]);
        if saved {
            home.run(&["session", "stop", "other"]);
        }
        let picker = home.run(&["-s", "work", "component", "run", "sessions"]);
        let text = || {
            home.run(&[
                "-s",
                "work",
                "component",
                "inspect",
                picker["id"].as_str().unwrap(),
            ])["text"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert!(text().contains("other"));
        press(40); // d
        until(|| text().contains("Delete 'other'?"));
        press(57); // n
        until(|| text().contains("Current"));
        press(40);
        until(|| text().contains("Delete 'other'?"));
        press(29); // y
        until(|| {
            !text().contains("other")
                && home.run(&["session", "list"]).as_array().unwrap().len() == 1
        });
        assert!(text().contains("Current"));
        assert!(
            !home
                .run(&["session", "saved"])
                .as_array()
                .unwrap()
                .contains(&json!("other"))
        );
        press(9); // Escape closes the picker
        until(|| {
            home.run(&["-s", "work", "pane", "list"])
                .as_array()
                .unwrap()
                .len()
                == 1
        });
    }
}

#[test]
fn sessions_component_can_delete_its_own_desktop_after_confirmation() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&work);
    let picker = home.run(&["-s", "work", "component", "run", "sessions"]);
    let id = picker["id"].as_str().unwrap();
    // With only the current desktop running, the initial selection is New.
    for key in [45, 40] {
        // k, d
        viewer.key(key, true);
        viewer.key(key, false);
    }
    until(|| {
        home.run(&["-s", "work", "component", "inspect", id])["text"]
            .as_str()
            .unwrap()
            .contains("Closes this desktop")
    });
    viewer.key(29, true); // y
    until(|| home.run(&["session", "list"]) == json!([]));
    assert_eq!(home.run(&["session", "saved"]), json!([]));
}

#[test]
fn sessions_component_switches_and_closes_its_own_pane() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    home.run(&["open", "other"]);
    let viewer = Viewer::attach(&info);
    let picker = home.run(&["-s", "work", "component", "run", "sessions"]);
    let id = picker["id"].as_str().unwrap();
    let frame = home.run(&["-s", "work", "component", "inspect", id]);
    let text = frame["text"].as_str().unwrap();
    assert!(
        text.contains("Current") && text.contains("Detached"),
        "{text}"
    );
    viewer.key(36, true);
    viewer.key(36, false);
    let (msg, socket) = viewer.receive();
    assert_eq!(msg, "Switch");
    assert!(socket.is_some());
    drop(viewer);
    until(|| {
        home.run(&["-s", "work", "pane", "list"])
            .as_array()
            .unwrap()
            .len()
            == 1
    });
}

#[test]
fn exec_popup_toggles_a_floating_program_without_splitting_the_tab() {
    let home = Home::new();
    home.config(r#"
        compositor.animations.enabled = false
        [bindings.multiplexer]
        keys = [{ key = "g", with = "alt", action = "ExecPopup", command = ["sh"], width = 60, height = 80 }]
    "#);
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    let toggle = || {
        viewer.key(64, true); // Alt
        viewer.shortcut(42, false); // Super+G
        viewer.key(64, false);
    };
    let panes = || home.run(&["pane", "list"]);
    let original = panes()[0]["geometry"].clone();
    toggle();
    until(|| panes()[1]["floating"] == true);
    let open = panes();
    assert_eq!(open[0]["geometry"], original);
    assert_eq!(open[1]["focused"], true);
    assert_eq!(open[1]["command"], "sh");
    toggle();
    until(|| panes().as_array().unwrap().len() == 1);
    assert_eq!(panes()[0]["focused"], true);
}

#[test]
fn exec_shortcut_runs_in_the_shell_directory_without_creating_a_pane() {
    let home = Home::new();
    home.config(r#"
        [bindings.multiplexer]
        keys = [{ key = "v", action = "Exec", command = ["sh", "-c", 'echo "$RATSPACE_PANE $1" > result', "test", "literal $HOME"] }]
    "#);
    let project = home.0.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let pid = home.run(&["pane", "inspect", "pane-1"])["pid"]
        .as_u64()
        .unwrap();
    home.run(&["send", "-b", "pane-1", "--submit", "cd project"]);
    until(|| std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap() == project);
    peer.shortcut(55, false);
    until(|| {
        std::fs::read_to_string(project.join("result")).is_ok_and(|s| s == "pane-1 literal $HOME\n")
    });
    assert_eq!(home.run(&["pane", "list"]).as_array().unwrap().len(), 1);
}

#[test]
fn pane_and_tab_shortcuts_inherit_the_live_directory_unless_shift_is_held() {
    const N: u32 = 57;
    const T: u32 = 28;
    const SHIFT_L: u32 = 50;
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let project = home.0.path().join("my project");
    std::fs::create_dir(&project).unwrap();
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let cwd = |pane: &Value| {
        let pid = pane["pid"].as_u64().unwrap();
        std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap()
    };
    home.run(&["send", "-b", "pane-1", "--submit", "cd 'my project'"]);
    until(|| cwd(&home.run(&["pane", "inspect", "pane-1"])) == project);

    let snapshot = || home.run(&["workspace", "snapshot"]);
    let open = |key, shift, expected: &Path| {
        let before = snapshot();
        let index = before["panes"].as_array().unwrap().len();
        let tabs = before["tabs"].as_array().unwrap().len();
        peer.key(SUPER_L, true);
        if shift {
            peer.key(SHIFT_L, true);
        }
        peer.key(key, true);
        peer.key(key, false);
        if shift {
            peer.key(SHIFT_L, false);
        }
        peer.key(SUPER_L, false);
        until(|| snapshot()["panes"][index]["focused"] == true);
        let view = snapshot();
        let pane = &view["panes"][index];
        assert_eq!(cwd(pane), expected);
        assert_eq!(
            view["tabs"].as_array().unwrap().len(),
            tabs + usize::from(key == T)
        );
        if view["mode"] == "space" {
            assert_eq!(pane["space"]["selected"], true);
        }
    };
    for mode in ["multiplexer", "space"] {
        home.run(&["mode", mode]);
        for key in [N, T] {
            home.run(&["pane", "focus", "pane-1"]);
            open(key, false, &project);
            open(key, true, home.0.path());
        }
    }
    // A shell can stay in a directory that has been removed.
    home.run(&["pane", "focus", "pane-1"]);
    std::fs::remove_dir(project).unwrap();
    open(N, false, home.0.path());
}

#[test]
fn arrows_focus_tiles_but_keep_camera_controls_in_space() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    let active = || home.run(&["pane", "inspect"])["id"].clone();
    viewer.shortcut(57, false); // N
    until(|| active() == "pane-2");
    viewer.shortcut(113, false); // Left
    until(|| active() == "pane-1");
    viewer.shortcut(114, false); // Right
    until(|| active() == "pane-2");
    home.run(&["mode", "space"]);
    viewer.shortcut(113, false);
    viewer.shortcut(43, false); // H still cycles in Space.
    until(|| active() == "pane-1");
}

#[test]
fn pane_shortcuts_cross_tabs_only_in_space_and_follow_the_visible_app() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            let peer = Viewer::attach(&info);
            let snapshot = || home.run(&["workspace", "snapshot"]);
            let leader = |key| {
                peer.key(SUPER_L, true);
                peer.key(key, true);
                peer.key(key, false);
                peer.key(SUPER_L, false);
            };
            const H: u32 = 43;
            const L: u32 = 46;
            // Create tab 3 before tab 2 so creation order differs from layout order.
            leader(12); // 3
            leader(36); // Enter
            leader(11); // 2
            leader(36); // Enter
            leader(57); // N
            until(|| snapshot()["panes"][3]["focused"] == true);
            leader(L);
            until(|| snapshot()["panes"][2]["focused"] == true);
            leader(H);
            until(|| snapshot()["panes"][3]["focused"] == true);
            leader(10); // 1
            until(|| snapshot()["apps"][0]["focused"] == true);
            home.run(&["mode", "space"]);

            for (key, pane, tab) in [
                (L, 2, 1),
                (L, 3, 1),
                (L, 1, 2),
                (L, 0, 0),
                (H, 1, 2),
                (H, 3, 1),
            ] {
                leader(key);
                until(|| snapshot()["panes"][pane]["active"] == true);
                let view = snapshot();
                assert_eq!(view["tabs"][tab]["focused"], true);
                let target = if pane == 0 {
                    &view["apps"][0]
                } else {
                    &view["panes"][pane]
                };
                assert_eq!(target["focused"], true);
                assert_eq!(target["space"]["selected"], true);
            }
            home.run(&["mode", "multiplexer"]);
            assert_eq!(snapshot()["panes"][3]["focused"], true);
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn explicit_split_keys_choose_the_active_panes_axis() {
    let home = Home::new();
    home.config(
        r#"
        compositor.animations.enabled = false
        [bindings.multiplexer]
        leader = "super"
        keys = [
            { key = "v", action = "SplitRight" },
            { key = "s", action = "SplitDown" },
        ]
        "#,
    );
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    let panes = || home.run(&["pane", "list"]);
    viewer.shortcut(39, false); // S
    until(|| panes()[1]["active"] == true);
    viewer.shortcut(55, false); // V
    until(|| panes()[2]["active"] == true);
    let panes = panes();
    let top = &panes[0]["geometry"];
    let left = &panes[1]["geometry"];
    let right = &panes[2]["geometry"];
    assert_eq!(top["height"], left["y"]);
    assert_eq!(left["y"], right["y"]);
    assert_eq!(left["width"], right["x"]);
    assert_eq!(
        top["width"].as_u64().unwrap(),
        left["width"].as_u64().unwrap() + right["width"].as_u64().unwrap()
    );
}

#[test]
fn numbered_moves_follow_the_same_live_pane_and_preserve_links() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let snapshot = || home.run(&["workspace", "snapshot"]);
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["pane", "focus", "pane-1"]);
    let before = snapshot();

    // Moving the founding pane must not reuse the original tab's ID.
    peer.move_to_tab(9);
    until(|| snapshot()["tabs"][1]["number"] == "9");
    let split = snapshot();
    assert_eq!(split["tabs"][0]["id"], before["tabs"][0]["id"]);
    assert_ne!(split["tabs"][0]["id"], split["tabs"][1]["id"]);
    assert_eq!(split["tabs"][0]["panes"], json!(["pane-2"]));
    assert_eq!(split["tabs"][1]["panes"], json!(["pane-1"]));
    assert_eq!(split["panes"][0]["focused"], true);
    assert_eq!(split["panes"][0]["pid"], before["panes"][0]["pid"]);
    assert_eq!(split["panes"][1]["source_pane"], "pane-1");
    home.run(&["session", "save", "work"]);

    home.run(&["mode", "space"]);
    let old_position = snapshot()["panes"][0]["space"]["x"].clone();
    peer.move_to_tab(1);
    until(|| snapshot()["tabs"].as_array().unwrap().len() == 1);
    let joined = snapshot();
    assert_eq!(joined["tabs"][0]["id"], before["tabs"][0]["id"]);
    assert_eq!(joined["panes"][0]["focused"], true);
    assert_eq!(joined["panes"][0]["space"]["selected"], true);
    assert_ne!(joined["panes"][0]["space"]["x"], old_position);
    assert_eq!(joined["panes"][1]["pid"], before["panes"][1]["pid"]);
    assert_eq!(joined["panes"][1]["source_pane"], "pane-1");
    home.run(&["mode", "multiplexer"]);
    assert_eq!(snapshot()["panes"][0]["focused"], true);
}

#[test]
fn nested_clients_cannot_repeat_the_desktop_bar_shortcut() {
    let home = Home::new();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let mut viewer = None;
    let keys = client::exercise_with_buffer(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        (64, 64),
        |_| {
            let peer = viewer.insert(Viewer::attach(&info));
            for (first, second) in [(SUPER_L, 50), (50, SUPER_L)] {
                peer.key(first, true);
                peer.key(second, true);
                peer.key(first, false);
                peer.key(second, false);
            }
            peer.key(38, true); // A
            peer.key(38, false);
            // Close the window on the same connection, after all key events.
            peer.key(SUPER_L, true);
            peer.key(25, true); // W
            peer.key(25, false);
            peer.key(SUPER_L, false);
        },
    );
    // Wayland uses evdev codes. Both Shifts and the letter reach the client
    // with matching releases, while the desktop owns the physical leader.
    assert_eq!(keys, [42, 42, 42, 42, 30, 30]);
}

#[test]
fn numbered_moves_keep_the_focused_wayland_window_with_its_shell() {
    let home = Home::new();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            let peer = Viewer::attach(&info);
            let snapshot = || home.run(&["workspace", "snapshot"]);
            let original = snapshot();
            peer.move_to_tab(3);
            until(|| snapshot()["tabs"][0]["number"] == "3");
            let moved = snapshot();
            assert_eq!(moved["panes"][0]["pid"], original["panes"][0]["pid"]);
            assert_eq!(moved["apps"][0]["id"], original["apps"][0]["id"]);
            assert_eq!(moved["apps"][0]["pane"], "pane-1");
            assert_eq!(moved["apps"][0]["focused"], true);
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn restored_viewer_keeps_moved_floating_pane_and_layout() {
    let home = Home::new();
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let tap = |key| {
        peer.key(key, true);
        peer.key(key, false);
    };
    let leader = |key| {
        peer.key(SUPER_L, true);
        tap(key);
        peer.key(SUPER_L, false);
    };
    leader(57); // N
    let snapshot = || home.run(&["workspace", "snapshot"]);
    until(|| snapshot()["panes"].as_array().unwrap().len() == 2);
    leader(51); // backslash
    leader(41); // F
    leader(21); // =
    leader(58); // M
    tap(46); // L
    tap(9); // Escape
    until(|| snapshot()["panes"][1]["floating"] == true);
    home.run(&["detach", "work"]);
    let before = snapshot();
    let saved = home.run(&["session", "save", "work"]);
    assert_eq!(saved["saved"], "work");
    home.run(&["session", "stop", "work"]);
    let _peer = Viewer::attach(&home.run(&["open", "work"]));
    let after = snapshot();
    assert_eq!(before["tabs"], after["tabs"]);
    assert_eq!(after["tabs"][0]["layout"], "master-stack");
    assert_eq!(
        before["panes"][1]["geometry"],
        after["panes"][1]["geometry"]
    );
    assert_eq!(after["panes"][1]["floating"], true);
}

#[test]
fn switcher_restores_a_stopped_desktop_in_the_same_viewer() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    home.run(&["open", "other"]);
    home.run(&[
        "-s",
        "other",
        "component",
        "run",
        "notifications",
        "--pane",
        "pane-1",
    ]);
    home.run(&["session", "stop", "other"]);
    let viewer = Viewer::attach(&info);
    let picker = home.run(&["-s", "work", "component", "run", "sessions"]);
    let frame = home.run(&[
        "-s",
        "work",
        "component",
        "inspect",
        picker["id"].as_str().unwrap(),
    ]);
    let text = frame["text"].as_str().unwrap();
    assert!(
        text.contains("Saved") && text.matches("work").count() == 1,
        "{text}"
    );
    viewer.key(36, true);
    viewer.key(36, false);
    let (msg, socket) = viewer.receive();
    assert_eq!(msg, "Switch");
    assert!(socket.is_some());
    assert_eq!(
        home.run(&["-s", "other", "pane", "list"])[1]["component"],
        "notifications"
    );
}

#[test]
fn disconnected_viewer_does_not_leave_the_desktop_in_resize_mode() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    peer.key(SUPER_L, true);
    peer.key(27, true); // R
    peer.key(27, false);
    peer.key(SUPER_L, false);
    until(|| home.run(&["pane", "list"])[0]["focused"] == false);
    drop(peer);
    until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
    home.run(&["mode", "space"]);
    assert_eq!(home.run(&["pane", "list"])[0]["focused"], true);
}

#[test]
fn closing_float_releases_its_shell_before_the_last_frame_fades() {
    use std::os::unix::fs::FileExt;
    for enabled in [true, false] {
        let home = Home::new();
        home.config(&format!("bar.command = []\n[compositor.animations]\nenabled = {enabled}\npane_ms = 0\nclose_ms = 600"));
        let peer = Viewer::connect(&home.run(&["open", "work"]));
        assert_eq!(peer.receive().0, json!({"Hello":1}));
        peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
        let (_, file) = peer.receive();
        let file = file.unwrap();
        let center = || {
            peer.send(json!("Ready"));
            assert!(peer.receive().0["Frame"].is_object());
            let mut px = [0; 4];
            file.read_exact_at(&mut px, (240 * 800 + 400) * 4).unwrap();
            px[0]
        };
        peer.shortcut(57, false); // N
        peer.shortcut(41, false); // F
        until(|| home.run(&["pane", "list"])[1]["floating"] == true);
        home.run(&[
            "send",
            "-b",
            "pane-2",
            "--submit",
            r#"printf '\033[48;2;255;0;0m\033[2J'"#,
        ]);
        until(|| center() > 230);
        home.run(&["close", "pane-2"]);
        assert_eq!(home.run(&["pane", "list"]).as_array().unwrap().len(), 1);
        if enabled {
            assert!(center() > 150);
            until(|| (60..200).contains(&center()));
        }
        until(|| center() < 60);
    }
}

#[test]
fn hover_focus_changes_after_delay_only_when_enabled() {
    let home = Home::new();
    let base = "compositor.animations.enabled = false\nbar.command = []";
    home.config(&format!(
        "{base}\npointer.hover_focus = false\npointer.hover_focus_delay_ms = 400"
    ));
    let info = home.run(&["open", "work", "--size", "800x480"]);
    let peer = Viewer::attach(&info);
    let focused = |id: &str| home.run(&["pane", "inspect", id])["focused"] == true;
    peer.shortcut(57, false); // N
    until(|| focused("pane-2"));
    let motion = |x: f64, y: f64| {
        peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,y]}}}));
    };
    let center = |id: &str| {
        let panes = home.run(&["pane", "list"]);
        let panes = panes.as_array().unwrap();
        let pane = panes.iter().find(|pane| pane["id"] == id).unwrap();
        let value = |pane: &Value, key: &str| pane["geometry"][key].as_f64().unwrap();
        let cols = panes
            .iter()
            .map(|pane| value(pane, "x") + value(pane, "width"))
            .fold(0.0, f64::max);
        let rows = panes
            .iter()
            .map(|pane| value(pane, "y") + value(pane, "height"))
            .fold(0.0, f64::max);
        (
            (value(pane, "x") + value(pane, "width") / 2.0) / cols,
            (value(pane, "y") + value(pane, "height") / 2.0) / rows,
        )
    };
    let (one_x, one_y) = center("pane-1");
    let (two_x, two_y) = center("pane-2");

    // Off by default: hovering does not change focus.
    motion(one_x, one_y);
    std::thread::sleep(Duration::from_millis(450));
    assert!(focused("pane-2"), "hover focus changed while disabled");

    // Enabled with a delay: focus waits, then follows the pointer.
    home.config(&format!(
        "{base}\npointer.hover_focus = true\npointer.hover_focus_delay_ms = 400"
    ));
    home.run(&["reload"]);
    motion(two_x, two_y);
    motion(one_x, one_y);
    std::thread::sleep(Duration::from_millis(100));
    assert!(focused("pane-2"), "focus changed before the delay");
    until(|| focused("pane-1"));

    // Leaving before expiry cancels the pending focus change.
    motion(two_x, two_y);
    until(|| focused("pane-2"));
    motion(one_x, one_y);
    std::thread::sleep(Duration::from_millis(50));
    motion(two_x, two_y);
    std::thread::sleep(Duration::from_millis(450));
    assert!(focused("pane-2"), "pending hover focus was not cancelled");

    // Disabling on reload cancels a pending focus change.
    motion(one_x, one_y);
    home.config(&format!(
        "{base}\npointer.hover_focus = false\npointer.hover_focus_delay_ms = 400"
    ));
    home.run(&["reload"]);
    std::thread::sleep(Duration::from_millis(450));
    assert!(
        focused("pane-2"),
        "reload did not cancel pending hover focus"
    );
}

#[test]
fn hover_focus_in_space_selects_without_raising() {
    let home = Home::new();
    home.config(
        "compositor.animations.enabled = false\nbar.command = []\n\
         pointer.hover_focus = true\npointer.hover_focus_delay_ms = 0",
    );
    let info = home.run(&["open", "work", "--size", "800x480"]);
    let peer = Viewer::attach(&info);
    let focused = |id: &str| home.run(&["pane", "inspect", id])["focused"] == true;
    peer.shortcut(57, false); // N
    until(|| focused("pane-2"));
    home.run(&["mode", "space", "--fit"]);
    let snapshot = || home.run(&["workspace", "snapshot"]);
    until(|| snapshot()["mode"] == "space");
    let layers = |snapshot: &Value| {
        let mut layers: Vec<_> = snapshot["panes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|pane| {
                Some((
                    pane["id"].as_str()?.to_owned(),
                    pane["space"]["z"].as_u64()?,
                ))
            })
            .collect();
        layers.sort_unstable();
        layers
    };
    let before = layers(&snapshot());
    peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[0.2,0.5]}}}));
    until(|| focused("pane-1"));
    until(|| home.run(&["pane", "inspect", "pane-1"])["space"]["selected"] == true);
    assert_eq!(layers(&snapshot()), before, "hover focus reordered panes");
}

#[test]
fn a_floating_terminal_owns_clicks_over_a_wayland_window() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise_with_buffer(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        (800, 480),
        |_| {
            let peer = Viewer::attach(&info);
            let panes = || home.run(&["pane", "list"]);
            peer.shortcut(57, false); // N
            until(|| panes()[1]["focused"] == true);
            peer.shortcut(41, false); // F
            until(|| panes()[1]["floating"] == true);
            let click = |x: f64| {
                peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,0.5]}}}));
                for pressed in [true, false] {
                    peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}));
                }
            };
            click(0.04);
            until(|| home.run(&["app", "list"])[0]["focused"] == true);
            click(0.5);
            until(|| panes()[1]["focused"] == true);
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn floating_pane_tracks_motion_before_release_without_animations() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let peer = Viewer::connect(&home.run(&["open", "work"]));
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
    let (_, file) = peer.receive();
    let file = file.unwrap();
    let frame = || {
        peer.send(json!("Ready"));
        assert!(peer.receive().0["Frame"].is_object());
        let mut bytes = vec![0; 800 * 480 * 4];
        file.read_exact_at(&mut bytes, 0).unwrap();
        bytes
    };
    let motion = |x: f64| peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,0.5]}}}));
    let button = |pressed: bool| {
        peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}))
    };
    peer.key(SUPER_L, true);
    peer.key(41, true); // F
    peer.key(41, false);
    until(|| home.run(&["pane", "list"])[0]["floating"] == true);
    let initial = home.run(&["pane", "list"])[0]["geometry"].clone();
    motion(0.5);
    button(true);
    let before = frame();
    motion(0.9);
    let preview = frame();
    // The old left edge must disappear while the button is still down.
    assert!((160..260).any(|y| {
        let start = (800 * y + 60) * 4;
        before[start..start + 400] != preview[start..start + 400]
    }));
    button(false);
    peer.key(SUPER_L, false);
    until(|| home.run(&["pane", "list"])[0]["geometry"]["x"].as_u64() > initial["x"].as_u64());
    let after = home.run(&["pane", "list"])[0]["geometry"].clone();
    for field in ["y", "width", "height"] {
        assert_eq!(after[field], initial[field]);
    }
}

#[test]
fn wallpaper_blends_once_across_panes_and_stays_out_of_space() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    let config = "compositor.animations.enabled = false\nbar.command = []\n\
                  [theme]\nbackground = '#000000'\nbackground_image = 'sky.png'";
    home.config(config);
    let path = home.0.path().join("ratspace/sky.png");
    image::RgbImage::from_pixel(32, 24, image::Rgb([200, 150, 100]))
        .save(&path)
        .unwrap();
    let peer = Viewer::connect(&home.run(&["open", "work"]));
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
    let (_, file) = peer.receive();
    let file = file.unwrap();
    let pixel = |x: u64| {
        let mut rgba = [0; 4];
        file.read_exact_at(&mut rgba, (800 * 240 + x) * 4).unwrap();
        rgba
    };
    let next_frame = || {
        peer.send(json!("Ready"));
        assert!(peer.receive().0["Frame"].is_object());
    };
    assert_eq!(pixel(200), [40, 30, 20, 255]);
    peer.shortcut(11, false); // An empty tab shows the wallpaper without pane opacity.
    until(|| home.run(&["tab", "list"])[1]["focused"] == true);
    next_frame();
    assert_eq!(pixel(200), [200, 150, 100, 255]);
    peer.shortcut(53, false);
    until(|| home.run(&["tab", "list"]).as_array().unwrap().len() == 1);
    next_frame();
    assert_eq!(pixel(200), [40, 30, 20, 255]);
    home.config(&format!("{config}\npane_opacity = 0.5"));
    home.run(&["reload"]);
    next_frame();
    assert_eq!(pixel(200), [100, 75, 50, 255]);
    peer.key(SUPER_L, true);
    for key in [57, 21] {
        // N, then = to enlarge the new pane's font.
        peer.key(key, true);
        peer.key(key, false);
    }
    peer.key(SUPER_L, false);
    until(|| home.run(&["pane", "list"])[1]["focused"] == true);
    next_frame();
    assert_eq!(pixel(600), pixel(200));
    home.run(&["mode", "space"]);
    next_frame();
    assert_ne!(pixel(200), [100, 75, 50, 255]);
    home.run(&["mode", "multiplexer"]);
    next_frame();
    assert_eq!(pixel(600), [100, 75, 50, 255]);
    home.config(&format!("{config}\npane_opacity = 1.1"));
    home.fails(&["reload"]);
    home.config(config);
    std::fs::write(&path, "broken image").unwrap();
    home.fails(&["reload"]);
    assert_eq!(pixel(600), [100, 75, 50, 255]);

    // Replacing an image at the same path must also invalidate the scene.
    image::RgbImage::from_pixel(32, 24, image::Rgb([20, 40, 80]))
        .save(&path)
        .unwrap();
    home.config(&format!("{config}\npane_opacity = 0.5"));
    home.run(&["reload"]);
    next_frame();
    assert_eq!(pixel(600), [10, 20, 40, 255]);
    home.config(
        "compositor.animations.enabled = false\nbar.command = []\ntheme.background = '#000000'",
    );
    home.run(&["reload"]);
    next_frame();
    assert_eq!(pixel(600), [0, 0, 0, 255]);
}

#[test]
fn restored_space_keeps_the_grid_after_a_global_font_change() {
    let home = Home::new();
    let info = home.run(&["open", "work", "--size", "800x480"]);
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["mode", "space"]);
    let peer = Viewer::attach(&info);
    let dimensions = || {
        let v = home.run(&["component", "inspect", "pane-2"]);
        (v["cols"].as_u64().unwrap(), v["rows"].as_u64().unwrap())
    };
    let initial = dimensions();
    peer.key(SUPER_L, true);
    peer.key(50, true); // Shift
    peer.key(21, true); // =
    peer.key(21, false);
    peer.key(50, false);
    peer.key(SUPER_L, false);
    until(|| dimensions() != initial);
    let changed = dimensions();
    let panes = || home.run(&["pane", "list"]);
    let placed = panes();
    home.config("theme.background = '#204060'\nbar.command = []");
    home.run(&["reload"]);
    assert_eq!(dimensions(), changed);
    assert_eq!(panes()[0]["space"], placed[0]["space"]);
    assert_eq!(panes()[1]["space"], placed[1]["space"]);
    home.run(&["session", "stop", "work"]);
    home.run(&["open", "work"]);
    assert_eq!(dimensions(), changed);
}

#[test]
fn reload_updates_shortcuts_and_replaces_the_attached_bar_safely() {
    let home = Home::new();
    home.config("bar.command = []");
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    let provider = home.0.path().join("started");
    let config = format!(
        r#"
        [bindings.multiplexer]
        leader = "alt"
        keys = [{{ key = "t", action = "NewTab" }}]
        [bar]
        command = ["sh", "-c", "echo $$ >> {}; exec sleep 60"]
    "#,
        provider.display()
    );
    home.config(&config);
    home.run(&["-s", "work", "reload"]);
    until(|| std::fs::read_to_string(&provider).is_ok_and(|s| !s.is_empty()));
    let initial = std::fs::read_to_string(&provider).unwrap();
    let process = Path::new("/proc").join(initial.trim());
    home.run(&["-s", "work", "reload"]);
    home.config("bar.command = ['/missing/ratspace-test-command']");
    home.fails(&["-s", "work", "reload"]);
    assert!(process.exists());
    peer.key(64, true); // Custom Alt leader
    peer.key(28, true); // t
    peer.key(28, false);
    peer.key(64, false);
    until(|| {
        home.run(&["-s", "work", "tab", "list"])
            .as_array()
            .unwrap()
            .len()
            == 2
    });
    assert_eq!(std::fs::read_to_string(provider).unwrap(), initial);
    home.config("bar.command = []");
    home.run(&["-s", "work", "reload"]);
    until(|| !process.exists());
    assert_eq!(home.run(&["session", "inspect", "work"])["attached"], true);
}

#[test]
fn sessions_picker_reloads_the_highlighted_host_without_switching() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let peer = Viewer::attach(&work);
    home.run(&["open", "other"]);
    home.config("[font");
    let picker = home.run(&["-s", "work", "component", "run", "sessions"]);
    let text = || {
        home.run(&[
            "-s",
            "work",
            "component",
            "inspect",
            picker["id"].as_str().unwrap(),
        ])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let other = || home.run(&["-s", "other", "pane", "list"])[0].clone();
    let before = other();
    let reload = || {
        peer.key(27, true);
        peer.key(27, false);
    };
    assert!(text().contains("r Reload"));
    reload();
    until(|| text().contains("Reload failed"));
    home.config("font.size = 16.0");
    reload();
    until(|| text().contains("Reloaded other"));
    assert_ne!(other()["geometry"], before["geometry"]);
    assert_eq!(other()["pid"], before["pid"]);
    assert_eq!(home.run(&["session", "inspect", "work"])["attached"], true);
    assert_eq!(
        home.run(&["session", "inspect", "other"])["attached"],
        false
    );
}

#[test]
fn tty_reattach_updates_wayland_scale_without_changing_physical_size() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    for (scale, advertised) in [(1.5, 2), (1.0, 1)] {
        let peer = Viewer::connect(&info);
        assert_eq!(peer.receive().0, json!({"Hello":1}));
        peer.send(json!({"Resize":{"width":800, "height":480, "scale":scale, "tty":true}}));
        let (frame, file) = peer.receive();
        assert_eq!(frame["Frame"]["damage"], json!([0, 0, 800, 480]));
        assert_eq!(file.unwrap().metadata().unwrap().len(), 800 * 480 * 4);
        let socket = UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap();
        assert_eq!(client::output_scale(socket), advertised);
        client::check_initial_size(
            UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
            if scale == 1.5 { (534, 320) } else { (800, 480) },
        );
        drop(peer);
        until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
    }
}

#[test]
fn tty_viewer_gets_pointer_reload_only_after_valid_settings() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::connect(&info);
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":800, "height":480, "scale":1.0, "tty":true}}));
    assert!(peer.receive().0["Frame"].is_object());
    home.config("pointer.mouse_acceleration = 2.0");
    home.fails(&["-s", "work", "reload"]);
    home.config("pointer.cursor_size = 48");
    home.run(&["-s", "work", "reload"]);
    assert_eq!(peer.receive().0, json!("ReloadPointer"));
    peer.send(json!("Ready"));
    assert!(peer.receive().0["Frame"].is_object());
}

#[test]
fn modified_click_opens_one_url_in_the_source_desktop() {
    use std::fs;
    const CTRL_L: u32 = 37;
    const SHIFT_L: u32 = 50;
    let home = Home::new();
    let dir = home.0.path();
    let opener = dir.join("xdg-open");
    fs::write(
        &opener,
        r#"#!/bin/sh
printf '%s %s %s %s\n' "$#" "$1" "$RATSPACE_PANE" "$WAYLAND_DISPLAY" >> "$HOME/opened"
"#,
    )
    .unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();
    home.config(&format!(
        "compositor.animations.enabled = false\nenv.PATH = '{0}:/usr/bin:/bin'",
        dir.display()
    ));
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    // Fill the viewport so the center hits a link at any terminal font size.
    let output = concat!(
        r"printf '\033]8;;https://example.invalid/?a=1&b=2\007'; ",
        r#"i=0; while [ "$i" -lt 800 ]; do printf link; i=$((i+1)); done; "#,
        r"printf '\033]8;;\007\nDONE\n'",
    );
    home.run(&["send", "-b", "pane-1", "--submit", output]);
    until(|| {
        home.run(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains("\nDONE")
    });
    let motion = |x: f64| peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,0.5]}}}));
    let button = |pressed: bool| {
        peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}))
    };
    motion(0.5);
    button(true);
    button(false);
    peer.key(CTRL_L, true);
    button(true);
    motion(0.6);
    motion(0.5);
    button(false);
    let mut expected = String::new();
    for mode in ["multiplexer", "space"] {
        home.run(&["mode", mode]);
        motion(0.5);
        button(true);
        button(false);
        expected.push_str(&format!(
            "1 https://example.invalid/?a=1&b=2 pane-1 {}\n",
            info["wayland_display"].as_str().unwrap()
        ));
        until(|| {
            fs::read_to_string(dir.join("opened"))
                .is_ok_and(|s| s.lines().count() >= expected.lines().count())
        });
        assert_eq!(fs::read_to_string(dir.join("opened")).unwrap(), expected);
    }
    peer.key(CTRL_L, false);
    home.run(&["mode", "multiplexer"]);
    // No OSC 8 markup. Moving over text before pressing Shift must work too.
    let plain = r#"i=0; while [ "$i" -lt 80 ]; do printf '(https://example.invalid/a).\n'; i=$((i+1)); done; printf 'PLAIN\n'"#;
    home.run(&["send", "-b", "pane-1", "--submit", plain]);
    until(|| {
        home.run(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains("\nPLAIN")
    });
    motion(0.2);
    peer.key(SHIFT_L, true);
    button(true);
    button(false);
    peer.key(SHIFT_L, false);
    expected.push_str(&format!(
        "1 https://example.invalid/a pane-1 {}\n",
        info["wayland_display"].as_str().unwrap()
    ));
    until(|| fs::read_to_string(dir.join("opened")).is_ok_and(|s| s == expected));
}

#[test]
fn shift_updates_link_cursor_without_motion() {
    const SHIFT_L: u32 = 50;
    let home = Home::new();
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let output = r#"i=0; while [ "$i" -lt 80 ]; do printf 'https://example.invalid/\n'; i=$((i+1)); done; printf 'DONE\n'"#;
    home.run(&["send", "-b", "pane-1", "--submit", output]);
    until(|| {
        home.run(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains("\nDONE")
    });
    peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[0.2,0.5]}}}));
    peer.key(SHIFT_L, true);
    assert_eq!(peer.receive().0, json!({"Cursor":"pointer"}));
    peer.key(SHIFT_L, false);
    assert_eq!(peer.receive().0, json!({"Cursor":"default"}));
}

#[test]
fn touchpad_scroll_moves_individual_rows_and_reloads_without_changing_wheel_steps() {
    let home = Home::new();
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    home.run(&[
        "-s",
        "work",
        "send",
        "-b",
        "pane-1",
        "--submit",
        "seq 1 100",
    ]);
    let first = || {
        let capture = home.run(&["-s", "work", "capture", "-b", "pane-1"]);
        capture["text"]
            .as_str()
            .unwrap()
            .lines()
            .next()
            .and_then(|line| line.trim().parse::<i32>().ok())
            .unwrap_or_default()
    };
    until(|| first() > 50);
    let initial = first();
    peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[0.5,0.5]}}}));
    let scroll = |source: &str, pixels: Option<f64>, ticks: Option<f64>| {
        peer.send(json!({"Pointer":{"Scroll":{"time":2,"data":{
            "source":source,"amount":[pixels,null],"v120":[ticks,null],"inverted":[false,false]
        }}}}));
    };
    scroll("Finger", Some(-3.0), None);
    scroll("Finger", Some(-3.0), None);
    until(|| first() == initial - 1);
    home.config("pointer.touchpad_scroll_speed = 0.0");
    home.fails(&["-s", "work", "reload"]);
    home.config("pointer.touchpad_scroll_speed = 2.0");
    home.run(&["-s", "work", "reload"]);
    scroll("Continuous", Some(-8.0), None);
    until(|| first() == initial - 3);
    scroll("Wheel", None, Some(-120.0));
    until(|| first() == initial - 6);
}

#[test]
fn reload_can_finish_a_space_transition_and_disable_motion() {
    let home = Home::new();
    home.config("compositor.animations.space_ms = 30000");
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let mode = || home.run(&["workspace", "snapshot"])["mode"].clone();
    let geometry = || home.run(&["pane", "list"])[0]["geometry"].clone();
    let before = geometry();
    home.run(&["mode", "space"]);
    // Mode switches block conflicting focus changes until the transition ends.
    home.fails(&["mode", "multiplexer"]);
    home.config("compositor.animations.space_ms = -1");
    home.fails(&["reload"]);
    home.fails(&["mode", "multiplexer"]);
    home.config("compositor.animations.space_ms = 0");
    home.run(&["reload"]);
    home.run(&["mode", "multiplexer"]);
    assert_eq!(mode(), "multiplexer");
    home.run(&["mode", "space"]);
    assert_eq!(mode(), "space");
    home.config("compositor.animations.space_ms = 30000");
    home.run(&["reload"]);
    home.run(&["mode", "multiplexer"]);
    home.config("compositor.animations.enabled = false\nfont.size = 17.0");
    home.run(&["reload"]);
    assert_eq!(mode(), "multiplexer");
    let after = geometry();
    assert_ne!(before, after);
    home.run(&["mode", "space"]);
    home.run(&["mode", "multiplexer"]);
    assert_eq!(geometry(), after);
    home.run(&["close", "pane-1"]);
    until(|| mode() == "splash");
    peer.key(36, true);
    peer.key(36, false);
    until(|| mode() == "multiplexer");
}

#[test]
fn space_zoom_scales_the_frame_without_reflowing_the_client() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let peer = Viewer::connect(&info);
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":1280,"height":720,"scale":1.0}}));
    let frame = peer.receive().1.unwrap();
    home.run(&["mode", "space"]);
    client::exercise_with_buffer(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        (64, 64),
        |size| {
            // The shared-memory client is a black square on a non-black starfield.
            let width = || {
                peer.send(json!("Ready"));
                assert!(peer.receive().0["Frame"].is_object());
                let mut row = [0; 1280 * 4];
                frame.read_exact_at(&mut row, 1280 * 360 * 4).unwrap();
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|pixel| pixel[..3] == [0, 0, 0])
                    .count()
            };
            let initial = width();
            assert!(initial > 200, "client not visible: {initial}");
            let original = size();
            assert_eq!(original, (1280, 720));
            let tap = |code| {
                peer.key(code, true);
                peer.key(code, false);
            };
            let mut zoom = |code| {
                peer.key(SUPER_L, true);
                peer.key(37, true); // Ctrl
                for _ in 0..3 {
                    tap(code)
                }
                peer.key(37, false);
                peer.key(SUPER_L, false);
                // Let the camera settle past the former deferred configure deadline.
                std::thread::sleep(Duration::from_millis(250));
                let projected = width();
                assert_eq!(size(), original);
                projected
            };
            let small = zoom(20); // minus
            assert!(small < initial && small > 0, "{small} vs {initial}");
            assert!(zoom(21) > small); // equals
            peer.key(SUPER_L, true);
            tap(27); // R
            peer.key(SUPER_L, false);
            tap(43); // H
            until(|| size().0 < original.0);
            assert_eq!(size().1, original.1);
            tap(9); // Escape leaves resize mode
            until(|| home.run(&["app", "list"])[0]["focused"] == true);
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn tty_space_transition_keeps_other_tabs_windows_and_viewer_alive() {
    let home = Home::new();
    // Hold the first few frames near one cell, even on a slow debug build.
    home.config("compositor.animations.space_ms = 30000\ncompositor.animations.tab_ms = 0");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let peer = Viewer::connect(&info);
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":1280,"height":720,"scale":1.0,"tty":true}}));
    let frame = peer.receive().1.unwrap();
    let shortcut = |code| {
        peer.key(SUPER_L, true);
        peer.key(code, true);
        peer.key(code, false);
        peer.key(SUPER_L, false);
    };
    shortcut(28); // T
    until(|| home.run(&["tab", "list"])[1]["focused"] == true);
    client::exercise_with_buffer(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        (3200, 2000),
        |_| {
            shortcut(10); // 1
            until(|| home.run(&["tab", "list"])[0]["focused"] == true);
            shortcut(65); // Space
            peer.send(json!("Ready"));
            assert!(peer.receive().0["Frame"].is_object());
            // The other tab's black window should still draw at the center.
            use std::os::unix::fs::FileExt;
            let mut pixels = vec![0; 1280 * 4 * 48];
            frame.read_exact_at(&mut pixels, 1280 * 4 * 336).unwrap();
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[..3] == [0, 0, 0])
            );
            assert_eq!(home.run(&["workspace", "snapshot"])["mode"], "space");
            home.config("compositor.animations.enabled = false");
            home.run(&["reload"]);
            assert_eq!(peer.receive().0, json!("ReloadPointer"));
            shortcut(65);
            until(|| home.run(&["workspace", "snapshot"])["mode"] == "multiplexer");
            peer.send(json!("Ready"));
            assert!(peer.receive().0["Frame"].is_object());
            peer.key(SUPER_L, true);
            peer.key(40, true); // D still detaches intentionally.
            until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
            home.run(&["close", "pane-2"]);
        },
    );
}

#[test]
fn unavailable_render_node_falls_back_to_shared_memory() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::connect(&info);
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0,"render_node":0}}));
    let (msg, file) = peer.receive();
    assert_eq!(msg["Frame"]["damage"], json!([0, 0, 800, 480]));
    assert_eq!(file.unwrap().metadata().unwrap().len(), 800 * 480 * 4);
}

#[test]
#[ignore = "requires a DRM render node with EGL and linear DMA-BUF support"]
fn gpu_session_resizes_and_survives_import_rejection_and_reattach() {
    use std::os::unix::fs::MetadataExt;
    let node = std::fs::metadata("/dev/dri/renderD128").unwrap().rdev();
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::connect(&info);
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    let resize = |width| {
        peer.send(json!({"Resize":{"width":width,"height":480,"scale":1.0,"render_node":node}}))
    };
    resize(800);
    for (index, slot) in [0, 1, 0].into_iter().enumerate() {
        let (msg, file) = peer.receive();
        assert_eq!(msg["GpuFrame"]["slot"], slot);
        assert_eq!(file.is_some(), index < 2);
        assert_eq!(file.is_some(), msg["GpuFrame"]["stride"].is_number());
        peer.key(38, true);
        peer.key(38, false);
        peer.send(json!("Ready"));
    }
    resize(960);
    loop {
        let (msg, file) = peer.receive();
        assert!(msg["GpuFrame"].is_object());
        if msg["GpuFrame"]["width"] == 960 {
            assert!(file.is_some());
            break;
        }
        peer.send(json!("Ready"));
    }
    peer.send(json!("RejectGpu"));
    let (msg, file) = peer.receive();
    assert_eq!(msg["Frame"]["damage"], json!([0, 0, 960, 480]));
    let mut bytes = Vec::new();
    file.unwrap().read_to_end(&mut bytes).unwrap();
    assert!(bytes.as_chunks::<4>().0.iter().any(|p| p != &bytes[..4]));
    drop(peer);
    until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
    let _legacy = Viewer::attach(&info);
}

#[test]
fn sessions_picker_renames_the_attached_desktop_in_place() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&work);
    let picker = home.run(&["component", "run", "sessions"]);
    let text = || {
        home.run(&["component", "inspect", picker["id"].as_str().unwrap()])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let press = |code| {
        viewer.key(code, true);
        viewer.key(code, false);
    };
    press(45); // k selects the current session
    until(|| text().contains("F2 Rename"));
    press(68); // F2
    until(|| text().contains("Rename session"));
    press(9); // Escape cancels the edit
    until(|| text().contains("Current"));
    for key in [68, 27, 40, 36] {
        // F2, r, d, Enter
        press(key);
    }
    until(|| home.run(&["session", "list"])[0]["name"] == "rd");
    let info = home.run(&["session", "inspect", "rd"]);
    assert_eq!(info["attached"], true);
    assert_eq!(info["socket"], work["socket"]);
    until(|| text().contains("Current") && text().contains("rd"));
    press(36);
    until(|| home.run(&["pane", "list"]).as_array().unwrap().len() == 1);
}

#[test]
fn closing_a_tab_keeps_its_shared_shell_alive() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    let state = || home.run(&["workspace", "snapshot"]);
    let pid = state()["panes"][0]["pid"].clone();
    let shortcut = |key| {
        peer.key(SUPER_L, true);
        peer.key(key, true);
        peer.key(key, false);
        peer.key(SUPER_L, false);
    };
    shortcut(33); // Super+P
    until(|| state()["panes"][0]["pinned_all"] == true);
    shortcut(28); // Super+T
    until(|| state()["panes"][0]["tabs"].as_array().unwrap().len() == 2);
    shortcut(53); // Super+X
    until(|| state()["tabs"].as_array().unwrap().len() == 1);
    assert_eq!(state()["panes"][0]["pid"], pid);
    shortcut(33);
    until(|| state()["panes"][0]["pinned_all"] == false);
}

#[test]
fn snapshot_selection_and_management_are_separate() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let peer = Viewer::connect(&home.run(&["open", "work"]));
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
    let (_, file) = peer.receive();
    let file = file.unwrap();
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["mode", "space", "--fit"]);
    let tap = |key| {
        peer.key(key, true);
        peer.key(key, false)
    };
    let motion = |x: f64, y: f64| peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,y]}}}));
    let button = |pressed: bool| {
        peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}))
    };
    let select = || {
        motion(0.99, 0.99);
        button(true);
        motion(0.01, 0.01);
        button(false);
    };
    let list = || home.run(&["pane", "list"]);
    let saved = || home.run(&["snapshot", "list"]);
    motion(0.5, 0.5);
    peer.shortcut(39, false); // Super+S
    peer.send(json!("Ready"));
    assert_eq!(peer.receive().0, json!({"Cursor":"crosshair"}));
    assert!(peer.receive().0["Frame"].is_object());
    select();
    // Type "playground" and correct a stray character.
    for code in [33, 46, 38, 29, 42, 27, 32, 30, 57, 40] {
        tap(code);
    }
    tap(57); // n
    tap(113); // Left
    tap(119); // Delete
    until(|| list()[0]["focused"] == false);
    peer.send(json!("Ready"));
    while !peer.receive().0["Frame"].is_object() {}
    let mut pixels = vec![0; 800 * 480 * 4];
    file.read_exact_at(&mut pixels, 0).unwrap();
    // A row of alternating gold dashes should already surround the selection
    // while the name field is active, before committing to disk.
    let gold = |p: &[u8; 4]| p[0] > 220 && p[1] > 155 && p[2] < 105;
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .as_chunks::<800>()
            .0
            .iter()
            .any(|row| {
                row.windows(2)
                    .filter(|pair| !gold(&pair[0]) && gold(&pair[1]))
                    .count()
                    > 25
            })
    );
    tap(36); // Enter
    until(|| saved() == json!(["playground"]));
    peer.shortcut(39, false);
    tap(36); // No restore picker on Super+S.
    tap(9); // Esc
    until(|| list().as_array().unwrap().len() == 2);
    home.run(&["component", "run", "snapshots", "--pane", "pane-1"]);
    let shows = |text: &str| {
        home.run(&["component", "inspect", "pane-3"])["text"]
            .as_str()
            .unwrap_or_default()
            .contains(text)
    };
    until(|| shows("✦ playground"));
    tap(40); // d
    tap(54); // c
    tap(36);
    until(|| saved() == json!(["c", "playground"]));
    tap(119); // Delete
    until(|| shows("Delete c?"));
    tap(29); // y
    until(|| saved() == json!(["playground"]));
    tap(57); // n
    until(|| {
        list()
            .as_array()
            .unwrap()
            .iter()
            .all(|pane| pane["focused"] == false)
    });
    select();
    tap(36); // Accept the suggested name.
    until(|| saved().as_array().unwrap().len() == 2);
    assert!(
        saved()
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name.as_str().unwrap().contains('-'))
    );
    tap(36); // Open the saved workflow in a fresh tab.
    until(|| list().as_array().unwrap().len() == 5);
    let panes = list();
    assert_eq!(panes[4]["source_panes"], json!([panes[3]["id"]]));
    assert_eq!(panes[1]["source_panes"], json!(["pane-1"]));
}

#[test]
fn only_the_focused_terminal_can_replace_the_clipboard_with_osc52() {
    let home = Home::new();
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    viewer.shortcut(57, false);
    until(|| home.run(&["pane", "list"])[1]["focused"] == true);
    for (id, value) in [("pane-2", "Zm9jdXNlZA=="), ("pane-1", "YmFjaw==")] {
        let copy = format!(r"printf '\033]52;c;{value}\007%s\n' 'copy''-done'");
        home.run(&["send", "-b", id, "--submit", &copy]);
        until(|| {
            home.run(&["capture", "-b", id])["text"]
                .as_str()
                .unwrap()
                .contains("copy-done")
        });
    }
    // Ctrl+Alt+V
    for key in [37, 64, 55] {
        viewer.key(key, true);
    }
    for key in [55, 64, 37] {
        viewer.key(key, false);
    }
    until(|| {
        home.run(&["capture", "-b", "pane-2"])["text"]
            .as_str()
            .unwrap()
            .replace('\n', "")
            .ends_with("focused")
    });
}

#[test]
fn vi_mode_searches_history_and_yanks_without_typing_into_the_shell() {
    check_scrollback_copy(false);
}

#[test]
fn ctrl_alt_c_and_v_copy_and_paste_the_selection() {
    check_scrollback_copy(true);
}

fn check_scrollback_copy(use_shortcut: bool) {
    const SHIFT_L: u32 = 50;
    const ALT_L: u32 = 64;
    let home = Home::new();
    let viewer = Viewer::attach(&home.run(&["open", "work"]));
    let press = |code| {
        viewer.key(code, true);
        viewer.key(code, false);
    };
    let shortcut = |modifier, code| {
        viewer.key(37, true);
        viewer.key(modifier, true);
        press(code);
        viewer.key(modifier, false);
        viewer.key(37, false);
    };
    let capture = || {
        home.run(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    home.run(&["send", "-b", "pane-1", "--submit", "seq 501 650"]);
    until(|| capture().contains("650\n"));
    shortcut(SHIFT_L, 65); // Ctrl+Shift+Space
    for code in [42, 61, 14, 19, 11, 36, 55, 46, 46] {
        // g /502 Enter v l l
        press(code);
    }
    if use_shortcut {
        shortcut(ALT_L, 54); // Ctrl+Alt+C
    } else {
        press(29); // y
    }
    until(|| capture().contains("502\n"));
    shortcut(SHIFT_L, 65);
    shortcut(ALT_L, 55); // Ctrl+Alt+V
    until(|| capture().trim_end().ends_with("502"));
    let live = capture();
    assert!(live.contains("650\n"));
    assert!(!live.contains("vll"));
}

#[test]
fn dragging_the_snapshot_title_translates_only_the_copy_and_keeps_its_tab() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let peer = Viewer::connect(&home.run(&["open", "work"]));
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
    let (_, file) = peer.receive();
    let file = file.unwrap();
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["mode", "space", "--fit"]);
    home.run(&["snapshot", "save", "check"]);
    home.run(&["snapshot", "restore", "check"]);
    let state = || home.run(&["workspace", "snapshot"]);
    let before = state();
    // Hit the actual gold title in the viewer, independent of the chosen font.
    let mut pixels = vec![0; 800 * 480 * 4];
    let mut point = None;
    for _ in 0..5 {
        peer.send(json!("Ready"));
        peer.receive();
        file.read_exact_at(&mut pixels, 0).unwrap();
        point = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .take(800 * 180)
            .enumerate()
            .filter(|(_, p)| p[0] > 220 && p[1] > 155 && p[2] < 105)
            .max_by_key(|(i, _)| i % 800)
            .map(|(i, _)| ((i % 800) as f64, (i / 800) as f64));
        if point.is_some() {
            break;
        }
    }
    let (x, y) = point.expect("missing snapshot title");
    let motion =
        |x: f64, y: f64| peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x/800.,y/480.]}}}));
    let button = |pressed: bool| {
        peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}))
    };
    motion(x, y);
    button(true);
    motion(x + 45., y + 40.);
    button(false);
    until(|| state()["panes"][2]["space"]["x"] != before["panes"][2]["space"]["x"]);
    let after = state();
    assert_eq!(before["tabs"], after["tabs"]);
    for i in [0, 1] {
        assert_eq!(before["panes"][i]["space"], after["panes"][i]["space"]);
    }
    for axis in ["x", "y"] {
        let shift = |i: usize| {
            after["panes"][i]["space"][axis].as_f64().unwrap()
                - before["panes"][i]["space"][axis].as_f64().unwrap()
        };
        assert!(shift(2) > 0.);
        assert_eq!(shift(2), shift(3));
    }
}

#[test]
fn ctrl_click_opens_a_diagnostic_in_explorer_in_both_views() {
    for mode in ["multiplexer", "space"] {
        let home = Home::new();
        home.config("compositor.animations.enabled = false");
        let project = home.0.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.join("main.rs");
        std::fs::write(&path, format!("{}needle\n", "before\n".repeat(41))).unwrap();
        let viewer = Viewer::attach(&home.run(&["open", "work"]));
        home.run(&["mode", mode]);
        home.run(&["send","-b","pane-1","--submit",r#"cd project; set -- $(stty size); i=0; while [ "$i" -lt "$1" ]; do printf '%*s\n' "$((($2+12)/2))" 'main.rs:42:3'; i=$((i+1)); done; echo DONE"#]);
        until(|| {
            home.run(&["capture", "-b", "pane-1"])["text"]
                .as_str()
                .unwrap()
                .contains("\nDONE")
        });
        let motion = |x: f64| viewer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,0.5]}}}));
        let click = |pressed: bool| {
            viewer.send(
                json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}),
            )
        };
        motion(0.5);
        viewer.key(37, true);
        click(true);
        motion(0.65);
        motion(0.5);
        click(false);
        assert_eq!(home.run(&["pane", "list"]).as_array().unwrap().len(), 1);
        click(true);
        click(false);
        viewer.key(37, false);
        until(|| home.run(&["pane", "list"])[1]["component_ready"] == true);
        let view = home.run(&["component", "inspect", "pane-2"]);
        assert_eq!(view["component"], "explorer");
        assert_eq!(view["source_pane"], "pane-1");
        let text = view["text"].as_str().unwrap();
        assert!(
            text.contains("main.rs:42:3") && text.contains("›needle"),
            "{mode} {text}"
        );
        home.run(&["send", "-b", "pane-2", "--key", "Esc"]);
        until(|| {
            home.run(&["component", "inspect", "pane-2"])["text"]
                .as_str()
                .unwrap()
                .contains("main.rs")
        });
    }
}

#[test]
fn attention_crosses_tabs_by_priority_and_returns_in_both_views() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    let focused = |id: &str| home.run(&["pane", "inspect", id])["focused"] == true;
    for n in 2..=5 {
        peer.shortcut(28, false); // T creates a tab with a terminal.
        until(|| focused(&format!("pane-{n}")));
    }
    for mode in ["multiplexer", "space"] {
        home.run(&["mode", mode]);
        for (pane, state) in [
            ("pane-1", "done"),
            ("pane-2", "error"),
            ("pane-3", "blocked"),
        ] {
            home.run(&["status", "--pane", pane, state, mode]);
        }
        let mut child = home
            .command(&["ask", "--pane", "pane-4", "Continue?"])
            .spawn()
            .unwrap();
        let pending = || home.run(&["pane", "inspect", "pane-4"])["approval"].is_object();
        until(pending);
        assert!(focused("pane-5"));
        for id in ["pane-4", "pane-3", "pane-2", "pane-1", "pane-4"] {
            peer.shortcut(38, false);
            until(|| focused(id));
            if mode == "space" {
                assert_eq!(
                    home.run(&["pane", "inspect", id])["space"]["selected"],
                    true
                );
            }
        }
        peer.shortcut(38, true);
        until(|| focused("pane-5"));
        assert!(pending());
        child.kill().unwrap();
        child.wait().unwrap();
        until(|| !pending());
        home.run(&["status", "--pane", "pane-3", "clear"]);
        peer.shortcut(38, false);
        // A mode change provides a barrier for the no-op shortcut.
        peer.shortcut(65, false);
        until(|| home.run(&["workspace", "snapshot"])["mode"] != mode);
        assert!(focused("pane-5"));
    }
}

#[test]
fn attention_returns_to_the_visible_graphical_window() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            let peer = Viewer::attach(&info);
            let app = || home.run(&["workspace", "snapshot"])["apps"][0].clone();
            peer.shortcut(28, false); // T
            until(|| home.run(&["pane", "list"]).as_array().unwrap().len() == 2);
            peer.shortcut(10, false);
            until(|| app()["focused"] == true);
            peer.shortcut(36, true); // Shift+Enter reveals the shell.
            until(|| app()["hidden_by_terminal"] == true);
            peer.shortcut(36, true);
            until(|| app()["focused"] == true);
            home.run(&["status", "--pane", "pane-2", "blocked", "Needs input"]);
            for mode in ["multiplexer", "space"] {
                home.run(&["mode", mode]);
                peer.shortcut(38, false);
                until(|| home.run(&["pane", "inspect", "pane-2"])["focused"] == true);
                peer.shortcut(38, true);
                until(|| app()["focused"] == true);
                assert_eq!(app()["hidden_by_terminal"], false);
            }
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn numbered_tabs_wait_for_a_terminal_in_both_views() {
    use std::os::unix::fs::FileExt;
    for mode in ["multiplexer", "space"] {
        let home = Home::new();
        home.config("compositor.animations.enabled = false\nbar.command = []");
        let peer = Viewer::connect(&home.run(&["open", "work"]));
        assert_eq!(peer.receive().0, json!({"Hello":1}));
        peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
        let (_, file) = peer.receive();
        let file = file.unwrap();
        home.run(&["mode", mode]);
        let state = || home.run(&["workspace", "snapshot"]);
        peer.shortcut(13, false); // 4
        until(|| state()["tabs"][1]["focused"] == true);
        let empty = state();
        let tab = &empty["tabs"][1];
        assert_eq!(tab["number"], "4");
        assert_eq!(tab["panes"], json!([]));
        assert_eq!(empty["panes"].as_array().unwrap().len(), 1);
        assert_eq!(empty["panes"][0]["focused"], false);
        assert_eq!(empty["mode"], mode);
        peer.send(json!("Ready"));
        assert!(peer.receive().0["Frame"].is_object());
        let mut pixels = vec![0; 800 * 480 * 4];
        file.read_exact_at(&mut pixels, 0).unwrap();
        let sky = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3] == [17, 24, 39])
            .count();
        assert!((350_000..384_000).contains(&sky), "{mode} {sky}");
        peer.shortcut(53, false); // X closes an empty tab.
        until(|| state()["tabs"].as_array().unwrap().len() == 1);
        assert_eq!(state()["panes"][0]["focused"], true);
        peer.shortcut(13, false);
        until(|| state()["tabs"][1]["focused"] == true);
        let tab = &state()["tabs"][1];
        peer.shortcut(36, false); // Enter starts the first terminal.
        until(|| state()["panes"][1]["focused"] == true);
        assert_eq!(state()["panes"][1]["tab"], tab["id"]);
        peer.shortcut(36, false); // A second Enter splits it.
        until(|| state()["panes"][2]["focused"] == true);
        peer.shortcut(57, false); // N still splits.
        until(|| state()["panes"][3]["focused"] == true);
        peer.shortcut(10, false); // 1
        until(|| state()["panes"][0]["focused"] == true);
        peer.shortcut(13, false);
        until(|| state()["panes"][3]["focused"] == true);
        assert_eq!(state()["panes"].as_array().unwrap().len(), 4);
    }
}

#[test]
fn leaving_an_unused_numbered_tab_discards_it_in_both_views() {
    for mode in ["multiplexer", "space"] {
        let home = Home::new();
        home.config("compositor.animations.enabled = false");
        let peer = Viewer::attach(&home.run(&["open", "work"]));
        home.run(&["mode", mode]);
        let state = || home.run(&["workspace", "snapshot"]);
        let first = state()["tabs"][0]["id"].clone();

        peer.shortcut(11, false); // 2
        until(|| state()["tabs"][1]["panes"] == json!([]));
        peer.shortcut(10, false); // 1
        until(|| state()["tabs"][0]["focused"] == true);
        assert_eq!(state()["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(state()["tabs"][0]["id"], first);

        peer.shortcut(13, false); // 4
        until(|| state()["tabs"][1]["number"] == "4");
        peer.shortcut(11, false); // 2 replaces the unused 4
        until(|| state()["tabs"][1]["number"] == "2");
        assert_eq!(state()["tabs"].as_array().unwrap().len(), 2);
        peer.shortcut(36, false); // Enter keeps 2 alive
        until(|| state()["panes"][1]["focused"] == true);
        let second = state()["tabs"][1]["id"].clone();
        peer.shortcut(12, false); // 3
        until(|| state()["tabs"][2]["panes"] == json!([]));
        peer.shortcut(35, false); // ] wraps to the first tab
        until(|| state()["tabs"][0]["focused"] == true);
        let workspace = state();
        assert_eq!(workspace["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(workspace["tabs"][1]["id"], second);
    }
}

#[test]
fn move_to_empty_tab_and_pin_without_spawning() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let peer = Viewer::attach(&home.run(&["open", "work"]));
    let state = || home.run(&["workspace", "snapshot"]);
    peer.shortcut(12, false);
    until(|| state()["tabs"][1]["panes"] == json!([]));
    peer.shortcut(10, false);
    peer.shortcut(57, false);
    until(|| state()["panes"][1]["focused"] == true);
    peer.move_to_tab(3);
    until(|| state()["tabs"][1]["focused"] == true);
    assert_eq!(state()["tabs"][1]["panes"].as_array().unwrap().len(), 1);
    peer.shortcut(33, false); // P
    until(|| state()["panes"][1]["pinned_all"] == true);
    peer.shortcut(14, false); // 5
    until(|| state()["tabs"][2]["focused"] == true);
    assert_eq!(state()["panes"][1]["focused"], true);
    assert_eq!(state()["panes"].as_array().unwrap().len(), 2);
}

#[test]
fn hidden_windows_resume_frame_callbacks_when_revealed() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let peer = Viewer::connect(&info);
    peer.receive();
    peer.send(json!({"Resize":{"width":1280,"height":720,"scale":1.0}}));
    peer.receive();
    client::exercise_frames(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        |frames| {
            peer.shortcut(11, false); // Super+2
            until(|| home.run(&["app", "list"])[0]["focused"] == false);
            assert_eq!(frames(true), 2);
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(frames(false), 2);
            home.run(&["screenshot", "app-1"]);
            until(|| frames(false) == 3);
            assert_eq!(frames(true), 3);
            peer.shortcut(10, false);
            until(|| frames(false) == 4);
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn dragging_capture_to_a_terminal_pastes_the_png_path() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    home.config(
        "compositor.animations.enabled = false\nnotifications.enabled = false\nfont.size = 18.0",
    );
    let peer = Viewer::connect(&home.run(&["open", "work", "--size", "1280x720"]));
    assert_eq!(peer.receive().0, json!({"Hello":1}));
    peer.send(json!({"Resize":{"width":1280,"height":720,"scale":1.0}}));
    let file = peer.receive().1.unwrap();
    home.run(&["component", "run", "window-capture", "--pane", "pane-1"]);
    home.run(&["run", "--tab", "1", "--", "cat"]);
    home.run(&["mode", "space", "--fit"]);
    until(|| home.run(&["component", "ports", "pane-2"])["state"]["screenshot"].is_string());

    peer.send(json!("Ready"));
    while !peer.receive().0["Frame"].is_object() {}
    let mut pixels = vec![0; 1280 * 720 * 4];
    file.read_exact_at(&mut pixels, 0).unwrap();
    // Find the lower edge of the top-right pane using its actual rendered bounds.
    let (x, y) = pixels.as_chunks::<4>().0.as_chunks::<1280>().0[..360]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(y, row)| {
            let mut start = 640;
            for (end, pixel) in row.iter().enumerate().skip(640) {
                if pixel[0] < 35 {
                    if end - start > 240 {
                        return Some(((start + end) / 2, y));
                    }
                    start = end + 1;
                }
            }
            None
        })
        .expect("Capture bottom border");
    let motion = |y: usize| {
        peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x as f64/1280.,y as f64/720.]}}}))
    };
    let button = |pressed: bool| {
        peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}))
    };
    motion(y + 10);
    button(true);
    motion(540);
    button(false);
    let screenshot = home.run(&["component", "ports", "pane-2"])["state"]["screenshot"].clone();
    until(|| {
        home.run(&["capture", "-b", "pane-3"])["text"]
            .as_str()
            .unwrap_or_default()
            .replace('\n', "")
            == screenshot.as_str().unwrap()
    });
}

#[test]
fn capture_pastes_the_png_once_into_the_connected_app() {
    let home = Home::new();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let mut viewer = None;
    let mut expected = Vec::new();
    let mut pastes = client::exercise_paste(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        |roundtrip| {
            let peer = viewer.insert(Viewer::attach(&info));
            let capture = home.run(&["component", "run", "window-capture", "--pane", "pane-1"]);
            let id = capture["id"].as_str().unwrap();
            let image = || home.run(&["component", "ports", id])["state"]["screenshot"].clone();
            until(|| image().is_string());
            expected = std::fs::read(image().as_str().unwrap()).unwrap();
            home.run(&["pane", "focus", id]);
            home.run(&["component", "connect", id, "pane-1"]);
            until(|| roundtrip() == 1);
            roundtrip();
            peer.key(37, true);
            peer.key(55, true);
            peer.key(55, false);
            peer.key(37, false);
            peer.shortcut(25, false);
        },
    );
    assert_eq!(pastes.len(), 1);
    let mut received = Vec::new();
    pastes[0]
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    pastes[0].read_to_end(&mut received).unwrap();
    assert!(received == expected);
}

#[test]
fn imported_terminal_tracks_the_viewer_size_and_yields_to_a_local_display() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    let pid = home.run(&["-s", "work", "pane", "list"])[0]["pid"]
        .as_u64()
        .unwrap();
    // Read the kernel PTY dimensions seen by an application, not just the layout.
    let tty = File::open(format!("/proc/{pid}/fd/0")).unwrap();
    let size = || {
        let win = rustix::termios::tcgetwinsize(&tty).unwrap();
        (win.ws_col, win.ws_row)
    };
    let desk = home.run(&["open", "desk"]);
    let viewer = Viewer::attach(&desk);
    home.run(&["-s", "desk", "workspace", "import", "local:work"]);
    let expected = || {
        let pane = home.run(&["-s", "desk", "pane", "inspect", "pane-2"]);
        let cells = |field: &str| pane["geometry"][field].as_u64().unwrap() as u16 - 2;
        (cells("width"), cells("height"))
    };
    let small = expected();
    until(|| size() == small);
    viewer.send(json!({"Resize":{"width":1280,"height":720,"scale":1.0}}));
    viewer.send(json!("Ready"));
    until(|| expected() != small);
    let large = expected();
    until(|| size() == large);

    let local = Viewer::attach(&work);
    until(|| size() == small);
    drop(local);
    until(|| size() == large);
}

#[test]
fn remotes_browses_expands_and_focuses_a_live_import() {
    let home = Home::new();
    let info = home.run(&["open", "desk"]);
    let viewer = Viewer::attach(&info);
    home.run(&["session", "create", "work"]);
    home.run(&[
        "-s", "work", "run", "--tab", "1", "--label", "logs", "--", "sh",
    ]);
    let desk = |args: &[&str]| home.run(&[&["-s", "desk"][..], args].concat());
    desk(&["workspace", "import", "local:work", "--pane", "pane-1"]);
    let picker = desk(&["component", "run", "remotes"]);
    let id = picker["id"].as_str().unwrap();
    let text = || {
        desk(&["component", "inspect", id])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let press = |code| {
        viewer.key(code, true);
        viewer.key(code, false);
    };
    assert!(
        text().contains("This machine") && text().contains("work"),
        "{}",
        text()
    );
    press(26); // e edits the whole machine, even from a session row.
    until(|| text().contains("Edit remote"));
    for code in [46, 38, 56, 114] {
        // lab, right
        press(code);
    }
    until(|| text().contains("lab") && text().contains("● [●]"));
    press(36);
    until(|| {
        desk(&["pane", "inspect", "pane-2"])["title"]
            .as_str()
            .unwrap()
            .starts_with("lab:work · ")
    });
    assert_eq!(desk(&["workspace", "imports"])[0]["target"], "local:work");
    press(36); // Enter
    until(|| text().contains("Tab 1"));
    let tree = text();
    assert!(
        tree.contains("lab") && tree.contains("work") && tree.contains("└─"),
        "{tree}"
    );
    press(36);
    until(|| text().contains("Focus pane"));
    press(36);
    until(|| desk(&["pane", "inspect"])["id"] == "pane-2");
    desk(&["pane", "focus", id]);
    press(44); // j
    until(|| text().contains("Import pane"));
    press(36);
    until(|| text().contains("✓ logs"));
    let imports = || desk(&["workspace", "imports"]);
    assert_eq!(imports()[0]["panes"].as_object().unwrap().len(), 2);
    let local = imports()[0]["panes"]["pane-2"].as_str().unwrap().to_owned();
    assert_eq!(
        desk(&["pane", "inspect", &local])["title"],
        "lab:work · logs"
    );
    desk(&["pane", "focus", id]);
    press(9); // Escape
    until(|| text().contains("i Import"));
    press(31); // i
    until(|| imports()[0]["tabs"].as_array().unwrap().len() == 1);
    let tabs = desk(&["tab", "list"]);
    assert_eq!(tabs.as_array().unwrap().len(), 2);
    assert_eq!(tabs[1]["panes"].as_array().unwrap().len(), 2);
    // An open branch follows changes on the owner without another browse action.
    desk(&["pane", "focus", id]);
    viewer.send(json!({"Resize":{"width":1800,"height":1200,"scale":1.0}}));
    home.run(&[
        "-s",
        "work",
        "run",
        "--tab",
        "2",
        "--label",
        "new-build",
        "--",
        "sh",
    ]);
    until(|| text().contains("new-build"));
    press(44);
    press(44);
    until(|| text().contains("Import pane"));
    assert_eq!(
        desk(&["workspace", "imports"])[0]["panes"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    // Another viewer gets the saved profile without starting Remotes.
    home.run(&["session", "create", "second"]);
    home.run(&[
        "-s",
        "second",
        "workspace",
        "import",
        "local:work",
        "--pane",
        "pane-2",
    ]);
    let second = || home.run(&["-s", "second", "pane", "inspect", "pane-2"])["title"].clone();
    assert_eq!(second(), "lab:work · logs");
    desk(&["pane", "focus", id]);
    press(26);
    press(119); // Delete resets the profile
    press(36);
    until(|| second() == "local:work · logs");
}

#[test]
fn remotes_imports_sibling_sessions_independently_on_this_machine() {
    let home = Home::new();
    let info = home.run(&["open", "desk"]);
    let viewer = Viewer::attach(&info);
    for name in ["build", "logs"] {
        home.run(&["session", "create", name]);
    }
    assert_eq!(
        home.run(&["remotes", "local"]),
        json!(["build", "desk", "logs"])
    );
    let desk = |args: &[&str]| home.run(&[&["-s", "desk"][..], args].concat());
    let picker = desk(&["component", "run", "remotes"]);
    let id = picker["id"].as_str().unwrap();
    let text = || {
        desk(&["component", "inspect", id])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let press = |code| {
        viewer.key(code, true);
        viewer.key(code, false);
    };
    until(|| text().contains("This machine"));
    press(36); // Enter
    until(|| text().contains("build") && text().contains("logs"));
    assert!(!text().contains("desk"));
    let imports = || desk(&["workspace", "imports"]);
    press(31); // i
    until(|| imports().as_array().unwrap().len() == 1);
    desk(&["pane", "focus", id]);
    until(|| text().contains("Imported"));
    press(44); // j
    press(31);
    until(|| imports().as_array().unwrap().len() == 2);
    let links = imports();
    let pane = |target: &str| {
        let link = links
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["target"] == target)
            .unwrap();
        assert_eq!(link["transport"], "local");
        link["panes"]["pane-1"].as_str().unwrap()
    };
    let build = pane("local:build");
    let logs = pane("local:logs");
    assert_ne!(build, logs);
    for (name, local) in [("build", build), ("logs", logs)] {
        let title = desk(&["pane", "inspect", local])["title"].clone();
        assert!(
            title
                .as_str()
                .unwrap()
                .starts_with(&format!("local:{name} · ")),
            "{title}"
        );
    }
    desk(&["workspace", "disconnect", "local:build"]);
    assert_eq!(imports()[0]["panes"]["pane-1"], logs);
    home.run(&[
        "-s",
        "logs",
        "status",
        "--pane",
        "pane-1",
        "working",
        "Reading logs",
    ]);
    until(|| desk(&["pane", "inspect", logs])["statuses"][0]["message"] == "Reading logs");
    assert_eq!(
        home.run(&["-s", "build", "pane", "inspect"])["id"],
        "pane-1"
    );
}

#[test]
fn app_fullscreen_requests_and_shortcuts_restore_the_split_in_both_views() {
    for mode in ["multiplexer", "space"] {
        let home = Home::new();
        home.config("compositor.animations.enabled = false\nbar.command = []");
        let info = home.run(&["open", "work", "--size", "800x480"]);
        let peer = Viewer::attach(&info);
        peer.shortcut(57, false); // N
        until(|| home.run(&["pane", "list"]).as_array().unwrap().len() == 2);
        if mode == "space" {
            home.run(&["mode", "space"]);
        }
        client::exercise_fullscreen(
            UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
            || peer.shortcut(52, false),
            || {
                peer.send(json!({"Resize":{"width":1024,"height":600,"scale":1.0}}));
                // The host applies the resize once the viewer releases its first frame.
                peer.send(json!("Ready"));
            },
        );
        until(|| home.run(&["pane", "inspect", "pane-2"])["focused"] == true);
        peer.shortcut(57, false);
        until(|| home.run(&["pane", "list"]).as_array().unwrap().len() == 3);
    }
}

#[test]
fn fullscreen_component_restores_its_size_and_position() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let info = home.run(&["open", "work", "--size", "800x480"]);
    let peer = Viewer::attach(&info);
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    let size = || {
        let v = home.run(&["component", "inspect", "pane-2"]);
        (v["cols"].as_u64().unwrap(), v["rows"].as_u64().unwrap())
    };
    for mode in ["multiplexer", "space"] {
        if mode == "space" {
            home.run(&["mode", "space"]);
        }
        let original = size();
        let geometry = || {
            home.run(&["pane", "inspect", "pane-2"])
                [if mode == "space" { "space" } else { "geometry" }]
            .clone()
        };
        let before = geometry();
        peer.shortcut(52, false); // Super+Z
        until(|| size().0 > original.0);
        peer.shortcut(52, false);
        until(|| size() == original);
        assert_eq!(geometry(), before);
    }
}

#[test]
fn fullscreen_terminal_refits_the_pty_and_restores_it_on_focus_change() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let info = home.run(&["open", "work", "--size", "800x480"]);
    let peer = Viewer::attach(&info);
    peer.shortcut(57, false);
    until(|| home.run(&["pane", "list"]).as_array().unwrap().len() == 2);
    let path = home.0.path().join("dimensions");
    let size = || {
        home.run(&[
            "send",
            "-b",
            "pane-2",
            "--submit",
            &format!("stty size > {}", path.display()),
        ]);
        until(|| std::fs::read_to_string(&path).is_ok_and(|s| s.contains('\n')));
        let dims = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut it = dims.split_whitespace().map(|s| s.parse::<u16>().unwrap());
        (it.next().unwrap(), it.next().unwrap())
    };
    let original = size();
    peer.shortcut(52, false);
    until(|| size().1 > original.1);
    assert!(size().0 > original.0, "title row still reserved");
    peer.shortcut(43, false); // Super+H
    until(|| home.run(&["pane", "inspect", "pane-1"])["focused"] == true);
    assert_eq!(size(), original);
}

#[test]
fn space_super_right_drag_resizes_windows() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise_with_buffer(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        (800, 480),
        |_| {
            let peer = Viewer::attach(&info);
            home.run(&["mode", "space"]);
            let space_size = |id: &str| {
                let s = home.run(&["pane", "inspect", id])["space"].clone();
                (s["width"].as_u64().unwrap(), s["height"].as_u64().unwrap())
            };
            let motion = |x: f64, y: f64| {
                peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,y]}}}));
            };
            let right = |pressed: bool| {
                peer.send(
                    json!({"Pointer":{"Button":{"time":2,"data":{"code":273,"pressed":pressed}}}}),
                );
            };
            let initial = space_size("pane-1");
            // Right-dragging without Super must not resize the window.
            motion(0.5, 0.5);
            right(true);
            motion(0.65, 0.65);
            right(false);
            assert_eq!(space_size("pane-1"), initial);

            // Holding Super and right-dragging from the middle shrinks then grows the app.
            peer.key(SUPER_L, true);
            motion(0.5, 0.5);
            right(true);
            motion(0.35, 0.35);
            right(false);
            peer.key(SUPER_L, false);
            until(|| {
                let (w, h) = space_size("pane-1");
                w < initial.0 && h < initial.1
            });
            let shrunk = space_size("pane-1");

            peer.key(SUPER_L, true);
            motion(0.5, 0.5);
            right(true);
            motion(0.65, 0.65);
            right(false);
            peer.key(SUPER_L, false);
            until(|| {
                let (w, h) = space_size("pane-1");
                w > shrunk.0 && h > shrunk.1
            });
            home.run(&["close", "pane-1"]);
        },
    );

    // Terminal panes (without a Wayland app) resize the same way.
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let info = home.run(&["open", "term", "--size", "800x480"]);
    let peer = Viewer::attach(&info);
    home.run(&["mode", "space"]);
    let space_size = || {
        let s = home.run(&["pane", "inspect", "pane-1"])["space"].clone();
        (s["width"].as_u64().unwrap(), s["height"].as_u64().unwrap())
    };
    let initial = space_size();
    peer.key(SUPER_L, true);
    peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[0.5,0.5]}}}));
    peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":273,"pressed":true}}}}));
    peer.send(json!({"Pointer":{"Motion":{"time":3,"data":[0.35,0.35]}}}));
    peer.send(json!({"Pointer":{"Button":{"time":4,"data":{"code":273,"pressed":false}}}}));
    peer.key(SUPER_L, false);
    until(|| {
        let (w, h) = space_size();
        w < initial.0 && h < initial.1
    });
}

#[test]
fn space_wire_drop_launches_components_and_mouse_selects_then_launches() {
    use std::os::unix::fs::FileExt;
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nbar.command = []");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise_with_buffer(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        (800, 480),
        |_| {
            let peer = Viewer::connect(&info);
            assert_eq!(peer.receive().0, json!({"Hello":1}));
            peer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0}}));
            let (_, file) = peer.receive();
            let file = file.unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let frame = || {
                peer.send(json!("Ready"));
                loop {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for picker frame"
                    );
                    let msg = peer.receive().0;
                    if msg["Frame"].is_object() {
                        break;
                    }
                }
                let mut bytes = vec![0; 800 * 480 * 4];
                file.read_exact_at(&mut bytes, 0).unwrap();
                bytes
            };
            home.run(&["mode", "space"]);
            let motion = |x: f64, y: f64| {
                peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[x,y]}}}));
            };
            let button = |code: u32, pressed: bool| {
                peer.send(
                    json!({"Pointer":{"Button":{"time":2,"data":{"code":code,"pressed":pressed}}}}),
                );
            };
            // Shrink pane-1 so there is ample empty space to its right for the wire drop.
            let initial_w = home.run(&["pane", "inspect", "pane-1"])["space"]["width"]
                .as_u64()
                .unwrap();
            peer.key(SUPER_L, true);
            motion(0.5, 0.5);
            button(273, true);
            motion(0.25, 0.5);
            button(273, false);
            peer.key(SUPER_L, false);
            until(|| {
                home.run(&["pane", "inspect", "pane-1"])["space"]["width"]
                    .as_u64()
                    .unwrap()
                    < initial_w
            });

            // Locate the rightmost app pixel on the center scanline to hit the right handle.
            let pixels = frame();
            let sky = &pixels[0..4];
            let right_edge = (400..800)
                .rev()
                .find(|&x| {
                    let i = (240 * 800 + x) * 4;
                    &pixels[i..i + 4] != sky
                })
                .expect("app visible in space");
            let handle_x = (right_edge as f64 + 4.0) / 800.0;
            let drop_x = (handle_x + 0.08).min(0.95);

            // Drag connection into empty space -> automatically launches Components picker.
            motion(handle_x, 0.5);
            button(272, true);
            motion(drop_x, 0.5);
            button(272, false);
            until(|| {
                home.run(&["pane", "list"])
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["component"] == "picker" && p["component_ready"] == true)
            });
            let picker_pane = home
                .run(&["pane", "list"])
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["component"] == "picker")
                .unwrap()
                .clone();
            let picker_id = picker_pane["id"].as_str().unwrap().to_owned();
            assert_eq!(picker_pane["source_panes"], json!(["pane-1"]));
            let app_space = home.run(&["pane", "inspect", "pane-1"])["space"].clone();
            assert!(
                picker_pane["space"]["x"].as_f64().unwrap()
                    >= app_space["x"].as_f64().unwrap() + app_space["width"].as_f64().unwrap()
            );

            // Click an unselected item (item 1) directly in Space mode -> selects without launching.
            let text = home.run(&["component", "inspect", &picker_id])["text"]
                .as_str()
                .unwrap()
                .to_owned();
            let second_component = text
                .lines()
                .nth(2)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .to_owned();
            // Find the bottom-most full-width SELECTED row (excluding the pane header strip).
            let selected_row = |pixels: &[u8]| {
                let mut rows: Vec<(usize, usize, usize)> = Vec::new();
                for y in 0..480 {
                    let mut x0 = usize::MAX;
                    let mut x1 = 0;
                    let mut count = 0;
                    for x in 0..800 {
                        let i = (y * 800 + x) * 4;
                        let p = &pixels[i..i + 3];
                        if p == [41, 58, 79] || p == [79, 58, 41] {
                            x0 = x0.min(x);
                            x1 = x1.max(x);
                            count += 1;
                        }
                    }
                    if count > 100 {
                        rows.push((y, x0, x1));
                    }
                }
                let &(y1, mut x0, mut x1) = rows.last()?;
                let mut y0 = y1;
                for &(y, lx0, lx1) in rows.iter().rev().skip(1) {
                    if y + 1 == y0 {
                        y0 = y;
                        x0 = x0.min(lx0);
                        x1 = x1.max(lx1);
                    } else {
                        break;
                    }
                }
                Some((x0, y0, x1, y1))
            };
            let (sx0, sy0, sx1, sy1) = loop {
                if let Some(band) = selected_row(&frame()) {
                    break band;
                }
            };
            let row_h = (sy1 - sy0 + 1).max(1);
            let click_x = ((sx0 + sx1) / 2) as f64 / 800.0;
            let click_y = (sy1 + 1 + row_h / 2) as f64 / 480.0;
            // Hold the button briefly before releasing (matching real human click timing).
            motion(click_x, click_y);
            button(272, true);
            std::thread::sleep(Duration::from_millis(30));
            button(272, false);
            // Selection moved down to item 1 without launching.
            let (_, next_y0, _, _) = loop {
                if let Some(band) = selected_row(&frame())
                    && band.1 > sy0
                {
                    break band;
                }
            };
            assert!(next_y0 > sy0);
            assert_eq!(
                home.run(&["pane", "inspect", &picker_id])["component"],
                "picker"
            );
            // Clicking the now-selected item (even while holding down briefly) launches on release.
            motion(click_x, click_y);
            button(272, true);
            std::thread::sleep(Duration::from_millis(30));
            button(272, false);
            until(|| home.run(&["pane", "inspect", &picker_id])["component"] == second_component);
            assert_eq!(
                home.run(&["pane", "inspect", &picker_id])["source_panes"],
                json!(["pane-1"])
            );

            // With a component already connected to pane-1, dragging a wire into empty space
            // must not open another Components picker.
            home.run(&["mode", "multiplexer"]);
            home.run(&["pane", "focus", "pane-1"]);
            home.run(&["mode", "space"]);
            let pixels = frame();
            let sky = &pixels[0..4];
            let left_edge = (0..400)
                .find(|&x| {
                    let i = (240 * 800 + x) * 4;
                    &pixels[i..i + 4] != sky
                })
                .expect("app visible in space");
            let left_handle = (left_edge as f64 - 4.0).max(1.0) / 800.0;
            motion(left_handle, 0.5);
            button(272, true);
            motion((left_handle - 0.08).max(0.01), 0.5);
            button(272, false);
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(home.run(&["pane", "list"]).as_array().unwrap().len(), 2);
            assert!(
                !home
                    .run(&["pane", "list"])
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["component"] == "picker")
            );
            home.run(&["close", "pane-1"]);
        },
    );
}

#[test]
fn french_dead_keys_compose_in_the_terminal_and_reset_on_blur() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let viewer = Viewer::attach(&info);
    home.config("[keyboard]\nlayout = 'fr'\n");
    home.run(&["-s", "work", "reload"]);
    let tap = |key| {
        viewer.key(key, true);
        viewer.key(key, false);
    };
    tap(34); // dead circumflex
    tap(26); // e
    viewer.key(50, true);
    tap(34); // dead diaeresis
    viewer.key(50, false);
    tap(26);
    tap(34);
    viewer.send(json!({"Focus":false}));
    viewer.send(json!({"Focus":true}));
    tap(26);
    until(|| {
        home.run(&["-s", "work", "capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .trim_end()
            .ends_with("êëe")
    });
}

#[test]
#[ignore = "requires EGL software rendering, wl-clipboard and timeout"]
fn nested_png_clipboard_is_lazy_and_tracks_selection_changes() {
    use std::process::{Command, Stdio};
    let home = Home::new();
    let outer = home.run(&["open", "outer"]);
    let inner = home.run(&["open", "inner"]);
    let outer_display = outer["wayland_display"].as_str().unwrap();
    let mut viewer = home
        .binary()
        .env("WAYLAND_DISPLAY", outer_display)
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env_remove("SSH_TTY")
        .args(["attach", "inner"])
        .spawn()
        .unwrap();
    until(|| home.run(&["-s", "outer", "app", "list"])[0]["title"] == "Ratspace");

    let copy = |mime: &str, data: &[u8]| {
        let mut source = Command::new("wl-copy")
            .env("WAYLAND_DISPLAY", outer_display)
            .args(["--foreground", "--type", mime])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        source.stdin.take().unwrap().write_all(data).unwrap();
        source
    };
    let paste = |args: &[&str]| {
        Command::new("timeout")
            .env(
                "WAYLAND_DISPLAY",
                inner["wayland_display"].as_str().unwrap(),
            )
            .args(["2", "wl-paste"])
            .args(args)
            .output()
            .unwrap()
            .stdout
    };
    // Opaque binary bytes must survive without text conversion.
    let bytes = b"\x89PNG\r\n\x1a\n\x00\xff";
    let mut image = copy("image/png", bytes);
    until(|| paste(&["-l"]) == b"image/png\n");
    assert_eq!(paste(&["--type", "image/png"]), bytes);
    let mut text = copy("text/plain", b"after");
    until(|| paste(&["-l"]).starts_with(b"text/plain"));
    assert_eq!(paste(&["-n"]), b"after");
    home.run(&["detach", "inner"]);
    until(|| viewer.try_wait().unwrap().is_some_and(|s| s.success()));
    for child in [&mut text, &mut image] {
        let _ = child.kill();
        child.wait().unwrap();
    }
}
