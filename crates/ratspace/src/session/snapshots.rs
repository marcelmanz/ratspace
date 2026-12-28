//! User-owned, versioned workflow files, separate from automatic recovery.
use super::{Name, registry::private_dir};
use crate::multiplexer::snapshot::Workflow;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 1024 * 1024;

fn directory() -> Result<PathBuf> {
    let root = dirs::state_dir()
        .context("missing user state directory")?
        .join("ratspace");
    fs::create_dir_all(&root)?;
    let dir = root.join("snapshots");
    private_dir(&dir)?;
    Ok(dir)
}

pub(crate) fn list() -> Result<Vec<Name>> {
    let mut names = vec![];
    for entry in fs::read_dir(directory()?)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|s| s == "json")
            && entry.file_type()?.is_file()
            && let Some(name) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<Name>().ok())
        {
            names.push(name);
        }
    }
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok(names)
}

pub(crate) fn suggest(names: &[Name]) -> Result<Name> {
    super::names::generate(|name| Ok(!names.contains(name)))
}

fn path(name: &Name) -> Result<PathBuf> {
    Ok(directory()?.join(format!("{name}.json")))
}

pub(crate) fn read(file: &Path) -> Result<Workflow> {
    ensure!(
        fs::symlink_metadata(file)?.is_file(),
        "expected a regular snapshot file"
    );
    let mut data = Vec::new();
    fs::File::open(file)?
        .take(LIMIT + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= LIMIT as usize, "snapshot exceeds 1 MiB");
    let workflow: Workflow = serde_json::from_slice(&data)?;
    workflow.validate()?;
    Ok(workflow)
}

pub(crate) fn load(name: &Name) -> Result<Workflow> {
    read(&path(name)?)
}

pub(crate) fn remove(name: &Name) -> Result<()> {
    Ok(fs::remove_file(path(name)?)?)
}

fn prepare(file: &Path, workflow: &Workflow) -> Result<tempfile::NamedTempFile> {
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let data = serde_json::to_vec_pretty(workflow)?;
    ensure!(data.len() <= LIMIT as usize, "snapshot exceeds 1 MiB");
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&data)?;
    Ok(temp)
}

pub(crate) fn update(name: &Name, workflow: &Workflow) -> Result<()> {
    let file = path(name)?;
    ensure!(fs::symlink_metadata(&file)?.is_file(), "Missing snapshot");
    prepare(&file, workflow)?
        .persist(file)
        .context("Cannot update snapshot")?;
    Ok(())
}

pub(crate) fn write(file: &Path, workflow: &Workflow) -> Result<()> {
    prepare(file, workflow)?
        .persist_noclobber(file)
        .map_err(|e| e.error)
        .context("Cannot save snapshot. Choose an unused name")?;
    Ok(())
}

pub(crate) fn save(name: &Name, workflow: &Workflow) -> Result<()> {
    write(&path(name)?, workflow)
}
