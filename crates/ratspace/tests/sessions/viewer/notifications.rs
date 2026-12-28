//! Exercise local events and the real bus protocol in isolated sessions.
use super::{Home, Viewer, client, until};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    time::Duration,
};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder},
    zvariant::Value as Variant,
};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bus(home: &Home) -> Option<(Bus, Connection)> {
    let mut child = match Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .env("XDG_DATA_HOME", home.0.path())
        .env("XDG_DATA_DIRS", home.0.path())
        .arg(format!(
            "--address=unix:path={}/bus",
            home.0.path().display()
        ))
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(c) => Bus(c),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => panic!("{e}"),
    };
    let mut address = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let conn = Builder::address(address.trim()).unwrap().build().unwrap();
    Some((child, conn))
}

fn attach_tty(info: &Value) -> Viewer {
    let viewer = Viewer::connect(info);
    assert_eq!(viewer.receive().0, json!({"Hello":1}));
    viewer.send(json!({"Resize":{"width":1280,"height":720,"scale":1.0,"tty":true}}));
    assert!(viewer.receive().0["Frame"].is_object());
    viewer
}

fn notify(proxy: &Proxy<'_>, replaces: u32, body: &str, timeout: i32) -> u32 {
    let hints = HashMap::from([("urgency", Variant::U8(2))]);
    proxy
        .call(
            "Notify",
            &(
                "Discord",
                replaces,
                "",
                "New message",
                body,
                ["default", "Open", "reply", "Reply"].as_slice(),
                hints,
                timeout,
            ),
        )
        .unwrap()
}

fn list(info: &Value) -> Value {
    let socket = UnixStream::connect(info["socket"].as_str().unwrap()).unwrap();
    ratspace_component::workspace::request(socket, "notification.list", &json!({}))
        .unwrap()
        .0
}

#[test]
fn pinning_tracks_the_pane_and_only_reports_changes() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    peer.shortcut(33, false); // Super+P
    until(|| list(&info)[0]["summary"] == "Pinned to all tabs");
    home.run(&["pin", "pane-1", "--all"]);
    let inbox = list(&info);
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["app"], "Ratspace");
    assert_eq!(inbox[0]["pane"], "pane-1");
    home.run(&["pin", "pane-1", "--tabs", "3,1"]);
    assert_eq!(list(&info)[0]["summary"], "Pinned to tabs 1, 3");
    peer.shortcut(33, false);
    until(|| list(&info)[0]["summary"] == "Unpinned");
    assert_eq!(list(&info).as_array().unwrap().len(), 3);
}

#[test]
fn a_history_kept_only_in_memory_is_reported_once_a_viewer_attaches() {
    let home = Home::new();
    let directory = home.0.path().join("ratspace");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("clipboard.db"), "not a database".repeat(100)).unwrap();
    let info = home.run(&["open", "work"]);
    assert_eq!(list(&info), json!([]));

    let viewer = Viewer::attach(&info);
    let notices = list(&info);
    assert_eq!(
        notices[0]["summary"],
        "Clipboard history is kept only in memory"
    );
    assert_eq!(notices[0]["kind"], "warning");
    drop(viewer);
    until(|| home.run(&["session", "inspect", "work"])["attached"] == false);
    let _next = Viewer::attach(&info);
    assert_eq!(list(&info).as_array().unwrap().len(), 1);
}

#[test]
fn a_copy_that_cannot_be_saved_is_reported() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let path = home.0.path().join("ratspace/clipboard.db");
    let database = rusqlite::Connection::open(path).unwrap();
    database
        .execute_batch(
            "INSERT INTO entries (text, lines, position) VALUES ('one', 1, 1);
            BEGIN IMMEDIATE",
        )
        .unwrap();
    let socket = UnixStream::connect(info["socket"].as_str().unwrap()).unwrap();
    let id = json!({"id": "clip-1"});
    ratspace_component::workspace::request(socket, "clipboard.select", &id).unwrap();
    until(|| list(&info)[0]["summary"] == "Copy not saved to clipboard history");
    assert_eq!(list(&info)[0]["kind"], "warning");
}

