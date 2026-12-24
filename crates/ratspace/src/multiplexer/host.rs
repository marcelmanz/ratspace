//! Resources shared by every process launched in a workspace.
use std::{collections::HashMap, ffi::OsString};

pub(crate) struct PaneHost {
    pub headless: bool,
    pub display: OsString,
    pub environment: HashMap<String, String>,
}
