use super::{
    channels,
    store::{self, Device, Devices},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Connection, presets},
};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{Semaphore, broadcast},
    time::timeout,
};
const ALPN: &[u8] = b"ratspace/workspace/1";
const WAIT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy)]
enum Revoked {
    Device(EndpointId),
    Port(EndpointId, u16),
}

struct State {
    endpoint: Endpoint,
    devices: Mutex<Devices>,
    invite: Mutex<Option<(Instant, String)>>,
    revoked: broadcast::Sender<Revoked>,
    grants: Mutex<std::collections::HashSet<(EndpointId, u16)>>,
}

impl State {
    fn here(&self) -> Device {
        Device::here(self.endpoint.addr())
    }

    fn trusted(&self, id: EndpointId) -> bool {
        self.devices.lock().unwrap().0.values().any(|a| a.id == id)
    }
}

pub(super) async fn serve() -> Result<()> {
    let dir = store::directory(true)?;
    let guard = fs::File::create(dir.join("service.lock"))?;
    guard.try_lock().context("P2P service already running")?;
    let socket = dir.join("control.sock");
    if socket.try_exists()? {
        fs::remove_file(&socket)?
    }
    let endpoint = if std::env::var_os("RATSPACE_P2P_DIRECT_ONLY").is_some() {
        Endpoint::builder(presets::Minimal)
    } else {
        Endpoint::builder(presets::N0)
    }
    .secret_key(store::identity()?)
    .alpns(vec![ALPN.to_vec()])
    .bind()
    .await?;
    let state = Arc::new(State {
        endpoint,
        devices: Mutex::new(Devices::load()?),
        invite: Mutex::new(None),
        revoked: broadcast::channel(32).0,
        grants: Mutex::default(),
    });
    let listener = UnixListener::bind(socket)?;
    let limit = Arc::new(Semaphore::new(64));
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(300)) => {
                if state.devices.lock().unwrap().0.is_empty() { break; }
            }
            local = listener.accept() => {
                let (socket, _) = local?;
                let state = state.clone();
                tokio::spawn(async move {
                    let _ = handle_local(socket, &state).await;
                });
            }
            incoming = state.endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                let Ok(permit) = limit.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                let state = state.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Ok(Ok(conn)) = timeout(WAIT, async { incoming.await }).await {
                        let _ = incoming_request(&state, &conn).await;
                    }
                });
            }
        }
    }
    Ok(())
}

async fn handle_local(mut socket: UnixStream, state: &State) -> Result<()> {
    let (result, bridge) =
        match timeout(Duration::from_secs(20), local_request(&mut socket, state)).await {
            Ok(Ok(response)) => response,
            error => {
                let msg = match error {
                    Ok(Err(e)) => e.to_string(),
                    _ => "P2P request timed out".into(),
                };
                return send(&mut socket, &json!({"error":msg})).await;
            }
        };
    send(&mut socket, &json!({"ok":result})).await?;
    if let Some(Bridge { conn, tx, rx }) = bridge {
        if result == "tcp" {
            authorized(state, &conn, None, tunnel(socket, tx, rx)).await?;
        } else {
            authorized(state, &conn, None, channels::receive(socket, &conn, tx, rx)).await?;
        }
    }
    Ok(())
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= 65536, "message too large");
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn read(stream: &mut (impl AsyncRead + Unpin)) -> Result<Value> {
    let n = stream.read_u32().await? as usize;
    ensure!(n <= 65536, "invalid P2P message");
    let mut bytes = vec![0; n];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn authorized(
    state: &State,
    conn: &Connection,
    granted_port: Option<u16>,
    work: impl Future<Output = Result<()>>,
) -> Result<()> {
    let mut revoked = state.revoked.subscribe();
    let id = conn.remote_id();
    ensure!(state.trusted(id), "device not paired");
    if let Some(port) = granted_port {
        ensure!(
            state.grants.lock().unwrap().contains(&(id, port)),
            "port no longer granted"
        );
    }
    tokio::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => return result,
            _ = conn.closed() => return Ok(()),
            result = revoked.recv() => {
                let stop = match result {
                    Ok(Revoked::Device(peer)) => peer == id,
                    Ok(Revoked::Port(peer, port)) => peer == id && granted_port == Some(port),
                    Err(_) => true,
                };
                if stop {
                    conn.close(0u32.into(), b"revoked");
                    return Ok(());
                }
            }
        }
    }
}

struct Bridge {
    conn: Connection,
    tx: iroh::endpoint::SendStream,
    rx: iroh::endpoint::RecvStream,
}

