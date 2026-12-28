//! Local SSH bookmarks and display preferences. OpenSSH still owns authentication.
use anyhow::{Context, Result, ensure};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use ratatui::style::Color;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Accent {
    #[default]
    Sky,
    Mint,
    Gold,
    Lilac,
    Coral,
    Teal,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::Sky,
        Self::Mint,
        Self::Gold,
        Self::Lilac,
        Self::Coral,
        Self::Teal,
    ];

    pub fn fg(self) -> Color {
        match self {
            Self::Sky => Color::Rgb(147, 193, 240),
            Self::Mint => Color::Rgb(154, 204, 164),
            Self::Gold => Color::Rgb(255, 205, 124),
            Self::Lilac => Color::Rgb(199, 171, 246),
            Self::Coral => Color::Rgb(245, 156, 154),
            Self::Teal => Color::Rgb(125, 211, 210),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Profile {
    pub name: String,
    pub color: Accent,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved_ssh: bool,
}

impl Profile {
    pub fn label<'a>(&'a self, host: &'a str) -> &'a str {
        if self.name.is_empty() {
            host
        } else {
            &self.name
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.name.chars().count() <= 32 && !self.name.contains(char::is_control),
            "Use a single line of up to 32 characters"
        );
        Ok(())
    }
}

pub(crate) type Profiles = BTreeMap<String, Profile>;

fn path() -> Result<PathBuf> {
    Ok(dirs::state_dir()
        .context("No state directory")?
        .join("ratspace/remotes/profiles.json"))
}

fn read(file: &Path) -> Result<Profiles> {
    let bytes = match fs::read(file) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Profiles::new()),
        Err(e) => return Err(e.into()),
    };
    let profiles: Profiles = serde_json::from_slice(&bytes)?;
    for (host, profile) in &profiles {
        let _: ratspace_client::Target = format!("{host}:work").parse()?;
        profile.validate()?;
    }
    Ok(profiles)
}

pub(crate) fn load() -> Result<Profiles> {
    read(&path()?)
}

pub(crate) fn save(host: &str, profile: Profile) -> Result<Profiles> {
    update(&path()?, host, |p| {
        p.name = profile.name;
        p.color = profile.color;
    })
}

pub(crate) fn remember(host: &str, saved: bool) -> Result<Profiles> {
    ensure!(host != "local", "Use an SSH host other than local");
    update(&path()?, host, |p| p.saved_ssh = saved)
}

fn update(file: &Path, host: &str, change: impl FnOnce(&mut Profile)) -> Result<Profiles> {
    let _: ratspace_client::Target = format!("{host}:work").parse()?;
    let dir = file.parent().unwrap();
    fs::create_dir_all(dir)?;
    // Two pickers may be editing different hosts in separate sessions.
    let lock = fs::File::open(dir)?;
    lock.lock()?;
    let mut profiles = read(file)?;
    let profile = profiles.entry(host.into()).or_default();
    change(profile);
    profile.validate()?;
    if *profile == Profile::default() {
        profiles.remove(host);
    }
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&tmp, &profiles)?;
    tmp.persist(file)?;
    Ok(profiles)
}

/// One watcher per importing desktop. No polling or file access during rendering.
pub(crate) fn watch(update: impl Fn(Profiles) + Send + 'static) -> Result<RecommendedWatcher> {
    let file = path()?;
    let dir = file.parent().unwrap().to_owned();
    fs::create_dir_all(&dir)?;
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            )
            && event.paths.contains(&file)
            && let Ok(profiles) = read(&file)
        {
            update(profiles);
        }
    })?;
    watcher.watch(&dir, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

#[test]
fn bookmarks_and_colors_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("profiles.json");
    std::fs::write(&file, r#"{"lab":{"name":"Office","color":"sky"}}"#).unwrap();
    assert!(!read(&file).unwrap()["lab"].saved_ssh);
    update(&file, "lab", |p| p.saved_ssh = true).unwrap();
    update(&file, "lab", |p| p.color = Accent::Mint).unwrap();
    let profiles = read(&file).unwrap();
    assert!(profiles["lab"].saved_ssh);
    assert_eq!(profiles["lab"].name, "Office");
    update(&file, "lab", |p| p.saved_ssh = false).unwrap();
    assert_eq!(read(&file).unwrap()["lab"].color, Accent::Mint);
    assert!(update(&file, "-bad", |_| {}).is_err());
}
