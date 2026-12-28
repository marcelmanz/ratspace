//! Install TTY-only portal defaults without overriding user configuration.
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

const ROUTES: &str = "[preferred]\ndefault=gtk;*\norg.freedesktop.impl.portal.ScreenCast=wlr\n";
const PICKER: &str =
    "[screencast]\nchooser_type=simple\nchooser_cmd=exec \"$RATSPACE_PICKER\" portal-picker\n";

fn install(path: &Path, contents: &str) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(contents.as_bytes())?;
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error),
    }
}

pub(super) fn configure() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let config = dirs::config_dir()?;
    let data = dirs::data_dir()?;
    let dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    if !env::split_paths(&dirs)
        .chain([data.clone()])
        .any(|p| p.join("xdg-desktop-portal/portals/wlr.portal").is_file())
    {
        return None;
    }
    for (path, contents) in [
        (config.join("xdg-desktop-portal-wlr/ratspace"), PICKER),
        (
            data.join("xdg-desktop-portal/ratspace-portals.conf"),
            ROUTES,
        ),
    ] {
        if let Err(e) = install(&path, contents) {
            eprintln!("ratspace: set up {}: {e}", path.display());
            return None;
        }
    }
    Some(exe)
}

#[test]
fn portal_defaults_preserve_user_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("xdg-desktop-portal-wlr/ratspace");
    install(&path, "custom").unwrap();
    install(&path, PICKER).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "custom");
}
