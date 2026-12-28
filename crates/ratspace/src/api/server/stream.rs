//! Local host side of an authenticated session bridge. Encoding, compression
//! and socket waits never run on the Wayland event loop.
use super::Dispatch;
use anyhow::{Context, Result, ensure};
use ratatui::{buffer::Buffer, layout::Rect};
use ratspace_component::protocol::{self, Encoder, Image};
use ratspace_protocol::{self as wire, Kind, Packet, Subscription, model::Workspace};
use rustc_hash::FxHashMap;
use smithay::reexports::calloop::channel::Sender;
use std::{
    io::BufWriter,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub(crate) enum Sample {
    Workspace(Workspace),
    Component(wire::model::ComponentReply),
    Clipboard(std::sync::Arc<str>),
    Port(u64, std::sync::Arc<ratspace_component::ports::Message>),
    Notice(crate::notifications::remote::Notice),
    Cells(u64, Buffer, Option<Image>),
    Picture(u64, image::RgbaImage, u16, u16),
}

pub(crate) struct Command {
    pub id: u64,
    pub message: Message,
    pub done: Option<mpsc::SyncSender<()>>,
}

pub(crate) enum Message {
    Open(mpsc::SyncSender<Sample>, u32),
    Subscribe(Subscription),
    Ack(u64),
    Action(u64, String),
    Component(u64, wire::model::ComponentRequest),
    Notice(crate::notifications::remote::Response),
    Input(u64, crossterm::event::Event),
    Watch(u64, Vec<String>),
    Deliver(u64, ratspace_component::ports::Update),
    Close(u64),
    Clipboard(serde_json::Value),
    End,
}

type DispatchSender = Sender<Dispatch>;

fn dispatch(tx: &DispatchSender, id: u64, message: Message) -> Result<()> {
    // One outstanding input per reader bounds the otherwise unbounded calloop queue.
    let (done, wait) = mpsc::sync_channel(1);
    tx.send(Dispatch::Stream(Command {
        id,
        message,
        done: Some(done),
    }))
    .map_err(|_| anyhow::anyhow!("session ended"))?;
    wait.recv_timeout(Duration::from_secs(5))?;
    Ok(())
}

pub(super) fn serve(mut socket: UnixStream, tx: DispatchSender) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    wire::hello(&mut socket, wire::CAPABILITIES)?;
    let caps = wire::negotiate(&mut socket, wire::CAPABILITIES)?;
    socket.set_read_timeout(None)?;
    let (samples, rx) = mpsc::sync_channel(64);
    let reader = socket.try_clone()?;
    let events = tx.clone();
    dispatch(&tx, id, Message::Open(samples, caps))?;
    let worker = thread::Builder::new()
        .name("session-reader".into())
        .spawn(move || {
            let _ = read(reader, &events, id);
            let _ = events.send(Dispatch::Stream(Command {
                id,
                message: Message::End,
                done: None,
            }));
        })?;
    let result = write(&socket, rx, &tx, id);
    let _ = socket.shutdown(Shutdown::Both);
    let _ = worker.join();
    result
}

fn read(mut socket: UnixStream, tx: &DispatchSender, id: u64) -> Result<()> {
    loop {
        let packet = Packet::read(&mut socket)?;
        let p = packet.pane;
        let msg = match packet.kind {
            Kind::Input => Message::Input(p, serde_json::from_slice(&packet.bytes)?),
            Kind::Subscribe => {
                let s: Subscription = serde_json::from_slice(&packet.bytes)?;
                ensure!(s.panes.len() <= 128, "too many panes");
                Message::Subscribe(s)
            }
            Kind::Notice if packet.bytes.len() <= 256 => {
                Message::Notice(serde_json::from_slice(&packet.bytes)?)
            }
            Kind::Component => Message::Component(p, serde_json::from_slice(&packet.bytes)?),
            Kind::Action => Message::Action(p, serde_json::from_slice(&packet.bytes)?),
            Kind::Ack => Message::Ack(p),
            Kind::Port if packet.bytes.len() <= 16384 => {
                if packet.bytes.starts_with(b"[") {
                    Message::Watch(p, serde_json::from_slice(&packet.bytes)?)
                } else {
                    Message::Deliver(p, serde_json::from_slice(&packet.bytes)?)
                }
            }
            Kind::Clipboard => Message::Clipboard(serde_json::from_slice(&packet.bytes)?),
            Kind::Close => Message::Close(p),
            _ => anyhow::bail!("unexpected viewer message"),
        };
        dispatch(tx, id, msg)?;
    }
}

fn picture(img: image::RgbaImage, w: u16, h: u16) -> (Buffer, Image) {
    let scale = (f64::from(w.clamp(1, 1600)) / img.width() as f64)
        .min(f64::from(h.clamp(1, 960)) / img.height() as f64)
        .min(1.);
    let width = (img.width() as f64 * scale).round().max(1.) as u16;
    let height = (img.height() as f64 * scale).round().max(1.) as u16;
    let pixels = if img.dimensions() == (width.into(), height.into()) {
        img
    } else {
        image::imageops::resize(
            &img,
            width.into(),
            height.into(),
            image::imageops::FilterType::Nearest,
        )
    };
    let area = Rect::new(0, 0, width.div_ceil(10), height.div_ceil(20));
    (
        Buffer::empty(area),
        Image {
            area,
            width,
            height,
            pixels: pixels.into_raw().into(),
        },
    )
}

fn write(
    socket: &UnixStream,
    rx: mpsc::Receiver<Sample>,
    tx: &DispatchSender,
    id: u64,
) -> Result<()> {
    let mut out = BufWriter::new(socket);
    let mut grids: FxHashMap<u64, Encoder> = FxHashMap::default();
    for sample in rx {
        let (pane, mut grid, image) = match sample {
            Sample::Port(n, data) => {
                Packet::new(Kind::Port, n, serde_json::to_vec(&data)?).write(&mut out)?;
                continue;
            }
            Sample::Component(data) => {
                Packet::new(Kind::Component, 0, serde_json::to_vec(&data)?).write(&mut out)?;
                continue;
            }
            Sample::Notice(data) => {
                Packet::new(Kind::Notice, 0, serde_json::to_vec(&data)?).write(&mut out)?;
                continue;
            }
            Sample::Clipboard(text) => {
                Packet::new(Kind::Clipboard, 0, serde_json::to_vec(&text)?).write(&mut out)?;
                continue;
            }
            Sample::Workspace(meta) => {
                grids.retain(|p, _| meta.panes.iter().any(|e| e.id == *p));
                Packet::new(Kind::Workspace, 0, serde_json::to_vec(&meta)?).write(&mut out)?;
                continue;
            }
            Sample::Cells(p, g, i) => (p, g, i),
            Sample::Picture(p, img, w, h) => {
                let (g, i) = picture(img, w, h);
                (p, g, Some(i))
            }
        };
        if let Some(i) = image {
            protocol::draw_image(i)
        }
        let mut bytes = vec![];
        grids
            .entry(pane)
            .or_default()
            .send(&mut bytes, &mut grid)
            .context("encode pane cells")?;
        if bytes.is_empty() {
            dispatch(tx, id, Message::Ack(pane))?
        } else {
            Packet::new(Kind::Grid, pane, bytes).write(&mut out)?;
        }
    }
    Ok(())
}
