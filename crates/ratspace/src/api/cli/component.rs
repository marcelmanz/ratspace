use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Subcommand)]
pub(crate) enum ComponentCommand {
    /// Connect a source to a component, or a component output to a receiving pane.
    Connect { source: String, destination: String },
    /// Disconnect a source from its destination.
    Disconnect { source: String, destination: String },
    /// List input panes. Add --json for published values.
    Inputs { component: String },
    /// List input and output ports. Add --json for current state.
    Ports { pane: String },
    /// Publish or replace a retained JSON value.
    State(Emit),
    /// Send a one-shot action. The default payload is null.
    Signal(Emit),
    /// Publish an ordered stream sample or a JSON array with --batch.
    Stream {
        #[command(flatten)]
        emit: Emit,
        #[arg(long)]
        batch: bool,
    },
    /// Follow an output, including any current state, as newline-delimited JSON.
    Watch { pane: String, name: String },
    /// List built-in components.
    List,
    /// Choose a component interactively for the source pane.
    Pick {
        #[arg(long)]
        pane: Option<String>,
    },
    /// Build and open a project or executable. Repeating the command reloads its pane.
    Run {
        /// Cargo project directory, Cargo.toml, built executable, or built-in name from component list.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Choose a binary in projects with several targets.
        #[arg(long)]
        bin: Option<String>,
        /// Open beside this pane (defaults to RATSPACE_PANE or the active pane).
        #[arg(long)]
        pane: Option<String>,
        /// File to follow in the live preview.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Initial data scope for components that support it.
        #[arg(long, value_parser = ["pane", "workspace"])]
        scope: Option<String>,
    },
    /// Read rendered component text by pane ID. Add --json for metadata.
    Inspect { id: String },
    /// Create a standalone Rust component. Preview it with cargo run.
    New {
        /// New project directory, e.g. my-panel.
        path: PathBuf,
        /// Local ratspace-component crate, if the original checkout has moved.
        #[arg(long, value_name = "PATH")]
        sdk: Option<PathBuf>,
    },
}

#[derive(clap::Args)]
pub(crate) struct Emit {
    /// Source pane ID or label.
    pub pane: String,
    /// Output port name.
    name: String,
    /// A JSON value, e.g. '"hello"', 42 or '{"progress":50}'.
    #[arg(allow_negative_numbers = true)]
    data: Option<String>,
    /// Send plain text instead of parsing a JSON value.
    #[arg(long, conflicts_with = "data")]
    text: Option<String>,
    /// Wire type for a new terminal port. Inferred for primitives.
    #[arg(long = "type")]
    ty: Option<String>,
}

impl Emit {
    pub(super) fn params(&self, kind: &str, batch: bool) -> Result<Value> {
        let data = match &self.data {
            Some(data) => serde_json::from_str::<Value>(data).context("invalid JSON payload")?,
            None if let Some(text) = &self.text => Value::String(text.clone()),
            None if kind == "signal" => Value::Null,
            None => anyhow::bail!("a JSON value is required"),
        };
        let mut params = json!({"name":self.name,"kind":kind,"data":data,"batch":batch});
        if let Some(ty) = &self.ty {
            params["type"] = json!(ty);
        }
        Ok(params)
    }
}

pub(super) fn new(path: PathBuf, sdk: Option<PathBuf>, json: bool) -> Result<()> {
    let sdk =
        sdk.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../ratspace-component"));
    create(&path, &sdk)?;
    if json {
        println!("{}", serde_json::json!({"path": path.to_string_lossy()}));
    } else {
        println!(
            "Created {}. Edit src/main.rs to build your component.",
            path.display()
        );
        println!("From the new directory, run `ratspace component run` to open a pane.");
        println!("Use `cargo run` for a terminal preview. Press Ctrl+C to exit.");
    }
    Ok(())
}

// Build on the CLI side, keeping Cargo and its output off the compositor thread.
// Cargo reports the executable even with a custom target directory or a fresh build.
pub(super) fn executable(path: &Path, bin: Option<&str>) -> Result<String> {
    if bin.is_none()
        && let Some(name) = path.to_str()
        && crate::components::Builtin::recognizes(name)
    {
        return Ok(name.into());
    }
    let path = if path.is_dir() {
        path.join("Cargo.toml")
    } else {
        path.to_owned()
    };
    let path = path
        .canonicalize()
        .with_context(|| format!("locate {}", path.display()))?;
    let executable = if path.file_name().is_some_and(|n| n == "Cargo.toml") {
        let mut cargo = Command::new("cargo");
        cargo
            .current_dir(path.parent().context("missing project directory")?)
            .args([
                "build",
                "--message-format=json-render-diagnostics",
                "--manifest-path",
            ])
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        if let Some(bin) = bin {
            cargo.arg("--bin").arg(bin);
        }
        let mut child = cargo.spawn().context("start cargo build")?;
        let artifact = build_artifact(BufReader::new(child.stdout.take().unwrap()));
        ensure!(child.wait()?.success(), "component build failed");
        artifact?.canonicalize()?
    } else {
        ensure!(bin.is_none(), "--bin requires a Cargo project");
        path
    };
    Ok(executable
        .to_str()
        .context("component path is not UTF-8")?
        .to_owned())
}

