//! Notification overlays and the editable part of the user's config.
use super::{Config, load::CONFIG_FILE};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    sync::Mutex,
};
use toml_edit::{DocumentMut, Item, Table, value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Corner {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
}

impl Corner {
    pub fn top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    pub fn right(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomRight => "bottom-right",
            Self::BottomLeft => "bottom-left",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotificationConfig {
    pub enabled: bool,
    pub position: Corner,
    pub timeout: u16,
    #[serde(default = "default_font_size")]
    pub font_size: u16,
    pub width: u16,
    pub margin: u16,
    pub max_visible: u16,
}

fn default_font_size() -> u16 {
    26
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            position: Corner::TopRight,
            timeout: 5,
            font_size: default_font_size(),
            width: 46,
            margin: 12,
            max_visible: 3,
        }
    }
}

impl NotificationConfig {
    pub const TIMEOUT: std::ops::RangeInclusive<u16> = 1..=120;
    pub const FONT_SIZE: std::ops::RangeInclusive<u16> = 12..=48;
    pub const WIDTH: std::ops::RangeInclusive<u16> = 16..=120;
    pub const MARGIN: std::ops::RangeInclusive<u16> = 0..=128;
    pub const COUNT: std::ops::RangeInclusive<u16> = 1..=8;

    pub fn validate(self) -> Result<()> {
        for (name, number, range) in [
            ("timeout", self.timeout, Self::TIMEOUT),
            ("font_size", self.font_size, Self::FONT_SIZE),
            ("width", self.width, Self::WIDTH),
            ("margin", self.margin, Self::MARGIN),
            ("max_visible", self.max_visible, Self::COUNT),
        ] {
            ensure!(
                range.contains(&number),
                "notifications.{name} must be in {range:?}"
            );
        }
        Ok(())
    }

    fn edit(self, text: &str) -> Result<String> {
        let mut doc = text.parse::<DocumentMut>()?;
        let section = doc
            .entry("notifications")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .context("expected a notifications table")?;
        for (key, mut new) in [
            ("enabled", value(self.enabled)),
            ("position", value(self.position.label())),
            ("timeout", value(i64::from(self.timeout))),
            ("font_size", value(i64::from(self.font_size))),
            ("width", value(i64::from(self.width))),
            ("margin", value(i64::from(self.margin))),
            ("max_visible", value(i64::from(self.max_visible))),
        ] {
            if let Some(old) = section.get(key).and_then(Item::as_value) {
                *new.as_value_mut().unwrap().decor_mut() = old.decor().clone();
            }
            section.insert(key, new);
        }
        Ok(doc.to_string())
    }

    // Only the API worker writes files. No user-supplied paths or raw TOML.
    pub fn save(self) -> Result<()> {
        self.validate()?;
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let personal = dirs::config_dir()
            .filter(|dir| dir.is_absolute())
            .context("no config directory")?
            .join(CONFIG_FILE);
        let path = if personal.is_symlink() {
            personal.canonicalize()?
        } else {
            personal.clone()
        };
        let mut contents = String::new();
        // Keep settings from the system config when creating a personal copy.
        for source in Config::search_dirs().map(|dir| dir.join(CONFIG_FILE)) {
            match fs::read_to_string(&source) {
                Ok(text) => {
                    contents = text;
                    if source != personal {
                        let mut doc = contents.parse::<DocumentMut>()?;
                        if let Some(image) = Config::load()?.theme.background_image {
                            doc["theme"]["background_image"] =
                                value(image.to_str().context("wallpaper path is not UTF-8")?);
                        }
                        contents = doc.to_string();
                    }
                    break;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
        }
        let updated = self.edit(&contents)?;
        let dir = path.parent().context("invalid config path")?;
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        if let Ok(meta) = path.metadata() {
            ensure!(
                meta.is_file() && !meta.permissions().readonly(),
                "config file is read-only"
            );
            temp.as_file().set_permissions(meta.permissions())?;
        }
        temp.write_all(updated.as_bytes())?;
        temp.persist(&path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_preserves_comments_and_other_tables() {
        let settings = NotificationConfig::default();
        assert_eq!(Config::builtin().unwrap().notifications, settings);
        let text = settings
            .edit("# mine\n[font]\nsize = 19.0\n[notifications]\nmargin = 4 # pixels\n")
            .unwrap();
        assert!(text.starts_with("# mine\n[font]\nsize = 19.0\n"));
        assert!(text.contains("margin = 12 # pixels"));
        assert!(
            NotificationConfig {
                width: 0,
                ..settings
            }
            .validate()
            .is_err()
        );
    }
}