#[test]
fn snapshot_notifications_follow_successful_operations_only() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    home.run(&["mode", "space"]);
    home.run(&["snapshot", "save", "review"]);
    home.fails(&["snapshot", "save", "review"]);
    let saved = list(&info);
    assert_eq!(saved.as_array().unwrap().len(), 1);
    assert_eq!(saved[0]["summary"], "Snapshot created");
    assert_eq!(saved[0]["body"], "review");
    assert_eq!(saved[0]["kind"], "success");
    home.run(&["snapshot", "duplicate", "review", "copy"]);
    home.run(&["snapshot", "restore", "copy"]);
    home.run(&["snapshot", "delete", "copy"]);
    let notices = list(&info);
    assert_eq!(notices[0]["summary"], "Snapshot deleted");
    assert_eq!(notices[1]["summary"], "Snapshot restored");
    assert_eq!(notices[2]["summary"], "Snapshot duplicated");

    home.run(&["session", "stop", "work"]);
    home.run(&["snapshot", "duplicate", "review", "offline"]);
    home.run(&["snapshot", "delete", "review"]);
    assert_eq!(home.run(&["snapshot", "list"]), json!(["offline"]));
}

#[test]
fn connection_notifications_skip_unchanged_links() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["component", "disconnect", "pane-1", "pane-2"]);
    for _ in 0..2 {
        home.run(&["component", "connect", "pane-1", "pane-2"]);
    }
    let notices = list(&info);
    assert_eq!(notices.as_array().unwrap().len(), 2);
    assert_eq!(notices[0]["summary"], "Connected");
    assert_eq!(notices[0]["pane"], "pane-2");
    assert_eq!(notices[1]["summary"], "Disconnected");
}

#[test]
fn desktop_notifications_survive_closed_component_and_deliver_actions() {
    let home = Home::new();
    let Some((_bus, conn)) = bus(&home) else {
        return;
    };
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let viewer = attach_tty(&info);
    let proxy = Proxy::new(&conn, NAME, PATH, NAME).unwrap();
    until(|| {
        proxy
            .call::<_, _, Vec<String>>("GetCapabilities", &())
            .is_ok_and(|v| v.contains(&"actions".to_owned()))
    });
    let (sender, receiver) = std::sync::mpsc::channel();
    let signals = proxy.receive_all_signals().unwrap();
    std::thread::spawn(move || {
        for event in signals {
            if sender.send(event).is_err() {
                break;
            }
        }
    });
    let signal = || receiver.recv_timeout(Duration::from_secs(3)).unwrap();
    let id = notify(&proxy, 0, "First", -1);
    assert_eq!(id, notify(&proxy, id, "Updated", -1));
    let inbox = list(&info);
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["urgent"], true);
    assert_eq!(inbox[0]["kind"], "alert");
    let pane = home.run(&["component", "run", "notifications"]);
    let component = pane["id"].as_str().unwrap();
    let text = || {
        home.run(&["component", "inspect", component])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let key = |key| home.run(&["send", "-b", component, "--key", key]);
    until(|| text().contains("Updated"));
    key("Enter");
    until(|| text().contains("Open"));
    key("Right");
    until(|| text().contains("Reply"));
    key("Enter");
    assert_eq!(
        signal().body().deserialize::<(u32, String)>().unwrap(),
        (id, "reply".into())
    );
    assert_eq!(
        signal().body().deserialize::<(u32, u32)>().unwrap(),
        (id, 2)
    );
    assert_eq!(list(&info), json!([]));
    let old = notify(&proxy, 0, "Expired", 80);
    assert_eq!(
        signal().body().deserialize::<(u32, u32)>().unwrap(),
        (old, 1)
    );
    assert_eq!(list(&info)[0]["expired"], true);
    assert_eq!(list(&info)[0]["actions"], json!([]));
    let next = notify(&proxy, 0, "Withdraw", 0);
    proxy.call::<_, _, ()>("CloseNotification", &next).unwrap();
    assert_eq!(
        signal().body().deserialize::<(u32, u32)>().unwrap(),
        (next, 3)
    );

    // The test process is both the Wayland client and the D-Bus sender.
    client::exercise(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            notify(&proxy, 0, "From window", -1);
            let item = &list(&info)[0];
            let app = &home.run(&["app", "list"])[0];
            assert_eq!(item["window"], app["id"]);
            assert_eq!(item["pane"], app["pane"]);
            home.run(&["pin", app["id"].as_str().unwrap(), "--all"]);
            let pin = &list(&info)[0];
            assert_eq!(pin["app"], "Ratspace");
            assert_eq!(pin["window"], app["id"]);
            assert_eq!(pin["pane"], app["pane"]);
            home.run(&["close", app["pane"].as_str().unwrap()]);
        },
    );
    viewer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0,"tty":true}}));
    viewer.send(json!("Ready"));
    assert!(viewer.receive().0["Frame"].is_object());
    viewer.send(json!("Ready"));
    let banner = notify(&proxy, 0, "Overlay", -1);
    viewer.send(json!({"Pointer":{"Motion":{"time":1,"data":[0.44,0.16]}}}));
    for pressed in [true, false] {
        viewer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":273,"pressed":pressed}}}}));
    }
    assert_eq!(
        signal().body().deserialize::<(u32, u32)>().unwrap(),
        (banner, 2)
    );

    // A settings change moves both the visuals and click targets. Right-click
    // the older message within a grouped banner in the bottom-left corner.
    let socket = UnixStream::connect(info["socket"].as_str().unwrap()).unwrap();
    ratspace_component::workspace::request(socket, "notification.configure", &json!({
        "position":"bottom-left", "timeout":5, "font_size":22, "margin":12, "max_visible":2, "width":24, "enabled":true
    })).unwrap();
    let older = notify(&proxy, 0, "Lower in the stack", -1);
    let newest = notify(&proxy, 0, "Newest", -1);
    viewer.send(json!({"Pointer":{"Motion":{"time":3,"data":[0.19,0.84]}}}));
    for pressed in [true, false] {
        viewer.send(json!({"Pointer":{"Button":{"time":4,"data":{"code":273,"pressed":pressed}}}}));
    }
    assert_eq!(
        signal().body().deserialize::<(u32, u32)>().unwrap(),
        (older, 2)
    );
    assert_eq!(list(&info)[0]["id"], newest);
}

