//! Only the per-user endpoint writes the trust store. Pairing never overwrites
//! a machine name with a different public key.
use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Write, os::unix::fs::DirBuilderExt, path::PathBuf};

pub(super) fn directory(runtime: bool) -> Result<PathBuf> {
    let base = if runtime {
        dirs::runtime_dir()
    } else {
        dirs::state_dir()
    }
    .context("no user runtime or state directory")?;
    let path = base.join("ratspace-p2p");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&path)?;
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_dir()
            && meta.mode() & 0o077 == 0
            && meta.uid() == rustix::process::getuid().as_raw(),
        "unsafe P2P directory permissions"
    );
    Ok(path)
}

pub(super) fn identity() -> Result<SecretKey> {
    let root = directory(false)?;
    let path = root.join("identity");
    if path.try_exists()? {
        let bytes: [u8; 32] = fs::read(path)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid P2P identity"))?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let key = SecretKey::generate();
    let mut file = tempfile::NamedTempFile::new_in(&root)?;
    file.write_all(&key.to_bytes())?;
    file.persist_noclobber(path)?;
    Ok(key)
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Device {
    pub name: String,
    pub addr: EndpointAddr,
}

impl Device {
    pub fn here(addr: EndpointAddr) -> Self {
        let name = std::env::var("RATSPACE_DEVICE_NAME")
            .or_else(|_| fs::read_to_string("/proc/sys/kernel/hostname"))
            .unwrap_or_default();
        Self {
            name: name.trim().to_owned(),
            addr,
        }
    }

    pub fn validate(&self, key: EndpointId) -> Result<()> {
        ensure!(
            self.addr.id == key
                && self.name != "local"
                && !self.name.contains('@')
                && format!("{}:test", self.name)
                    .parse::<ratspace_client::Target>()
                    .is_ok(),
            "invalid device name or identity"
        );
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Devices(pub BTreeMap<String, EndpointAddr>);

impl Devices {
    pub fn load() -> Result<Self> {
        let path = directory(false)?.join("devices.json");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }

    fn save(&self) -> Result<()> {
        let root = directory(false)?;
        let mut file = tempfile::NamedTempFile::new_in(&root)?;
        serde_json::to_writer(&mut file, self)?;
        file.persist(root.join("devices.json"))?;
        Ok(())
    }

    pub fn add(&mut self, device: Device) -> Result<()> {
        ensure!(
            self.0
                .get(&device.name)
                .is_none_or(|a| a.id == device.addr.id),
            "device name already in use"
        );
        let mut next = Self(self.0.clone());
        next.0.retain(|_, a| a.id != device.addr.id);
        next.0.insert(device.name, device.addr);
        next.save()?;
        *self = next;
        Ok(())
    }

    pub fn revoke(&mut self, name: &str) -> Result<EndpointId> {
        let mut next = Self(self.0.clone());
        let addr = next.0.remove(name).context("device not found")?;
        next.save()?;
        *self = next;
        Ok(addr.id)
    }
}
