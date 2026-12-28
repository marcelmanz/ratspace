//! One on-demand process per user owns the P2P identity and authenticated
//! connections. No async runtime or network listener on the local render path.
mod channels;
mod endpoint;
mod store;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    process::{Command, Stdio},
    time::Duration,
};

pub(super) fn serve() -> Result<()> {
    let _ = smithay::reexports::rustix::process::setsid();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(endpoint::serve())
}

fn dial() -> Result<UnixStream> {
    let path = store::directory(true)?.join("control.sock");
    if let Ok(s) = UnixStream::connect(&path) {
        return Ok(s);
    }
    let mut child = Command::new(std::env::current_exe()?)
        .arg("peer-host")
        .env_remove("RATSPACE_SOCKET")
        .env_remove("RATSPACE_PANE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(40));
        if let Ok(s) = UnixStream::connect(&path) {
            return Ok(s);
        }
    }
    bail!("could not start P2P service")
}

pub(crate) fn call(value: Value) -> Result<(Value, UnixStream)> {
    let mut stream = dial()?;
    stream.set_read_timeout(Some(Duration::from_secs(22)))?;
    let bytes = serde_json::to_vec(&value)?;
    ensure!(bytes.len() <= 16384, "request too large");
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)?;
    let mut n = [0; 4];
    stream.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    ensure!(n <= 65536, "reply too large");
    let mut bytes = vec![0; n];
    stream.read_exact(&mut bytes)?;
    let mut result: Value = serde_json::from_slice(&bytes)?;
    if let Some(e) = result["error"].as_str() {
        bail!("{e}")
    }
    stream.set_read_timeout(None)?;
    Ok((result["ok"].take(), stream))
}

pub fn resume() {
    if dirs::state_dir().is_some_and(|p| p.join("ratspace-p2p/devices.json").exists())
        && store::Devices::load().is_ok_and(|d| !d.0.is_empty())
    {
        std::thread::spawn(|| {
            let _ = call(json!({"cmd":"devices"}));
        });
    }
}

pub fn paired(host: &str) -> Result<bool> {
    if !dirs::state_dir().is_some_and(|p| p.join("ratspace-p2p/devices.json").exists()) {
        return Ok(false);
    }
    Ok(store::Devices::load()?.0.contains_key(host))
}

pub fn connect(target: &ratspace_client::Target) -> Result<UnixStream> {
    Ok(call(json!({"cmd":"open","host":target.host,"session":target.session}))?.1)
}

pub fn manage(value: Value, json_output: bool) -> Result<()> {
    let result = call(value)?.0;
    if json_output {
        println!("{result}");
    } else if let Some(ticket) = result["invitation"].as_str() {
        let code = qrcode::QrCode::new(ticket).context("encode pairing QR code")?;
        println!(
            "{}",
            code.render::<qrcode::render::unicode::Dense1x2>()
                .dark_color(qrcode::render::unicode::Dense1x2::Light)
                .light_color(qrcode::render::unicode::Dense1x2::Dark)
                .build()
        );
        println!(
            "One use, expires in 5 minutes. Only share with a trusted device.\nratspace join {ticket}"
        );
    } else {
        println!("{}", result.as_str().unwrap_or("Done"));
    }
    Ok(())
}

/// Read locally paired identities without starting the network service.
pub fn devices() -> Result<Vec<(String, String)>> {
    let Some(state) = dirs::state_dir() else {
        return Ok(vec![]);
    };
    if !state.join("ratspace-p2p/devices.json").try_exists()? {
        return Ok(vec![]);
    }
    Ok(store::Devices::load()?
        .0
        .into_iter()
        .map(|(name, addr)| (name, addr.id.to_string()))
        .collect())
}