#[test]
fn tty_takes_over_after_daemon_exit_and_follows_the_attached_session() {
    let home = Home::new();
    let dir = home.0.path().join("dbus-1/services");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{NAME}.service")),
        format!("[D-BUS Service]\nName={NAME}\nExec=/missing/runst\n"),
    )
    .unwrap();
    let Some((_bus, conn)) = bus(&home) else {
        return;
    };
    let dbus = zbus::blocking::fdo::DBusProxy::new(&conn).unwrap();
    assert!(
        dbus.list_activatable_names()
            .unwrap()
            .iter()
            .any(|n| n.as_str() == NAME)
    );
    conn.request_name(NAME).unwrap();
    // A session started nested can later be attached from a real TTY.
    let output = home
        .command(&["open", "first"])
        .env("WAYLAND_DISPLAY", "wayland-1")
        .output()
        .unwrap();
    let first: Value = serde_json::from_slice(&output.stdout).unwrap();
    let second = home.run(&["open", "second"]);
    let owners = || {
        dbus.list_queued_owners(NAME.try_into().unwrap())
            .unwrap_or_default()
    };
    let viewer = attach_tty(&first);
    until(|| owners().len() == 2);
    assert_eq!(owners()[0], *conn.unique_name().unwrap());
    conn.release_name(NAME).unwrap();
    let proxy = Proxy::new(&conn, NAME, PATH, NAME).unwrap();
    notify(&proxy, 0, "First session", -1);
    assert_eq!(list(&first)[0]["body"], "First session");

    let other = attach_tty(&second);
    until(|| owners().len() == 2);
    drop(viewer);
    until(|| owners().len() == 1);
    notify(&proxy, 0, "Second session", -1);
    assert_eq!(list(&second)[0]["body"], "Second session");
    assert_eq!(list(&first).as_array().unwrap().len(), 1);
    drop(other);
    until(|| !dbus.name_has_owner(NAME.try_into().unwrap()).unwrap());
    let _viewer = attach_tty(&first);
    until(|| owners().len() == 1);
    notify(&proxy, 0, "Reattached", -1);
    assert_eq!(list(&first)[0]["body"], "Reattached");
}

