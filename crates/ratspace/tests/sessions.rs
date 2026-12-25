//! Exercise independent CLI invocations against real named compositors.
#[path = "headless/client.rs"]
mod client;
#[path = "sessions/recovery.rs"]
mod recovery;
#[path = "sessions/viewer.rs"]
mod viewer;

use ratspace_component::workspace::request;
use serde_json::{Value, json};
use smithay::reexports::rustix::process::{Pid, Signal, kill_process};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        Self(tempfile::tempdir_in("/tmp").unwrap())
    }

    fn command(&self, args: &[&str]) -> Command {
        let home = self.0.path();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ratspace"));
        cmd.current_dir(home)
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", home)
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CONFIG_HOME", home)
            .env("XDG_CONFIG_DIRS", home)
            .env("SHELL", "/bin/sh")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("RATSPACE_SOCKET")
            .env_remove("RATSPACE_PANE")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .arg("--json")
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.command(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn fails(&self, args: &[&str]) {
        assert!(
            !self.command(args).output().unwrap().status.success(),
            "{args:?}"
        );
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        for name in ["work", "other"] {
            let _ = self.command(&["session", "stop", name]).output();
        }
    }
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for session");
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn concurrent_open_reuses_one_live_shell_and_component_graph() {
    let home = Home::new();
    let info = thread::scope(|scope| {
        let calls: Vec<_> = (0..6)
            .map(|_| scope.spawn(|| home.run(&["open", "work"])))
            .collect();
        let mut results = calls.into_iter().map(|t| t.join().unwrap());
        let first = results.next().unwrap();
        assert!(results.all(|other| other == first));
        first
    });
    let socket = Path::new(info["socket"].as_str().unwrap());
    assert_eq!(
        socket
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        socket.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(home.run(&["session", "list"]), json!([info]));
    assert_eq!(home.run(&["session", "inspect", "work"]), info);
    home.fails(&["session", "create", "work"]);
    home.run(&[
        "-s",
        "work",
        "send",
        "-b",
        "pane-1",
        "--submit",
        "answer=42",
    ]);
    home.run(&[
        "-s",
        "work",
        "component",
        "run",
        "explorer",
        "--pane",
        "pane-1",
    ]);
    home.run(&[
        "-s",
        "work",
        "component",
        "run",
        "preview",
        "--pane",
        "pane-2",
    ]);
    home.run(&["-s", "work", "mode", "space", "--fit"]);
    let snapshot = || home.run(&["workspace", "snapshot", "--session", "work"]);
    let before = snapshot();
    assert_eq!(before["session"], "work");
    assert_eq!(before["mode"], "space");
    assert_eq!(before["panes"][2]["source_panes"], json!(["pane-2"]));
    assert_eq!(home.run(&["open", "work", "--size", "1280x720"]), info);
    let after = snapshot();
    for i in 0..3 {
        for key in ["pid", "source_panes", "space"] {
            assert_eq!(before["panes"][i][key], after["panes"][i][key]);
        }
        assert!(after["panes"][i]["space"].is_object());
    }
    home.run(&[
        "-s",
        "work",
        "send",
        "-b",
        "pane-1",
        "--submit",
        "echo result=$answer",
    ]);
    until(|| {
        home.run(&["capture", "-b", "pane-1"])["text"]
            .as_str()
            .unwrap()
            .contains("result=42")
    });
    home.run(&["session", "stop", "work"]);
    assert!(!socket.parent().unwrap().exists());
    home.fails(&["session", "create", "work"]);
    home.run(&["session", "forget", "work"]);
    let replacement = home.run(&["session", "create", "work", "--headless"]);
    assert_ne!(replacement["socket"], info["socket"]);
    assert_eq!(home.run(&["pane", "list"]).as_array().unwrap().len(), 1);
}

#[test]
fn registry_api_isolates_sessions_and_validates_shutdown() {
    let home = Home::new();
    home.fails(&["--session", "work", "ping"]);
    assert_eq!(home.run(&["session", "list"]), json!([]));
    let work = home.run(&["open", "work"]);
    let socket = work["socket"].as_str().unwrap();
    let rpc = |method, params: Value| {
        request(UnixStream::connect(socket).unwrap(), method, &params).map(|r| r.0)
    };
    assert_eq!(rpc("session.get", json!({})).unwrap(), work);
    for params in [
        json!({"name":"../escape"}),
        json!({"name":"other","size":"0x0"}),
    ] {
        assert!(rpc("session.create", params).is_err());
    }
    let other = rpc("session.create", json!({"name":"other","size":"1280x720"})).unwrap();
    assert_eq!(other["width"], 1280);
    assert_eq!(rpc("session.open", json!({"name":"other"})).unwrap(), other);
    assert_eq!(
        rpc("session.list", json!({})).unwrap(),
        json!([other, work])
    );
    home.fails(&["ping"]);
    home.fails(&["-s", "work", "ping", "--socket", socket]);
    let output = home
        .command(&["-s", "other", "workspace", "snapshot"])
        .env("RATSPACE_SOCKET", socket)
        .env("RATSPACE_PANE", "pane-1")
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["session"],
        "other"
    );
    assert!(rpc("session.stop", json!({"name":"other"})).is_err());
    assert_eq!(
        rpc("session.stop", json!({"name":"work"})).unwrap()["stopping"],
        "work"
    );
    until(|| home.run(&["session", "list"]) == json!([other]));
    assert_eq!(home.run(&["-s", "other", "ping"])["version"], 1);
}

#[test]
fn crashed_owner_leaves_no_phantom_session_or_reusable_socket() {
    let home = Home::new();
    let info = home.run(&["open", "work"]);
    let pid = Pid::from_raw(info["pid"].as_i64().unwrap() as i32).unwrap();
    kill_process(pid, Signal::KILL).unwrap();
    until(|| home.run(&["session", "list"]) == json!([]));
    for field in ["socket", "wayland_display"] {
        assert!(!Path::new(info[field].as_str().unwrap()).exists());
    }
    let new = home.run(&["open", "work"]);
    assert_ne!(new["socket"], info["socket"]);
    home.fails(&["--socket", info["socket"].as_str().unwrap(), "ping"]);
}

#[test]
fn opening_again_preserves_the_wayland_connection() {
    let home = Home::new();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    client::exercise(
        UnixStream::connect(info["wayland_display"].as_str().unwrap()).unwrap(),
        || {
            let apps = home.run(&["-s", "work", "app", "list"]);
            assert_eq!(apps[0]["title"], "Virtual window");
            assert_eq!(home.run(&["open", "work"]), info);
            assert_eq!(home.run(&["-s", "work", "app", "list"]), apps);
            home.run(&["-s", "work", "close", "pane-1"]);
        },
    );
    until(|| home.run(&["-s", "work", "pane", "list"]) == json!([]));
    assert_eq!(home.run(&["open", "work"]), info);
    home.run(&[
        "-s",
        "work",
        "run",
        "--label",
        "hello",
        "--",
        "echo",
        "still alive",
    ]);
    home.run(&["-s", "work", "wait", "hello", "--timeout", "3"]);
    assert!(
        home.run(&["-s", "work", "capture", "-b", "hello"])["text"]
            .as_str()
            .unwrap()
            .contains("still alive")
    );
}

#[test]
fn failed_startup_leaves_the_name_available() {
    let home = Home::new();
    let config = home.0.path().join("ratspace/ratspace.toml");
    fs::create_dir(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        "[compositor.style]\nborder = 'unknown'\n[bindings.multiplexer]\nleader = 'not-a-key'",
    )
    .unwrap();
    home.fails(&["open", "work"]);
    assert_eq!(home.run(&["session", "list"]), json!([]));
    fs::remove_file(config).unwrap();
    home.run(&["session", "create", "work"]);
}

impl Home {
    fn config(&self, toml: &str) {
        let dir = self.0.path().join("ratspace");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ratspace.toml"), toml).unwrap();
    }
}

#[test]
fn reload_changes_only_the_target_host_and_preserves_live_programs() {
    let home = Home::new();
    let work = home.run(&["open", "work"]);
    home.run(&["open", "other"]);
    let pane = |name| home.run(&["-s", name, "pane", "list"])[0].clone();
    let original = pane("work");
    home.config(
        r#"
        [font]
        size = 16.0
        [env]
        RELOADED = "yes"
        RATSPACE_SOCKET = "/wrong"
        RATSPACE_BIN = "/wrong"
    "#,
    );
    // The host reads its own file even if the caller uses a different config directory.
    let output = home
        .command(&["-s", "work", "reload"])
        .env("XDG_CONFIG_HOME", "/nonexistent")
        .env("XDG_CONFIG_DIRS", "/nonexistent")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"reloaded":true})
    );
    let current = pane("work");
    assert_eq!(current["pid"], original["pid"]);
    assert_ne!(current["geometry"], original["geometry"]);
    assert_eq!(pane("other")["geometry"], original["geometry"]);
    for bad in [
        "[font",
        "font.size = nan",
        "font.size = 23.0\n[bindings.multiplexer]\nleader = 'bogus'",
        "font.size = 23.0\ntheme.normal.red = 'nope'",
        "font.size = 23.0\ncompositor.style.active_border_color = 'nope'",
        "font.size = 23.0\nenv.'invalid=name' = 'bad'",
    ] {
        home.config(bad);
        home.fails(&["-s", "work", "reload"]);
        assert_eq!(pane("work")["geometry"], current["geometry"]);
    }
    home.run(&[
        "-s",
        "work",
        "run",
        "--",
        "sh",
        "-c",
        r#"printf '%s %s %s' "$RELOADED" "$RATSPACE_SOCKET" "$RATSPACE_BIN" > "$HOME/probe""#,
    ]);
    let probe = home.0.path().join("probe");
    until(|| fs::read_to_string(&probe).is_ok_and(|s| !s.is_empty()));
    assert_eq!(
        fs::read_to_string(probe).unwrap(),
        format!(
            "yes {} {}",
            work["socket"].as_str().unwrap(),
            env!("CARGO_BIN_EXE_ratspace")
        )
    );
    fs::remove_file(home.0.path().join("ratspace/ratspace.toml")).unwrap();
    home.run(&["-s", "work", "reload"]);
    assert_eq!(pane("work")["pid"], original["pid"]);
}

