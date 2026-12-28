//! Remote requests run off the component's input loop and never on the desktop.
mod bookmarks;
mod browser;
mod connect;
mod edit;
mod view;
use crate::session::{
    discovery,
    profiles::{self, Profiles},
};
use crate::ui::picker::{Panel, PickerTheme};
use anyhow::{Context, Result, ensure};
use browser::{Item, Row, Tree, connection};
use connect::{Install, Reply};
use ratspace_component::EventSender;
use ratspace_component::prelude::*;
use serde_json::{Value, json};

#[derive(Default)]
struct Remotes {
    theme: PickerTheme,
    tick: u8,
    help_offset: Option<usize>,
    rows: Vec<Row>,
    selected: usize,
    offset: usize,
    tree: Tree,
    profiles: Profiles,
    editor: Option<edit::Editor>,
    imports: Value,
    events: Option<EventSender<Result<Reply>>>,
    install: Option<Install>,
    list: Rect,
    add_button: Rect,
    ssh_button: Rect,
    show_ssh: bool,
    editing: Option<(char, String)>,
    pending: bool,
    message: String,
    message_scroll: Option<u16>,
    ticket: Option<String>,
}

pub(super) fn run() -> Result<()> {
    let mut ui = Remotes::default();
    ui.discover()?;
    ui.refresh()?;
    ui.selected = ui
        .rows
        .iter()
        .position(|r| r.item == Item::Session)
        .unwrap_or_default();
    ratspace_component::run_with_events(
        |events| {
            ui.events = Some(events);
            ui
        },
        Remotes::complete,
    )?;
    Ok(())
}

impl Remotes {
    fn discover(&mut self) -> Result<()> {
        self.profiles = profiles::load().unwrap_or_default();
        self.tree.devices = discovery::devices(&self.profiles, self.show_ssh)?;
        let current = std::env::var_os("RATSPACE_SOCKET");
        let names = discovery::local_sessions(current.as_deref())?;
        self.tree.set_sessions("local", names);
        Ok(())
    }

    fn refresh(&mut self) -> Result<bool> {
        let imports = workspace::call("workspace.imports", &json!({}))?;
        if imports == self.imports {
            return Ok(false);
        }
        let mut reload_profiles = false;
        for link in imports.as_array().context("missing imports")? {
            let Some(target) = link["target"].as_str() else {
                continue;
            };
            let Some((host, _)) = target.split_once(':') else {
                continue;
            };
            let previous = connection(&self.imports, target);
            if previous.is_null() {
                self.tree.hosts.insert(host.into());
            }
            reload_profiles |= previous["profile"] != link["profile"];
            if self.tree.open.contains(target)
                && link["connected"] == true
                && (previous["connected"] != true
                    || link["catalog_revision"] != previous["catalog_revision"])
                && let Ok(data) = workspace::call(
                    "workspace.browse",
                    &json!({"target": target, "cached":true}),
                )
            {
                self.tree.catalogs.insert(target.into(), data);
            }
        }
        if reload_profiles {
            self.profiles = profiles::load().unwrap_or_default();
        }
        self.imports = imports;
        self.rebuild();
        Ok(true)
    }

    fn import(&mut self, whole: bool) -> Result<()> {
        let row = self.rows.get(self.selected).context("Select a session")?;
        let mut params = json!({"target":row.target});
        if let Some(data) = self.tree.catalogs.get(&row.target) {
            params["generation"] = data["generation"].clone();
        }
        if !whole {
            match &row.item {
                Item::Machine(_) => return self.expand(),
                Item::Tab(id) => params["tab"] = json!(id),
                Item::Pane(id) => {
                    let local = &connection(&self.imports, &row.target)["panes"][id];
                    if local.is_string() {
                        workspace::call("pane.focus", &json!({"id":local}))?;
                        return Ok(());
                    }
                    params["pane"] = json!(id);
                }
                Item::Session => {}
            }
        }
        self.request(move || Ok(workspace::call("workspace.import", &params)?));
        Ok(())
    }