#[test]
fn existing_daemon_is_never_replaced() {
    let home = Home::new();
    let Some((_bus, conn)) = bus(&home) else {
        return;
    };
    conn.request_name(NAME).unwrap();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let _viewer = Viewer::attach(&info);
    home.run(&["component", "run", "notifications"]);
    assert_eq!(list(&info), json!([]));
    let dbus = zbus::blocking::fdo::DBusProxy::new(&conn).unwrap();
    assert_eq!(
        dbus.get_name_owner(NAME.try_into().unwrap())
            .unwrap()
            .as_str(),
        conn.unique_name().unwrap().as_str()
    );
}

#[test]
fn settings_apply_live_and_survive_a_reload() {
    let home = Home::new();
    home.config("# keep this\n[bar]\ncommand = []\n[notifications]\nmargin = 16 # pixels\n");
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    let settings = || {
        let socket = UnixStream::connect(info["socket"].as_str().unwrap()).unwrap();
        ratspace_component::workspace::request(socket, "notification.settings", &json!({}))
            .unwrap()
            .0
    };
    let pane = home.run(&["component", "run", "notifications"]);
    let component = pane["id"].as_str().unwrap();
    let text = || {
        home.run(&["component", "inspect", component])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let key = |k| home.run(&["send", "-b", component, "--key", k]);
    until(|| text().contains("Settings"));
    key("s");
    until(|| text().contains("16 px"));
    assert!(text().contains("Preview"));
    for k in ["Down", "Down", "Left", "Left", "Left", "Left"] {
        key(k);
    }
    until(|| text().contains("Expired"));
    key("r");
    until(|| text().contains("Preview · r replay"));
    assert_eq!(settings()["timeout"], 5);
    assert_eq!(list(&info), json!([]));
    key("Up");
    key("Up");
    key("Right");
    until(|| text().contains("Off"));
    key("Escape");
    until(|| text().contains("Workspace"));
    assert_eq!(settings()["enabled"], true);
    assert_eq!(settings()["font_size"], 26);
    for k in [
        "s", "Right", "Down", "Right", "Down", "Right", "Down", "Right", "Enter",
    ] {
        key(k);
    }
    until(|| settings()["enabled"] == false);
    assert_eq!(settings()["position"], "bottom-right");
    assert_eq!(settings()["timeout"], 6);
    assert_eq!(settings()["font_size"], 27);
    let config = std::fs::read_to_string(home.0.path().join("ratspace/ratspace.toml")).unwrap();
    assert!(config.contains("# keep this\n[bar]\ncommand = []"));
    assert!(config.contains("16 # pixels"));
    home.run(&["reload"]);
    assert_eq!(settings()["enabled"], false);
    assert_eq!(settings()["font_size"], 27);
    assert_eq!(list(&info)[0]["summary"], "Config reloaded");
}

#[test]
fn expanding_a_snapshot_keeps_its_name_and_restores_the_new_connection() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false\nnotifications.enabled = false");
    let info = home.run(&["open", "work"]);
    let peer = Viewer::attach(&info);
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["mode", "space", "--fit"]);
    home.run(&["snapshot", "save", "review", "--panes", "pane-1"]);
    peer.shortcut(39, false);
    for (pos, pressed) in [(0.01, true), (0.99, false)] {
        peer.send(json!({"Pointer":{"Motion":{"time":1,"data":[pos,pos]}}}));
        peer.send(json!({"Pointer":{"Button":{"time":2,"data":{"code":272,"pressed":pressed}}}}));
    }
    peer.key(36, true);
    peer.key(36, false);
    until(|| list(&info)[0]["summary"] == "Snapshot updated");
    assert_eq!(home.run(&["snapshot", "list"]), json!(["review"]));
    let restored = home.run(&["snapshot", "restore", "review"]);
    let ids = restored["panes"].as_array().unwrap();
    assert_eq!(ids.len(), 2);
    let explorer = home.run(&["pane", "inspect", ids[1].as_str().unwrap()]);
    assert_eq!(explorer["source_panes"], json!([ids[0]]));
}