fn build_artifact(messages: impl BufRead) -> Result<PathBuf> {
    let mut binaries = Vec::new();
    for line in messages.lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        if message["reason"] == "compiler-artifact"
            && message["target"]["kind"][0] == "bin"
            && let Some(file) = message["executable"].as_str()
        {
            binaries.push(PathBuf::from(file));
        }
    }
    ensure!(
        binaries.len() <= 1,
        "multiple binaries found, specify --bin NAME"
    );
    binaries.pop().context("Cargo did not build a binary")
}

/// Return success only after the actual component process has produced a frame.
pub(super) fn wait_for_frame(
    result: &Value,
    mut inspect: impl FnMut(&Value) -> Result<Value>,
) -> Result<Value> {
    let id = result["id"].as_str().context("missing component pane ID")?;
    let deadline = std::time::Instant::now() + crate::api::REQUEST_TIMEOUT;
    let params = json!({"id": id});
    loop {
        let pane = inspect(&params).with_context(|| {
            format!("component {id} exited before drawing or became unavailable")
        })?;
        ensure!(
            pane["pid"] == result["pid"],
            "component {id} was replaced before drawing"
        );
        if pane["ready"] == true {
            let mut receipt = result.clone();
            receipt["ready"] = json!(true);
            return Ok(receipt);
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "component {id} has not drawn a frame yet, check ratspace component inspect {id}"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}

fn create(path: &Path, sdk: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("expected a project directory name")?;
    ensure!(
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')),
        "start the project name with a letter and use only letters, numbers, - or _"
    );
    let sdk = sdk.canonicalize().with_context(|| {
        format!(
            "cannot locate the SDK at {}. Use --sdk /path/to/ratspace/crates/ratspace-component",
            sdk.display()
        )
    })?;
    let manifest = fs::read_to_string(sdk.join("Cargo.toml"))
        .with_context(|| format!("read SDK manifest in {}", sdk.display()))?;
    let package: toml::Value = toml::from_str(&manifest).context("parse SDK manifest")?;
    ensure!(
        package
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            == Some("ratspace-component")
            && sdk.join("src/lib.rs").is_file(),
        "expected the ratspace-component crate at {}",
        sdk.display()
    );
    let sdk = toml::Value::String(sdk.to_str().context("SDK path is not UTF-8")?.into());
    // An empty workspace keeps the component independent even inside another checkout.
    let manifest = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[dependencies]
ratspace-component = {{ path = {sdk} }}

[workspace]
"#
    );
    fs::create_dir(path).with_context(|| format!("create new directory {}", path.display()))?;
    fs::create_dir(path.join("src"))?;
    fs::write(path.join("Cargo.toml"), manifest)?;
    fs::write(path.join("src/main.rs"), ratspace_component::STARTER)?;
    fs::write(path.join(".gitignore"), "/target\n")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_standalone_project_without_overwriting_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my-panel");
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ratspace-component");
        create(&path, &sdk).unwrap();
        let manifest: toml::Value =
            toml::from_str(&fs::read_to_string(path.join("Cargo.toml")).unwrap()).unwrap();
        assert_eq!(manifest["package"]["name"].as_str(), Some("my-panel"));
        assert_eq!(
            manifest["dependencies"]["ratspace-component"]["path"].as_str(),
            sdk.canonicalize().unwrap().to_str()
        );
        assert!(manifest["workspace"].is_table());
        let main = path.join("src/main.rs");
        assert_eq!(
            fs::read_to_string(&main).unwrap(),
            ratspace_component::STARTER
        );
        fs::write(&main, "custom code").unwrap();
        assert!(create(&path, &sdk).is_err());
        assert_eq!(fs::read_to_string(main).unwrap(), "custom code");
    }

    #[test]
    fn bad_name_or_missing_sdk_leaves_no_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my-panel");
        assert!(
            create(
                &dir.path().join("bad name"),
                Path::new(env!("CARGO_MANIFEST_DIR"))
            )
            .is_err()
        );
        assert!(create(&path, dir.path()).is_err());
        let other_crate = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ratatui-smithay");
        assert!(create(&path, &other_crate).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn selects_only_the_cargo_binary_and_rejects_ambiguous_builds() {
        let lib = r#"{"reason":"compiler-artifact","target":{"kind":["lib"]},"executable":null}"#;
        let bin = r#"{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/custom target/foo"}"#;
        assert_eq!(
            build_artifact(format!("{lib}\n{bin}").as_bytes()).unwrap(),
            Path::new("/custom target/foo")
        );
        assert!(build_artifact(format!("{bin}\n{bin}").as_bytes()).is_err());
        assert!(build_artifact(lib.as_bytes()).is_err());
    }

    #[test]
    fn waits_for_the_launched_process_and_rejects_a_replacement() {
        let result = json!({"id":"pane-4","pid":88});
        let mut seen = 0;
        let receipt = wait_for_frame(&result, |query| {
            assert_eq!(query["id"], "pane-4");
            seen += 1;
            Ok(json!({"pid":88,"ready":seen == 2}))
        })
        .unwrap();
        assert_eq!(receipt["ready"], true);
        assert!(wait_for_frame(&result, |_| Ok(json!({"pid":89,"ready":true}))).is_err());
    }
}