    fn act(&mut self, key: char, text: String) -> Result<()> {
        let row = self.rows.get(self.selected);
        let target = row.map(|r| r.target.clone()).unwrap_or_default();
        let host = target.split(':').next().unwrap().to_owned();
        let current = connection(&self.imports, &target);
        match key {
            'n' => return self.add_remote(&text),
            'i' => return self.import(false),
            'w' if target.contains(':') => return self.import(true),
            'a' if let Some(name) = target.strip_prefix("local:") => {
                workspace::call("session.switch", &json!({"name":name}))?;
                return Ok(());
            }
            'a' if target.contains(':') => self.request(move || {
                let result = std::process::Command::new(std::env::current_exe()?)
                    .args(["attach", &target])
                    .output()?;
                ensure!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
                Ok(json!("Attached"))
            }),
            'r' if current["connected"] != false => {
                self.discover()?;
                self.rebuild();
                if target.contains(':') {
                    return self.browse(target);
                }
                if !host.is_empty() && host != "local" {
                    self.sessions(host);
                }
            }
            'd' | 'r'
                if !current.is_null() && matches!(row.map(|r| &r.item), Some(Item::Session)) =>
            {
                workspace::call(
                    if key == 'd' {
                        "workspace.disconnect"
                    } else {
                        "workspace.reconnect"
                    },
                    &json!({"target":target}),
                )?;
                if key == 'd' {
                    self.tree.forget(&target);
                }
            }
            'c' if !current.is_null() => {
                workspace::call(
                    "workspace.clipboard",
                    &json!({"target":target,"enabled":current["clipboard"]!=true}),
                )?;
            }
            'C' => {
                ensure!(matches!(text.as_str(), "on" | "off"), "Enter on or off");
                workspace::call("workspace.clipboard", &json!({"enabled":text=="on"}))?;
                self.message = format!("Host clipboard {text}");
            }
            'f' | 's' if !current.is_null() => {
                let (local, port) = text.split_once(':').unwrap_or((&text, &text));
                workspace::call(
                    "workspace.forward",
                    &json!({"target":target,"local":local.parse::<u16>()?,"port":port.parse::<u16>()?,"stop":key=='s'}),
                )?;
            }
            #[cfg(feature = "p2p")]
            'p' | '+' | 'x' | 'g' => {
                let req = match key {
                    'p' => json!({"cmd":"pair"}),
                    '+' => json!({"cmd":"join","ticket":text.trim()}),
                    'g' => {
                        json!({"cmd":"allow","host":host,"port":text.trim_start_matches('-').parse::<u16>()?,"remove":text.starts_with('-')})
                    }
                    _ => {
                        ensure!(text == host, "Type {host} to confirm");
                        json!({"cmd":"revoke","host":host})
                    }
                };
                self.request(move || Ok(crate::p2p::call(req)?.0))
            }
            _ => return Ok(()),
        }
        if !self.pending {
            self.refresh()?;
        }
        Ok(())
    }

    fn key(&mut self, key: KeyCode) -> Result<()> {
        use KeyCode::*;
        if self.editor.is_some() {
            return self.edit_key(key);
        }
        if self.install.is_some() && !matches!(key, Up | Down | Char('j' | 'k')) {
            self.confirm_install(key);
            return Ok(());
        }
        if let Some(offset) = &mut self.message_scroll {
            match key {
                Down | Char('j') => {
                    *offset = offset.saturating_add(1);
                    return Ok(());
                }
                Up | Char('k') => {
                    *offset = offset.saturating_sub(1);
                    return Ok(());
                }
                Esc if !self.pending => {
                    self.message_scroll = None;
                    self.message.clear();
                    return Ok(());
                }
                _ => self.message_scroll = None,
            }
        }
        if self.install.is_some() {
            return Ok(());
        }
        if let Some(offset) = &mut self.help_offset {
            match key {
                Down | Char('j') => *offset += 1,
                Up | Char('k') => *offset = offset.saturating_sub(1),
                Esc | Char('?') | F(1) => self.help_offset = None,
                _ => {
                    self.help_offset = None;
                    return self.key(key);
                }
            }
            return Ok(());
        }
        if key == Esc {
            let dismiss = !self.message.is_empty();
            self.message.clear();
            if self.editing.take().is_none()
                && self.ticket.take().is_none()
                && !self.pending
                && !self.back(true)
                && !dismiss
            {
                std::process::exit(0)
            }
            return Ok(());
        }
        if self.pending || self.ticket.is_some() {
            return Ok(());
        }
        self.message.clear();
        if let Some((_, text)) = &mut self.editing {
            match key {
                Enter => {
                    let (k, text) = self.editing.take().unwrap();
                    self.act(k, text)?;
                }
                Backspace => {
                    text.pop();
                }
                Char(c) if text.len() < 4096 => text.push(c),
                _ => {}
            }
            return Ok(());
        }
        match key {
            Up | Char('k') => self.selected = self.selected.saturating_sub(1),
            Down | Char('j') => {
                self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1))
            }
            Enter => self.expand()?,
            Right | Char('l')
                if self
                    .rows
                    .get(self.selected)
                    .is_some_and(|r| !matches!(r.item, Item::Pane(_))) =>
            {
                self.expand()?
            }
            Left | Char('h') => {
                self.back(false);
            }
            Char(' ') => match self.rows.get(self.selected) {
                Some(row) if row.expanded => self.collapse(),
                Some(row) if !matches!(row.item, Item::Pane(_)) => self.expand()?,
                _ => {}
            },
            Char('?') | F(1) => self.help_offset = Some(0),
            Delete => self.forget_remote()?,
            Char('S') => self.toggle_ssh()?,
            Char('e') | F(2) => self.edit_profile(),
            Char(c @ ('n' | '+' | 'f' | 's' | 'x' | 'g' | 'C')) => {
                self.editing = Some((c, String::new()))
            }
            Char(c) => self.act(c, String::new())?,
            _ => {}
        }
        Ok(())
    }

    fn complete(&mut self, result: Result<Reply>) -> bool {
        self.pending = false;
        self.message_scroll = None;
        self.message = match result {
            Err(e) => e.to_string(),
            Ok(Reply::Missing(install)) => {
                self.message = format!(
                    "Ratspace is missing on {}. Copy this binary to ~/.local/bin/ratspace there?\ny Install    Esc Cancel",
                    install.host
                );
                self.install = Some(install);
                return true;
            }
            Ok(Reply::Data(v)) if v["invitation"].is_string() => {
                self.ticket = v["invitation"].as_str().map(String::from);
                String::new()
            }
            Ok(Reply::Data(v)) if v["sessions"].is_array() => {
                let host = v["host"].as_str().unwrap_or_default().to_owned();
                let names: Vec<String> = v["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|s| s.as_str().map(String::from))
                    .collect();
                let empty = names.is_empty();
                self.tree.set_sessions(&host, names);
                if empty {
                    self.tree.hosts.remove(&host);
                } else {
                    self.tree.hosts.insert(host.clone());
                }
                self.rebuild();
                if let Some(i) = self.rows.iter().position(|r| r.target == host) {
                    self.selected = i;
                    self.select_child();
                }
                if empty {
                    format!("No sessions. Press n and enter {host}:work.")
                } else {
                    String::new()
                }
            }
            Ok(Reply::Data(v)) if v["tabs"].is_array() => {
                let target = v["target"].as_str().unwrap_or_default().to_owned();
                let host = target.split(':').next().unwrap_or_default();
                if self
                    .tree
                    .catalogs
                    .get(&target)
                    .is_none_or(|old| old["generation"] != v["generation"])
                {
                    self.tree.folded.retain(|(t, _)| t != &target);
                }
                self.tree.hosts.insert(host.into());
                let expanded = self.tree.open.insert(target.clone());
                self.tree.catalogs.insert(target.clone(), v);
                self.rebuild();
                if expanded && let Some(i) = self.rows.iter().position(|r| r.target == target) {
                    self.selected = i;
                    self.select_child();
                }
                String::new()
            }
            Ok(Reply::Data(v)) if v["panes"].is_number() => "Imported".into(),
            Ok(Reply::Data(v)) => {
                let _ = self.discover();
                self.rebuild();
                v.as_str().unwrap_or("Done").into()
            }
        };
        if let Err(e) = self.refresh() {
            self.message = e.to_string();
        }
        true
    }
}