async fn local_request(socket: &mut UnixStream, state: &State) -> Result<(Value, Option<Bridge>)> {
    let req = read(socket).await?;
    let devices = || state.devices.lock().unwrap();
    let host = req["host"].as_str().unwrap_or_default();
    let cmd = req["cmd"].as_str().unwrap_or_default();
    let value = match cmd {
        "pair" => {
            let _ = timeout(Duration::from_secs(2), state.endpoint.online()).await;
            let device = state.here();
            device.validate(state.endpoint.id())?;
            let token = iroh::SecretKey::generate().public().to_string();
            let ticket = B64.encode(serde_json::to_vec(&(device, &token))?);
            *state.invite.lock().unwrap() = Some((Instant::now(), token));
            json!({"invitation":format!("rs1-{ticket}")})
        }
        "devices" => Value::Array(
            devices()
                .0
                .iter()
                .map(|(name, addr)| json!({"name":name,"id":addr.id.to_string()}))
                .collect(),
        ),
        "revoke" => {
            let id = devices().revoke(host)?;
            state.grants.lock().unwrap().retain(|(d, _)| *d != id);
            let _ = state.revoked.send(Revoked::Device(id));
            json!(format!("Revoked {host}"))
        }
        "allow" => {
            let port = serde_json::from_value::<u16>(req["port"].clone())?;
            ensure!(port != 0, "invalid port");
            let id = devices().0.get(host).context("unknown device")?.id;
            if req["remove"] == true {
                state.grants.lock().unwrap().remove(&(id, port));
                let _ = state.revoked.send(Revoked::Port(id, port));
                json!("Port access removed")
            } else {
                state.grants.lock().unwrap().insert((id, port));
                json!("Port access granted")
            }
        }
        "join" | "open" | "sessions" | "tcp" => {
            let (device, request) = if cmd == "join" {
                let ticket = req["ticket"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("rs1-"))
                    .context("invalid invitation")?;
                let (device, token): (Device, String) =
                    serde_json::from_slice(&B64.decode(ticket)?)?;
                device.validate(device.addr.id)?;
                ensure!(
                    device.addr.id != state.endpoint.id(),
                    "cannot pair with this device"
                );
                ensure!(
                    devices()
                        .0
                        .get(&device.name)
                        .is_none_or(|a| a.id == device.addr.id),
                    "device name already in use"
                );
                (
                    device,
                    json!({"cmd":"join","token":token,"device":state.here()}),
                )
            } else {
                let addr = devices().0.get(host).context("device not paired")?.clone();
                (
                    Device {
                        name: host.into(),
                        addr,
                    },
                    req.clone(),
                )
            };
            let conn = state
                .endpoint
                .connect(device.addr.clone(), ALPN)
                .await
                .context("could not connect to peer")?;
            let (mut tx, mut rx) = conn.open_bi().await?;
            send(&mut tx, &request).await?;
            let reply = read(&mut rx).await.context(if cmd == "join" {
                "P2P invitation expired or was rejected"
            } else {
                "the peer closed the connection before replying"
            })?;
            if reply["error"] == "not_paired" {
                bail!("{host} no longer trusts this device. Pair the devices again to use P2P.");
            }
            ensure!(reply["ok"] == true, "P2P request refused");
            match cmd {
                "join" => {
                    let name = device.name.clone();
                    devices().add(device)?;
                    json!(format!("Paired with {name}"))
                }
                "sessions" => reply["sessions"].clone(),
                _ => return Ok((json!(cmd), Some(Bridge { conn, tx, rx }))),
            }
        }
        _ => bail!("unknown P2P request"),
    };
    Ok((value, None))
}

async fn incoming_request(state: &State, conn: &Connection) -> Result<()> {
    let (mut tx, mut rx) = timeout(WAIT, conn.accept_bi()).await??;
    let req = timeout(WAIT, read(&mut rx)).await??;
    let id = conn.remote_id();
    let mut reply = json!({"ok":true});
    match req["cmd"].as_str() {
        Some("join") => {
            let device: Device = serde_json::from_value(req["device"].clone())?;
            device.validate(id)?;
            let mut invite = state.invite.lock().unwrap();
            let (created, token) = invite.as_ref().context("no invitation")?;
            ensure!(
                created.elapsed() < Duration::from_secs(300)
                    && req["token"].as_str() == Some(token.as_str()),
                "invitation expired"
            );
            state.devices.lock().unwrap().add(device)?;
            *invite = None;
        }
        Some("sessions") if state.trusted(id) => {
            reply["sessions"] = tokio::task::spawn_blocking(|| {
                crate::session::list().map(|sessions| {
                    Value::Array(sessions.into_iter().map(|s| json!(s.name)).collect())
                })
            })
            .await??;
        }
        Some("tcp") if state.trusted(id) => {
            let port = serde_json::from_value::<u16>(req["port"].clone())?;
            ensure!(
                state.grants.lock().unwrap().contains(&(id, port)),
                "port not granted"
            );
            let socket = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
            send(&mut tx, &reply).await?;
            return authorized(state, conn, Some(port), tunnel(socket, tx, rx)).await;
        }
        Some("open") if state.trusted(id) => {
            let name = req["session"]
                .as_str()
                .context("missing session")?
                .parse()
                .map_err(anyhow::Error::msg)?;
            let socket = tokio::task::spawn_blocking(move || {
                let info = crate::session::Host {
                    name: Some(name),
                    ..Default::default()
                }
                .launch()?;
                ratspace_client::local(&info.socket)
            })
            .await??;
            socket.set_nonblocking(true)?;
            send(&mut tx, &reply).await?;
            return authorized(
                state,
                conn,
                None,
                channels::publish(UnixStream::from_std(socket)?, conn, tx, rx),
            )
            .await;
        }
        Some("open" | "sessions" | "tcp") => {
            reply = json!({"ok":false,"error":"not_paired"});
        }
        _ => bail!("untrusted request"),
    }
    send(&mut tx, &reply).await?;
    tx.finish()?;
    let _ = timeout(WAIT, tx.stopped()).await;
    Ok(())
}

async fn tunnel(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    mut tx: iroh::endpoint::SendStream,
    mut rx: iroh::endpoint::RecvStream,
) -> Result<()> {
    let (mut reader, mut writer) = tokio::io::split(socket);
    tokio::try_join!(
        async {
            tokio::io::copy(&mut reader, &mut tx).await?;
            tx.shutdown().await
        },
        async {
            tokio::io::copy(&mut rx, &mut writer).await?;
            writer.shutdown().await
        }
    )?;
    Ok(())
}
