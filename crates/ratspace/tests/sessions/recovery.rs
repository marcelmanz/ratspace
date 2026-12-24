//! Exercise recovery in fresh hosts, including the loss of the runtime directory.
use super::{Home, until};
use serde_json::{Value, json};
use smithay::reexports::rustix::process::{Pid, Signal, kill_process};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

impl Home {
    fn checkpoint(&self) -> PathBuf {
        self.0.path().join("state/ratspace/sessions/work.json")
    }

    fn send(&self, id: &str, text: &str) {
        self.run(&["-s", "work", "send", "-b", id, "--submit", text]);
    }

    fn captured(&self, id: &str) -> String {
        self.run(&["-s", "work", "capture", "-b", id])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

#[test]
fn restores_layout_directories_and_connected_components_without_replaying_commands() {
    let home = Home::new();
    let dir = home.0.path().join("project");
    fs::create_dir(&dir).unwrap();
    let info = home.run(&["open", "work", "--size", "1280x720"]);
    home.send("pane-1", "cd project && echo $PWD; export SECRET=not-saved");
    until(|| home.captured("pane-1").contains(dir.to_str().unwrap()));
    home.run(&["component", "run", "explorer", "--pane", "pane-1"]);
    home.run(&["component", "run", "preview", "--pane", "pane-2"]);
    home.run(&["component", "connect", "pane-1", "pane-3"]);
    home.run(&[
        "run",
        "--label",
        "build",
        "--",
        "sh",
        "-c",
        "echo started >> runs; sleep 40",
    ]);
    until(|| home.0.path().join("runs").exists());
    home.run(&["pane", "focus", "pane-2"]);
    home.run(&["mode", "space", "--fit"]);
    let snapshot = || home.run(&["workspace", "snapshot"]);
    let before = snapshot();
    home.fails(&["session", "forget", "work"]);
    assert_eq!(
        home.run(&["session", "save", "work"]),
        json!({"saved":"work"})
    );
    assert_eq!(home.run(&["session", "saved"]), json!(["work"]));
    home.run(&["session", "stop", "work"]);
    let path = home.checkpoint();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let bytes = fs::read_to_string(&path).unwrap();
    for secret in ["not-saved", "echo started", "WAYLAND_DISPLAY", "pid\""] {
        assert!(!bytes.contains(secret), "{bytes}");
    }
    let restored = home.run(&["open", "work"]);
    assert_ne!(info["socket"], restored["socket"]);
    assert_eq!(restored["width"], 1280);
    until(|| snapshot()["panes"][2]["component_ready"] == true);
    let after = snapshot();
    assert_eq!(after["mode"], "space");
    assert_eq!(before["tabs"], after["tabs"]);
    assert_eq!(after["panes"].as_array().unwrap().len(), 4);
    for (a, b) in before["panes"]
        .as_array()
        .unwrap()
        .iter()
        .zip(after["panes"].as_array().unwrap())
    {
        assert_ne!(a["pid"], b["pid"]);
        for key in [
            "id",
            "tab",
            "component",
            "geometry",
            "source_panes",
            "scope",
            "label",
            "space",
            "active",
        ] {
            assert_eq!(a[key], b[key], "{key} in {}", a["id"]);
        }
    }
    home.send("pane-1", "pwd");
    until(|| home.captured("pane-1").contains(dir.to_str().unwrap()));
    assert_eq!(
        fs::read_to_string(home.0.path().join("runs")).unwrap(),
        "started\n"
    );
    home.run(&["session", "stop", "work"]);
    home.run(&["session", "forget", "work"]);
    assert_eq!(home.run(&["session", "saved"]), json!([]));
}

#[test]
fn autosave_survives_abrupt_exit_and_a_missing_working_directory() {
    let home = Home::new();
    let dir = home.0.path().join("scratch");
    fs::create_dir(&dir).unwrap();
    let info = home.run(&["open", "work"]);
    home.run(&["session", "save", "work"]);
    home.send("pane-1", "cd scratch");
    home.run(&["component", "run", "activity", "--pane", "pane-1"]);
    until(|| {
        let data: Value = serde_json::from_slice(&fs::read(home.checkpoint()).unwrap()).unwrap();
        data["layout"]["panes"][0]["cwd"] == json!(dir)
            && data["layout"]["panes"][1]["component"]["name"] == "activity"
    });
    kill_process(
        Pid::from_raw(info["pid"].as_i64().unwrap() as i32).unwrap(),
        Signal::KILL,
    )
    .unwrap();
    until(|| home.run(&["session", "list"]) == json!([]));
    fs::remove_dir(dir).unwrap();
    let new_runtime = home.0.path().join("new");
    fs::create_dir(&new_runtime).unwrap();
    let run = |args: &[&str]| {
        let output = home
            .command(args)
            .env("XDG_RUNTIME_DIR", &new_runtime)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    run(&["open", "work", "--size", "960x600"]);
    let panes = run(&["pane", "list"]);
    let size = run(&["session", "inspect", "work"]);
    run(&["session", "stop", "work"]);
    assert_eq!(panes[1]["component"], "activity");
    assert_eq!(size["width"], 960);
}

#[test]
fn invalid_checkpoints_are_never_overwritten() {
    let home = Home::new();
    home.run(&["open", "work"]);
    home.run(&["session", "stop", "work"]);
    let path = home.checkpoint();
    let data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (pointer, value) in [
        ("/version", json!(99)),
        ("/layout/active_tab", json!(33)),
        ("/layout/panes/0/id", json!(99999999)),
        ("/size/0", json!(-1)),
    ] {
        let mut bad = data.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        let bytes = serde_json::to_vec(&bad).unwrap();
        fs::write(&path, &bytes).unwrap();
        home.fails(&["open", "work"]);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(home.run(&["session", "list"]), json!([]));
    }
    fs::write(&path, b"{").unwrap();
    home.fails(&["open", "work"]);
    home.run(&["session", "forget", "work"]);
    home.run(&["open", "work"]);
}
