//! A live desktop belongs to one local compositor, independent of its callers.
pub(crate) mod discovery;
pub(crate) mod forward;
mod launch;
mod names;
pub(crate) mod picker;
pub(crate) mod profiles;
mod registry;
pub(crate) mod remote;
pub(crate) mod resume;
pub(crate) mod snapshots;
pub(crate) mod store;
mod target;
pub(crate) mod wire;

use std::{fmt, path::PathBuf, str::FromStr};

use serde::{Deserialize, Serialize};

pub(crate) use launch::Host;
pub(crate) use registry::{Lease, list, lookup};
pub(crate) use target::Target;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Name(String);

impl Name {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Name {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > 32
            || !value.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err(
                "use 1-32 letters, digits, dots, underscores or hyphens, starting with a letter or digit",
            );
        }
        Ok(Self(value.to_owned()))
    }
}

impl TryFrom<String> for Name {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Info {
    pub name: Name,
    pub pid: u32,
    pub socket: PathBuf,
    pub wayland_display: PathBuf,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub attached: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_names: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_path_components() {
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../other",
            "/tmp",
            "a/b",
            "a:b",
            "a b",
            "a\n",
            &"a".repeat(33),
        ] {
            assert!(name.parse::<Name>().is_err(), "{name:?}");
            assert!(serde_json::from_value::<Name>(name.into()).is_err());
        }
        for name in ["1", "rat.space_1-dev", &"x".repeat(32)] {
            assert_eq!(name.parse::<Name>().unwrap().as_str(), name);
        }
    }
}