#[test]
fn commands_can_share_a_tab_and_move_without_restarting() {
    let home = Home::new();
    home.config("compositor.animations.enabled = false");
    home.run(&["open", "work"]);
    let snapshot = || home.run(&["workspace", "snapshot"]);
    home.fails(&["run", "--tab", "0", "--", "sh"]);
    home.fails(&["move", "pane-1", "--tab", "0"]);
    let job = |label| home.run(&["run", "--label", label, "--tab", "5", "--", "sh"]);
    let a = job("one");
    let b = job("two");
    let initial = snapshot();
    assert_eq!(initial["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(initial["tabs"][1]["panes"], json!([a["id"], b["id"]]));
    assert_eq!(initial["tabs"][1]["number"], "5");
    home.run(&["mode", "space"]);
    home.run(&["move", "one", "--tab", "1"]);
    let moved = snapshot();
    assert_eq!(moved["panes"][1]["pid"], initial["panes"][1]["pid"]);
    assert_eq!(moved["panes"][1]["tab"], initial["tabs"][0]["id"]);
    assert_eq!(moved["panes"][1]["space"]["selected"], true);
    home.run(&["move", b["id"].as_str().unwrap(), "--tab", "1"]);
    assert_eq!(snapshot()["tabs"].as_array().unwrap().len(), 1);
    home.fails(&["move", "pane-999", "--tab", "7"]);
    assert_eq!(snapshot()["tabs"].as_array().unwrap().len(), 1);
}
