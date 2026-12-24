//! A temporary session switcher. The viewer stays in the same window or VT.
use crate::{
    Config,
    session::{
        Info, Name,
        picker::{Action, Entry, Mode, Picker, entries},
    },
};
use ratspace_component::prelude::*;
use serde_json::json;

fn sessions() -> anyhow::Result<Vec<Entry>> {
    let names = workspace::call("session.saved", &json!({}))?;
    let live = workspace::call("session.list", &json!({}))?;
    Ok(entries(
        serde_json::from_value(live)?,
        serde_json::from_value(names)?,
    ))
}

pub(super) fn run() -> anyhow::Result<()> {
    let current: Option<Info> =
        serde_json::from_value(workspace::call("session.get", &json!({}))?)?;
    let picker = Picker::new(
        Mode::Switch,
        current.map(|info| info.name),
        sessions()?,
        &Config::load()?.theme,
    )?;
    ratspace_component::run(picker)?;
    Ok(())
}

fn switch(name: Name, start: Option<&str>) -> std::io::Result<()> {
    let params = json!({"name": name});
    if let Some(method) = start {
        workspace::call(method, &params)?;
    }
    workspace::call("session.switch", &params)?;
    Ok(())
}

impl Component for Picker {
    fn render(&mut self, buf: &mut Buffer) {
        self.draw(buf);
    }

    fn event(&mut self, event: Event) -> bool {
        let result = match Picker::event(self, event) {
            Action::Open(name) => switch(name, None),
            Action::Create(name) => switch(name, Some("session.create")),
            Action::Restore(name) => switch(name, Some("session.open")),
            Action::Cancel => std::process::exit(0),
            Action::Redraw => return true,
            Action::Ignore => return false,
        };
        match result {
            Ok(()) => std::process::exit(0),
            Err(error) => self.error = Some(error.to_string()),
        }
        true
    }

    fn tick(&mut self) -> bool {
        self.animate();
        match sessions() {
            Ok(sessions) => self.refresh(sessions) || self.interval.is_some(),
            Err(error) => {
                self.error = Some(error.to_string());
                true
            }
        }
    }
}