impl Component for Remotes {
    fn tick(&mut self) -> bool {
        if self.pending
            || self.install.is_some()
            || self.editor.is_some()
            || self.editing.is_some()
            || self.ticket.is_some()
        {
            return false;
        }
        let changed = self.refresh().unwrap_or(false);
        if self.theme.interval.is_some() && self.list.width >= 24 {
            self.tick = self.tick.wrapping_add(1);
            return true;
        }
        changed
    }

    fn event(&mut self, event: Event) -> bool {
        if let Some(editor) = &mut self.editor {
            match &event {
                Event::Paste(text) => {
                    editor.append(text);
                    return true;
                }
                Event::Mouse(m) => return editor.mouse(m),
                _ => {}
            }
        }
        let code = match event {
            Event::Key(key) if key.kind == crossterm::event::KeyEventKind::Press => key.code,
            Event::Paste(text) => {
                if let Some((_, s)) = &mut self.editing
                    && text.len() + s.len() < 4096
                {
                    s.push_str(text.trim());
                }
                return true;
            }
            Event::Mouse(m)
                if self.install.is_some()
                    && !matches!(
                        m.kind,
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                    ) =>
            {
                return false;
            }
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => KeyCode::Up,
                MouseEventKind::ScrollDown => KeyCode::Down,
                MouseEventKind::Down(MouseButton::Left)
                    if self.add_button.contains((m.column, m.row).into()) =>
                {
                    KeyCode::Char('n')
                }
                MouseEventKind::Down(MouseButton::Left)
                    if self.ssh_button.contains((m.column, m.row).into()) =>
                {
                    KeyCode::Char('S')
                }
                MouseEventKind::Down(MouseButton::Left)
                    if self.list.contains((m.column, m.row).into())
                        && !self.pending
                        && self.help_offset.is_none()
                        && self.ticket.is_none()
                        && self.editing.is_none() =>
                {
                    let index = self.offset + usize::from(m.row - self.list.y);
                    if index >= self.rows.len() {
                        return false;
                    }
                    let changed = self.selected != index;
                    self.selected = index;
                    match &self.rows[index].item {
                        Item::Pane(_) if changed => return true,
                        Item::Pane(_) => KeyCode::Enter,
                        _ => KeyCode::Char(' '),
                    }
                }
                _ => return false,
            },
            _ => return false,
        };
        if let Err(e) = self.key(code) {
            self.message = e.to_string();
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        self.draw(buf);
    }
}
