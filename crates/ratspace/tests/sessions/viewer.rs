//! Exercise the real session host without requiring a graphics stack in CI.
use super::{Home, client, until};
use rustix::net::{
    self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketAddrUnix,
    SocketFlags, SocketType,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{IoSliceMut, Read, Write},
    mem::MaybeUninit,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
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
fn single_viewer_backpressure_resize_and_detach() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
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
fn popups_stay_in_the_app_and_dialog_panes_restore_keyboard_focus() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let _peer = Viewer::attach(&info);
    for mode in ["multiplexer", "space"] {
        home.run(&["mode", mode]);
        client::exercise_children(
            UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
            || {
                let snapshot = home.run(&["workspace", "snapshot"]);
                assert_eq!(snapshot["panes"].as_array().unwrap().len(), 1);
                assert_eq!(snapshot["apps"].as_array().unwrap().len(), 1);
            },
            || {
                let snapshot = home.run(&["workspace", "snapshot"]);
                let panes = snapshot["panes"].as_array().unwrap();
                assert_eq!(panes.len(), 2);
                assert_eq!(panes[1]["dialog"], true);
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
            let peer = Viewer::attach(&info);
            drop(peer);
            until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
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
        "activity",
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
        "activity"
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