#[test]
fn offscreen_terminal_alerts_reach_only_the_connected_pane() {
    let home = Home::new();
    home.run(&["session", "create", "work"]);
    let desk = home.run(&["session", "create", "desk"]);
    let local = |args: &[&str]| home.run(&[&["-s", "desk"][..], args].concat());
    local(&["workspace", "import", "local:work", "--pane", "pane-1"]);
    let component = local(&[
        "component",
        "run",
        "notifications",
        "--scope",
        "pane",
        "--pane",
        "pane-2",
    ]);
    let id = component["id"].as_str().unwrap();
    local(&["pane", "focus", "pane-1"]);
    home.run(&[
        "-s",
        "work",
        "send",
        "-b",
        "pane-1",
        "--submit",
        r#"printf '\033]9;Turn finished\007\033]777;notify;Agent;Review files\033\\'"#,
    ]);
    until(|| {
        list(&desk)
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["summary"] == "Turn finished" && n["pane"] == "pane-2")
    });
    until(|| {
        local(&["component", "inspect", id])["text"]
            .as_str()
            .unwrap_or("")
            .contains("Review files")
    });
    assert_eq!(
        list(&desk)
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["summary"] == "Turn finished")
            .count(),
        1
    );
}

#[test]
fn remote_graphical_actions_target_the_live_origin_and_respect_selective_imports() {
    let home = Home::new();
    let Some((_bus, conn)) = bus(&home) else {
        return;
    };
    let work = home.run(&["session", "create", "work", "--size", "1280x720"]);
    let desk = home.run(&["session", "create", "desk"]);
    home.run(&[
        "-s",
        "desk",
        "workspace",
        "import",
        "local:work",
        "--pane",
        "pane-1",
    ]);
    let proxy = Proxy::new(&conn, NAME, PATH, NAME).unwrap();
    until(|| {
        proxy
            .call::<_, _, Vec<String>>("GetCapabilities", &())
            .is_ok()
    });
    let signals = proxy.receive_all_signals().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in signals {
            if tx.send(s).is_err() {
                break;
            }
        }
    });
    notify(&proxy, 0, "Unrelated desktop alert", 0);
    let find = |text: &str| {
        list(&desk)
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["body"] == text)
            .cloned()
    };
    client::exercise(
        UnixStream::connect(work["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            let id = notify(&proxy, 0, "From app", 0);
            until(|| find("From app").is_some());
            assert!(find("Unrelated desktop alert").is_none());
            let first = find("From app").unwrap();
            assert_eq!(first["pane"], "pane-2");
            assert!(first["window"].is_null());
            assert_eq!(first["actions"], json!(["Open", "Reply"]));
            assert_eq!(notify(&proxy, id, "Updated app", 0), id);
            until(|| find("Updated app").is_some());
            let current = find("Updated app").unwrap();
            assert_eq!(current["id"], first["id"]);
            assert_ne!(current["revision"], first["revision"]);
            assert!(find("From app").is_none());
            let invoke = |n: &Value| {
                ratspace_component::workspace::request(
                    UnixStream::connect(desk["socket"].as_str().unwrap()).unwrap(),
                    "notification.invoke",
                    &json!({"id":n["id"],"revision":n["revision"],"action":1}),
                )
            };
            assert!(invoke(&first).is_err());
            invoke(&current).unwrap();
            let event = rx.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(
                event.body().deserialize::<(u32, String)>().unwrap(),
                (id, "reply".into())
            );
            let other = notify(&proxy, 0, "Closing", 0);
            until(|| find("Closing").is_some());
            proxy.call::<_, _, ()>("CloseNotification", &other).unwrap();
            until(|| find("Closing").is_none());
            notify(&proxy, 0, "Expires", 300);
            until(|| {
                find("Expires").is_some_and(|n| n["expired"] == true && n["actions"] == json!([]))
            });
            home.run(&["-s", "work", "close", "pane-1"]);
        },
    );
}
