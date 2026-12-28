//! xdg-desktop-portal-wlr runs the picker before it creates a PipeWire node.
//! Never change the portal selection of a desktop hosting a nested viewer.
use anyhow::{Context, Result, ensure};
use std::{
    env,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::Duration,
};

// The helper inherits the portal's Wayland socket. Resolve the matching private
// session socket, never the default or most recently opened session.
pub(crate) fn choose() -> Result<()> {
    let display = PathBuf::from(env::var_os("WAYLAND_DISPLAY").context("missing display")?);
    let nonce = display
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("wl-"))
        .context("not a Ratspace session")?;
    ensure!(
        display.is_absolute() && !nonce.is_empty(),
        "invalid display"
    );
    let mut stream = UnixStream::connect(display.with_file_name(format!("api-{nonce}")))?;
    stream.set_read_timeout(Some(Duration::from_secs(90)))?;
    writeln!(
        stream,
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"portal.pick","params":{}})
    )?;
    let mut answer = [0];
    if stream.read(&mut answer)? == 1 && answer == [1] {
        println!("Monitor: {}", env!("CARGO_PKG_NAME"));
    }
    Ok(())
}
