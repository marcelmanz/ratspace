//! Saved SSH hosts are independent of OpenSSH aliases and live imports.
use super::*;

impl Remotes {
    pub(super) fn add_remote(&mut self, input: &str) -> Result<()> {
        let input = input.trim();
        let host = if input.contains(':') {
            input.parse::<ratspace_client::Target>()?.host
        } else {
            ensure!(
                !input.is_empty() && input != "local",
                "Enter an SSH host or user@host"
            );
            input.to_owned()
        };
        let ssh = host != "local"
            && self
                .tree
                .devices
                .get(&host)
                .is_none_or(|kind| kind != "p2p");
        if ssh && !self.profiles.get(&host).is_some_and(|p| p.saved_ssh) {
            self.profiles = profiles::remember(&host, true)?;
            self.tree.devices.insert(host.clone(), "ssh".into());
            self.rebuild();
        }
        if let Some(i) = self.rows.iter().position(|r| r.target == host) {
            self.selected = i;
        }
        if input.contains(':') && !ssh {
            return self.browse(input.into());
        }
        self.probe(host, input.contains(':').then(|| input.into()));
        Ok(())
    }

    pub(super) fn can_forget(&self, row: &Row) -> bool {
        row.item == Item::Machine(false)
            && self.profiles.get(row.host()).is_some_and(|p| p.saved_ssh)
    }

    pub(super) fn forget_remote(&mut self) -> Result<()> {
        let Some(row) = self.rows.get(self.selected).filter(|r| self.can_forget(r)) else {
            return Ok(());
        };
        let host = row.host();
        self.profiles = profiles::remember(host, false)?;
        self.tree.devices = discovery::devices(&self.profiles, self.show_ssh)?;
        self.tree.forget_host(host);
        self.rebuild();
        self.message = "Removed from saved hosts".into();
        Ok(())
    }

    pub(super) fn toggle_ssh(&mut self) -> Result<()> {
        let devices = discovery::devices(&self.profiles, !self.show_ssh)?;
        let previous = std::mem::replace(&mut self.tree.devices, devices);
        self.show_ssh = !self.show_ssh;
        for host in previous.keys() {
            if !self.tree.devices.contains_key(host) {
                self.tree.forget_host(host);
            }
        }
        self.rebuild();
        Ok(())
    }
}
