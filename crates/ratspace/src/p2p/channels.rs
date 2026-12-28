//! Input and the handshake use the original bidirectional stream. Three
//! independent ordered streams carry terminal/control, component and app
//! frames. The host allows one outstanding update per pane across all lanes.
use anyhow::{Context, Result, ensure};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use ratspace_protocol::{Kind, MAX_FRAME, Packet, model::Workspace};
use std::io::Cursor;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::mpsc,
};

async fn frame(source: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let mut h = [0; 17];
    source.read_exact(&mut h).await?;
    let size = u32::from_le_bytes(h[9..13].try_into().unwrap()) as usize;
    ensure!(size <= MAX_FRAME, "oversize P2P frame");
    let mut bytes = Vec::with_capacity(size + 17);
    bytes.extend_from_slice(&h);
    bytes.resize(17 + size, 0);
    source.read_exact(&mut bytes[17..]).await?;
    Ok(bytes)
}

pub(super) async fn publish(
    socket: UnixStream,
    conn: &Connection,
    mut tx: SendStream,
    mut rx: RecvStream,
) -> Result<()> {
    let (mut output, mut input) = socket.into_split();
    let mut header = [0; 10];
    output.read_exact(&mut header).await?;
    tx.write_all(&header).await?;
    let outgoing = async {
        let mut lanes = Vec::new();
        let mut tasks = tokio::task::JoinSet::new();
        for priority in [2, 1, 0] {
            let mut channel = conn.open_uni().await?;
            channel.set_priority(priority)?;
            let (sender, mut frames) = mpsc::channel::<Vec<u8>>(2);
            tasks.spawn(async move {
                while let Some(bytes) = frames.recv().await {
                    if channel.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
            });
            lanes.push(sender);
        }
        let mut workspace = None;
        loop {
            let data = frame(&mut output).await?;
            let mut lane = 0;
            if data[0] == Kind::Workspace as u8 {
                let packet = Packet::read(&mut Cursor::new(&data))?;
                workspace = Some(serde_json::from_slice::<Workspace>(&packet.bytes)?);
            } else if data[0] == Kind::Grid as u8 {
                let id = u64::from_le_bytes(data[1..9].try_into().unwrap());
                if let Some(pane) = workspace
                    .as_ref()
                    .and_then(|w| w.panes.iter().find(|p| p.id == id))
                {
                    lane = if pane.graphical {
                        2
                    } else if pane.component.is_some() {
                        1
                    } else {
                        0
                    };
                }
            }
            lanes[lane].send(data).await.context("peer stream ended")?;
        }
    };
    tokio::select! {r=outgoing=>r,r=tokio::io::copy(&mut rx,&mut input)=>{r?;Ok(())}}
}

pub(super) async fn receive(
    socket: UnixStream,
    conn: &Connection,
    mut tx: SendStream,
    mut rx: RecvStream,
) -> Result<()> {
    let (mut input, mut output) = socket.into_split();
    let mut header = [0; 10];
    rx.read_exact(&mut header).await?;
    output.write_all(&header).await?;
    let incoming = async {
        let mut tasks = tokio::task::JoinSet::new();
        let (send, mut frames) = mpsc::channel(3);
        // A stream is first visible when its first packet arrives.
        for _ in 0..3 {
            let conn = conn.clone();
            let send = send.clone();
            tasks.spawn(async move {
                let mut stream = conn.accept_uni().await?;
                loop {
                    let bytes = frame(&mut stream).await?;
                    if send.send(bytes).await.is_err() {
                        break;
                    }
                }
                Ok::<_, anyhow::Error>(())
            });
        }
        drop(send);
        loop {
            tokio::select! {
                _=tasks.join_next()=>return Ok(()),
                data=frames.recv()=>output.write_all(&data.context("peer stream ended")?).await?,
            }
        }
    };
    tokio::select! {r=incoming=>r,r=tokio::io::copy(&mut input,&mut tx)=>{r?;Ok(())}}
}
