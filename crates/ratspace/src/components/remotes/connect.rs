//! Keep SSH and workspace requests off the picker input loop.
use super::*;

pub(super) struct Install {
    pub host: String,
    pub target: Option<String>,
}

// Only the local SSH probe can request confirmation, never a remote JSON reply.
pub(super) enum Reply {
    Data(Value),
    Missing(Install),
}

impl Remotes {
    pub(super) fn browse(&mut self, target: String) -> Result<()> {
        let _: ratspace_client::Target = target.parse()?;
        self.request(move || Self::catalog(target));
        Ok(())
    }

    fn catalog(target: String) -> Result<Value> {
        let mut catalog: Value = workspace::call("workspace.browse", &json!({"target":target}))?;
        catalog["target"] = json!(target);
        Ok(catalog)
    }

    pub(super) fn request(&mut self, job: impl FnOnce() -> Result<Value> + Send + 'static) {
        self.spawn(move || job().map(Reply::Data));
    }

    fn spawn(&mut self, job: impl FnOnce() -> Result<Reply> + Send + 'static) {
        let tx = self.events.clone().expect("component started");
        self.pending = true;
        self.message = "Connecting…".into();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    pub(super) fn sessions(&mut self, host: String) {
        self.probe(host, None);
    }

    pub(super) fn probe(&mut self, host: String, target: Option<String>) {
        self.spawn(move || {
            let Some(sessions) = discovery::try_sessions(&host)? else {
                return Ok(Reply::Missing(Install { host, target }));
            };
            Ok(Reply::Data(match target {
                Some(target) => Self::catalog(target)?,
                None => json!({"host":host,"sessions":sessions}),
            }))
        });
    }

    pub(super) fn confirm_install(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char('y') => {
                let Install { host, target } = self.install.take().unwrap();
                self.message_scroll = None;
                self.request(move || {
                    discovery::install(&host)?;
                    match target {
                        Some(target) => Self::catalog(target),
                        None => Ok(json!({"host":host,"sessions":discovery::sessions(&host)?})),
                    }
                });
                self.message = "Installing Ratspace over SSH…".into();
            }
            KeyCode::Esc | KeyCode::Char('n') => {
                self.install = None;
                self.message_scroll = None;
                self.message.clear();
            }
            _ => {}
        }
    }
}
