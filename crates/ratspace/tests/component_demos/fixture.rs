//! An isolated workspace. No access to a user's desktop, files or agent logs.
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixListener},
    },
    process::{Child, Command, Stdio},
    thread,
};

pub struct Workspace {
    pub root: tempfile::TempDir,
    service: Child,
    port: u16,
    duration: Regex,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = self.service.kill();
        let _ = self.service.wait();
    }
}

impl Workspace {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let cwd = home.join("orbit");
        fs::create_dir_all(cwd.join("src")).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .env_clear()
                    .env("HOME", home)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_AUTHOR_DATE", "2026-01-01T10:00:00Z")
                    .env("GIT_COMMITTER_DATE", "2026-01-01T10:00:00Z")
                    .current_dir(&cwd)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q", "-b", "main"]);
        for (path, text) in [
            (
                "README.md",
                "# Orbit\n\nA small session server.\n\n## Development\n\n- Run **cargo test**\n- Start with **cargo run**\n",
            ),
            (
                "Cargo.toml",
                "[package]\nname = \"orbit\"\nversion = \"0.1.0\"\n",
            ),
            (
                "src/main.rs",
                "mod session;\n\nfn main() {\n    println!(\"Orbit\");\n}\n",
            ),
            (
                "src/session.rs",
                "pub fn valid(now: u64, expiry: u64) -> bool {\n    now <= expiry\n}\n",
            ),
            (
                "src/tests.rs",
                "#[test]\nfn fresh() {\n    assert!(valid(10, 20));\n}\n",
            ),
        ] {
            fs::write(cwd.join(path), text).unwrap();
        }
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Rat",
            "-c",
            "user.email=rat@example.org",
            "commit",
            "-qm",
            "Start Orbit",
        ]);
        for branch in ["fix-expiry", "review"] {
            git(&[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                &format!("../{branch}"),
            ]);
        }
        fs::write(
            cwd.join("src/session.rs"),
            "pub fn valid(now: u64, expiry: u64) -> bool {\n    now < expiry\n}\n",
        )
        .unwrap();
        fs::write(cwd.join("src/tests.rs"),"#[test]\nfn fresh() {\n    assert!(valid(10, 20));\n}\n\n#[test]\nfn expired() {\n    assert!(!valid(20, 20));\n}\n").unwrap();
        for (path, age) in [("README.md", 120), ("Cargo.toml", 3600), ("src", 600)] {
            let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            fs::File::open(cwd.join(path))
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        fs::copy(
            "../../website/assets/ratspace-social.png",
            home.join("orbit.png"),
        )
        .unwrap();
        // Runner uses this local command, never the developer's Cargo installation.
        let cargo = home.join("cargo");
        fs::write(
            &cargo,
            "#!/bin/sh
echo 'running 2 tests'
echo 'test fresh ... ok'
if [ -e ../fixed ]; then
    echo 'test expired ... ok'
    echo '2 passed'
else
    echo 'test expired ... FAILED'
    echo 'expected false, got true'
    exit 1
fi
",
        )
        .unwrap();
        fs::set_permissions(cargo, fs::Permissions::from_mode(0o755)).unwrap();

        // Give the real process inspector a single private socket to discover.
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        std::os::unix::fs::symlink("/bin/sleep", home.join("orbit-server")).unwrap();
        let service = Command::new(home.join("orbit-server"))
            .arg("120")
            .stdin(Stdio::from(OwnedFd::from(socket)))
            .spawn()
            .unwrap();
        Self {
            root,
            service,
            port,
            duration: Regex::new(r"\d+\.\d+s").unwrap(),
        }
    }

    // Keep host-specific paths, process IDs and metrics out of the documentation.
    pub fn normalize(&self, text: String) -> String {
        if text.trim_start().starts_with("PID ") {
            return format!(
                "{:<width$}",
                " PID 8410  ← 8392  sleeping",
                width = text.chars().count()
            );
        }
        if text.trim_end().ends_with(" MiB") {
            return "2.1 MiB ".into();
        }
        let normalized = self
            .duration
            .replace_all(&text, "0.12s")
            .replace(self.root.path().to_str().unwrap(), "/home/rat")
            .replace(&format!(":{}", self.port), ":18080");
        format!("{normalized:<width$}", width = text.chars().count())
    }

    pub fn stop_server(&self, name: &str) {
        let path = self.root.path().join(format!("{name}.sock"));
        drop(std::os::unix::net::UnixStream::connect(&path).unwrap());
        fs::remove_file(path).unwrap();
    }

    pub fn command(&self, name: &str) -> Command {
        let home = self.root.path();
        let path = home.join(format!("{name}.sock"));
        let socket = UnixListener::bind(&path).unwrap();
        let pid = self.service.id();
        let name = name.to_string();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ratspace"));
        cmd.args(["builtin", &name])
            .current_dir(home.join("orbit"))
            .env_clear()
            .env(
                "LD_LIBRARY_PATH",
                std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
            )
            .env("HOME", home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .env(
                "RATSPACE_COMPONENT_PROTOCOL",
                ratspace_component::protocol::VERSION,
            )
            .env("RATSPACE_SOCKET", path)
            .env(
                "RATSPACE_COMPONENT_SCOPE",
                if name == "notifications" {
                    "workspace"
                } else {
                    "pane"
                },
            )
            .env("RATSPACE_PANE", "pane-42");
        thread::spawn(move || {
            let session = |name: &str, apps: &[&str]| {
                json!({
                    "name": name, "pid": 123, "socket": "demo", "wayland_display": "demo",
                    "width": 1920, "height": 1080, "attached": name == "cheese-orbit", "app_names": apps
                })
            };
            let current = session("cheese-orbit", &["Firefox", "Codex"]);
            let mut snapshot = json!({"session":"cheese-orbit","apps":[],"panes":[{"id":"pane-1","title":"Codex",
                "approval":{"request":1,"question":"Apply the session expiry fix?"},
                "statuses":[{"state":"error","app":"Runner","message":"test expired failed"},{"state":"done","app":"Watcher","message":"Saved src/session.rs"}]}]});
            if name == "processes" || name == "window-capture" {
                snapshot["apps"] = json!([{"id":"app-1","pane":"pane-1","title":if name=="processes"{"Orbit"}else{"Ratspace · Firefox"},"app_id":"orbit","frontmost":true,"pid":pid}]);
            }
            let mut notices = json!([{
                "id":1, "revision":1, "app":"Discord", "summary":"Ada",
                "body":"Can you review the expiry fix?", "urgent":false, "expired":false,
                "pane":null, "window":null, "actions":["Open","Mark as read"]
            }]);
            let mut imported = json!({"pane-1":"pane-4"});
            for conn in socket.incoming() {
                let mut stream = conn.unwrap();
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let req: Value = serde_json::from_str(&line).unwrap();
                let result = match req["method"].as_str().unwrap() {
                    "component.inputs" => {
                        json!([{"id":"pane-1","title":"Codex","data":{}},{"id":"pane-2","title":"Runner","component":"runner","data":{},"state":{"errors":"test expired failed: expected false, got true","diff":"-    now <= expiry\n+    now < expiry"}}])
                    }
                    "component.snapshot" | "workspace.snapshot" => snapshot.clone(),
                    "notification.settings" => json!({
                        "enabled":true, "position":"top-right","timeout":5,
                        "width":46,"margin":12,"max_visible":3
                    }),
                    "snapshot.list" => json!(["checks", "docs", "review"]),
                    "notification.list" => notices.clone(),
                    "notification.invoke" | "notification.dismiss" => {
                        notices = json!([]);
                        json!(true)
                    }
                    "approval.respond" => {
                        snapshot["panes"][0]["approval"] = Value::Null;
                        json!(true)
                    }
                    "timeline.list" => {
                        json!([{"sequence":1,"pane":"pane-1","label":"Command started","detail":"cargo test"},{"sequence":2,"pane":"pane-1","label":"Window opened","detail":"Firefox"}])
                    }
                    "session.get" => current.clone(),
                    "session.list" => json!([
                        current,
                        session("lunar-lab", &["Alacritty", "Neovim"]),
                        session("stardust", &["Firefox"])
                    ]),
                    "session.saved" => json!(["milky-way"]),
                    "clipboard.list" => json!([
                        {"id":"clip-4","text":"cargo test expired","lines":1},
                        {"id":"clip-3","text":"https://ratatui.rs/","lines":1},
                        {"id":"clip-2","text":"pub fn valid(now: u64, expiry: u64) -> bool {\n    now < expiry\n}\n","lines":3},
                        {"id":"clip-1","text":"cargo build --release","lines":1}
                    ]),
                    "component.emit" => json!({"delivered":1,"dropped":0,"sequence":1}),
                    "app.capture" => json!({"path":"../orbit.png"}),
                    "workspace.browse" => json!({"generation":"demo","tabs":[
                        {"id":"tab-1","number":"1","panes":[
                            {"id":"pane-1","title":"npm run dev","kind":"terminal"},
                            {"id":"pane-2","title":"server logs","kind":"terminal"}
                        ]},
                        {"id":"tab-2","number":"2","panes":[
                            {"id":"pane-3","title":"cargo test","kind":"terminal"}
                        ]}
                    ]}),
                    "workspace.import" => {
                        assert_eq!(
                            req["params"],
                            json!({"target":"server:work","generation":"demo","pane":"pane-2"})
                        );
                        imported["pane-2"] = json!("pane-5");
                        json!({"panes":1,"tabs":1})
                    }
                    "workspace.imports" => json!([
                        {"target":"server:work","panes":imported,"transport":"p2p","clipboard":true,"connected":true,"forwards":[{"local":3000,"remote":3000}]},
                        {"target":"staging:build","connected":false,"transport":"ssh","forwards":[]}
                    ]),
                    "cost.list" => json!({"sessions":[
                        {"pane":"pane-1","session":"Fix expiry","model":"Codex","input_tokens":8419,"output_tokens":541,"usd_micros":240000},
                        {"pane":"pane-1","session":"Add tests","model":"Codex","input_tokens":2578,"output_tokens":320,"usd_micros":110000},
                        {"pane":"pane-2","session":"Review","model":"Claude","input_tokens":5320,"output_tokens":670,"usd_micros":180000}]}),
                    _ => json!(true),
                };
                let _ = writeln!(
                    stream,
                    "{}",
                    json!({"jsonrpc":"2.0","id":1,"result":result})
                );
            }
        });
        cmd
    }
}
