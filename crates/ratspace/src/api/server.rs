//! Local socket transport. Workspace calls run on the compositor loop.
mod clipboard;
mod paste;
pub(crate) mod stream;
pub(crate) use paste::Paste;
mod screenshot;
pub(crate) use screenshot::{Frame, save_capture};
mod session;
mod subscription;
pub(crate) use subscription::Subscriber;

use super::{MAX_REQUEST, REQUEST_TIMEOUT, Request, Response};
use crate::clipboard_history::SharedHistory;
use anyhow::{Context, Result};
use serde_json::Value;
use smithay::reexports::calloop::{
    EventLoop, Interest, Mode, PostAction, channel, generic::Generic,
};
use std::{
    fs::{self, Permissions},
    io::{BufWriter, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

const MAX_CONNECTIONS: usize = 16;

pub(crate) enum Dispatch {
    PickSource(i32, UnixStream),
    Profiles(crate::session::profiles::Profiles),
    Remote(
        String,
        mpsc::SyncSender<Option<Arc<ratspace_client::model::Workspace>>>,
    ),
    Import(Box<crate::session::remote::Event>),
    Stream(stream::Command),
    Call(Message),
    Stop,
}

pub(crate) struct Message {
    pub request: Request,
    pub deadline: Instant,
    pub reply: mpsc::SyncSender<Response>,
    pub transport: Transport,
}

pub(crate) enum Transport {
    Import(
        Option<Box<crate::session::remote::Opened>>,
        channel::Sender<Dispatch>,
    ),
    Request,
    Paste(Paste),
    Copy(Arc<str>),
    Capture(CaptureReply),
    Subscribe(Subscriber),
    Switch(UnixStream),
    Notifications(crate::config::NotificationConfig),
    Reload(Box<crate::compositor::state::Reload>),
    Checkpoint(mpsc::SyncSender<Result<()>>),
}

pub(crate) fn start<D: 'static>(
    event_loop: &EventLoop<'static, D>,
    path: &Path,
    sender: channel::Sender<Dispatch>,
    history: SharedHistory,
) -> Result<()> {
    let listener = UnixListener::bind(path).context("bind API socket")?;
    fs::set_permissions(path, Permissions::from_mode(0o600)).context("protect API socket")?;
    listener.set_nonblocking(true)?;
    // Each worker holds one reference for the lifetime of its connection.
    let clients = Arc::new(());
    event_loop
        .handle()
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, _| {
                match listener.accept() {
                    Ok((stream, _)) if Arc::strong_count(&clients) <= MAX_CONNECTIONS => {
                        let client = clients.clone();
                        let sender = sender.clone();
                        let history = history.clone();
                        if let Err(error) = thread::Builder::new()
                            .name("ratspace-api-client".into())
                            .spawn(move || {
                                let _ = serve(stream, sender, &history);
                                drop(client);
                            })
                        {
                            eprintln!("ratspace: start API worker: {error}");
                        }
                    }
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) => eprintln!("ratspace: accept API connection: {error}"),
                }
                Ok(PostAction::Continue)
            },
        )
        .context("register API socket")?;
    Ok(())
}

/// Limit the entire frame, even when a client trickles bytes into the socket.
fn read_request(mut stream: &UnixStream) -> Result<Request, Response> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut line = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout = || Response::error(Value::Null, -32000, "request timed out");
        if remaining.is_zero() {
            return Err(timeout());
        }
        let read_error = || Response::error(Value::Null, -32000, "failed to read request");
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|_| read_error())?;
        let n = match stream.read(&mut buffer) {
            Ok(n) => n,
            Err(error) => match error.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                    return Err(timeout());
                }
                _ => return Err(read_error()),
            },
        };
        if n == 0 {
            return Err(Response::error(Value::Null, -32700, "incomplete request"));
        }
        let end = buffer[..n].iter().position(|byte| *byte == b'\n');
        let chunk = &buffer[..end.map_or(n, |i| i + 1)];
        if line.len() + chunk.len() > MAX_REQUEST {
            return Err(Response::error(Value::Null, -32600, "request too large"));
        }
        line.extend_from_slice(chunk);
        if end.is_some() {
            break;
        }
    }

    // Serde also accepts positional arrays for structs. Never dispatch one as a call.
    if line.trim_ascii_start().starts_with(b"[") {
        return Err(Response::error(
            Value::Null,
            -32600,
            "expected a request object",
        ));
    }
    let request: Request = serde_json::from_slice(&line).map_err(|error| {
        if error.is_data() {
            Response::error(Value::Null, -32600, "invalid request")
        } else {
            Response::error(Value::Null, -32700, "invalid JSON")
        }
    })?;
    if !(request.id.is_null() || request.id.is_string() || request.id.is_number()) {
        return Err(Response::error(Value::Null, -32600, "invalid request id"));
    }
    if request.jsonrpc != "2.0" {
        return Err(Response::error(request.id, -32600, "expected JSON-RPC 2.0"));
    }
    if !(request.params.is_null() || request.params.is_object()) {
        return Err(Response::error(
            request.id,
            -32602,
            "expected object params",
        ));
    }
    Ok(request)
}

fn write_response(writer: &mut impl Write, response: &Response) -> Result<()> {
    serde_json::to_writer(&mut *writer, response)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

fn serve(
    stream: UnixStream,
    sender: channel::Sender<Dispatch>,
    history: &SharedHistory,
) -> Result<()> {
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let mut events = None;
    let mut stop = false;
    let mut delete = false;
    let response = match read_request(&stream) {
        Ok(request) if request.method == "session.stream" => return stream::serve(stream, sender),
        Ok(request) if request.method == "portal.pick" => {
            // The chooser is exec'd by the portal. Derive its parent from
            // socket credentials, never from a caller-supplied process ID.
            let peer = rustix::net::sockopt::socket_peercred(&stream)?.pid;
            let status = fs::read_to_string(format!("/proc/{peer}/status"))?;
            let pid = status
                .lines()
                .find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<i32>().ok())
                .filter(|n| *n > 1)
                .context("invalid portal peer")?;
            stream.set_nonblocking(true)?;
            let _ = sender.send(Dispatch::PickSource(pid, stream));
            return Ok(());
        }
        Ok(request)
            if matches!(
                request.method.as_str(),
                "session.list"
                    | "session.create"
                    | "session.open"
                    | "session.saved"
                    | "session.forget"
            ) =>
        {
            session::handle(request)
        }
        Ok(request)
            if matches!(
                request.method.as_str(),
                "clipboard.list" | "clipboard.delete"
            ) =>
        {
            clipboard::handle(request, history)
        }
        Ok(request) => {
            stop = request.method == "session.stop";
            delete = request.method == "session.delete";
            dispatch(request, &sender, history, &mut events)?
        }
        Err(response) => response,
    };
    let mut writer = BufWriter::new(&stream);
    let sent = write_response(&mut writer, &response);
    // A normal stop requires an acknowledgement. Once deletion has committed,
    // the host must exit even if the requesting picker has disconnected.
    if response.error.is_none() && (delete || (stop && sent.is_ok())) {
        let _ = sender.send(Dispatch::Stop);
    }
    sent?;
    if response.error.is_none()
        && let Some(events) = events
    {
        events.forward(&stream, writer)?;
    }
    Ok(())
}

fn wait_for_reply<T>(rx: mpsc::Receiver<T>, deadline: Option<Instant>) -> Option<T> {
    match deadline {
        Some(end) => rx
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .ok(),
        None => rx.recv().ok(),
    }
}

fn dispatch(
    request: Request,
    sender: &channel::Sender<Dispatch>,
    history: &SharedHistory,
    events: &mut Option<subscription::Events>,
) -> Result<Response> {
    let deadline = Instant::now()
        + if matches!(
            request.method.as_str(),
            "workspace.import" | "workspace.browse"
        ) {
            std::time::Duration::from_secs(29)
        } else {
            REQUEST_TIMEOUT
        };
    let mut checkpoint = None;
    let mut capture = None;
    let mut history_entries = None;
    let delete = request.method == "session.delete";
    let transport = match request.method.as_str() {
        "workspace.import" | "workspace.browse" => {
            use crate::session::remote::{Opened, selection};
            let key = request.params["target"].as_str().unwrap_or_default();
            let (reply, rx) = mpsc::sync_channel(1);
            sender
                .send(Dispatch::Remote(key.to_owned(), reply))
                .map_err(|_| anyhow::anyhow!("compositor unavailable"))?;
            let cached = wait_for_reply(rx, Some(deadline)).context("remote lookup timed out")?;
            // A tree refresh must never redial a workspace just disconnected elsewhere.
            if cached.is_none()
                && request.method == "workspace.browse"
                && request.params["cached"] == true
            {
                return Ok(Response::error(
                    request.id,
                    -32000,
                    "Workspace disconnected",
                ));
            }
            // Only dial on this worker, and only for the first import.
            let opened = if cached.is_none() {
                match Opened::new(key) {
                    Ok(open) => Some(Box::new(open)),
                    Err(e) => return Ok(Response::error(request.id, -32000, format!("{e:#}"))),
                }
            } else {
                None
            };
            if request.method == "workspace.browse" {
                let meta = cached
                    .as_deref()
                    .or_else(|| opened.as_ref().map(|o| &o.meta))
                    .context("remote unavailable")?;
                return Ok(Response::success(request.id, selection::catalog(meta)));
            }
            Transport::Import(opened, sender.clone())
        }
        "app.stage" => match Paste::prepare(&request.params) {
            Ok(paste) => Transport::Paste(paste),
            Err(error) => return Ok(Response::error(request.id, -32602, error.to_string())),
        },
        "clipboard.select" => match clipboard::text(&request, history) {
            Ok(text) => Transport::Copy(text),
            Err(error) => return Ok(Response::error(request.id, error.code, error.message)),
        },
        "pane.screenshot" | "app.capture" => {
            let (reply, result) = mpsc::sync_channel(1);
            capture = Some(result);
            Transport::Capture(reply)
        }
        "session.save" | "session.stop" | "session.delete" => {
            let (reply, result) = mpsc::sync_channel(1);
            checkpoint = Some(result);
            Transport::Checkpoint(reply)
        }
        "events.subscribe" | "component.watch" | "approval.request" => {
            let (subscriber, receiver) =
                subscription::channel(request.method == "component.watch")?;
            *events = Some(receiver);
            Transport::Subscribe(subscriber)
        }
        "notification.configure" => {
            let settings: crate::config::NotificationConfig =
                match serde_json::from_value(request.params.clone()) {
                    Ok(settings) => settings,
                    Err(error) => {
                        return Ok(Response::error(request.id, -32602, error.to_string()));
                    }
                };
            if let Err(error) = settings.save() {
                return Ok(Response::error(
                    request.id,
                    -32000,
                    format!("save notification settings: {error:#}"),
                ));
            }
            Transport::Notifications(settings)
        }
        // Read the host's XDG config off the compositor thread. The caller
        // can request a reload but cannot supply a path or remote settings.
        "config.reload" => match crate::compositor::state::Reload::load() {
            Ok(config) => {
                history_entries = Some(config.history_entries());
                Transport::Reload(Box::new(config))
            }
            Err(error) => return Ok(Response::error(request.id, -32000, format!("{error:#}"))),
        },
        "session.switch" => match session::connect(&request) {
            Ok(socket) => Transport::Switch(socket),
            Err(error) => return Ok(Response::error(request.id, error.code, error.message)),
        },
        _ => Transport::Request,
    };
    let (reply, receiver) = mpsc::sync_channel(1);
    sender
        .send(Dispatch::Call(Message {
            request,
            deadline,
            reply,
            transport,
        }))
        .map_err(|_| anyhow::anyhow!("compositor unavailable"))?;
    // The compositor rejects expired requests before dispatch. Once accepted,
    // a delete must finish even if the client drops its socket mid-request.
    let timeout = (!delete).then_some(deadline);
    let response = wait_for_reply(receiver, timeout).context("compositor did not respond")?;
    if response.error.is_none()
        && let Some(result) = capture
    {
        let image = wait_for_reply(result, timeout)
            .context("capture timed out")
            .and_then(|image| image);
        return Ok(match image.and_then(Frame::image).and_then(save_capture) {
            Ok(value) => Response::success(response.id, value),
            Err(error) => Response::error(response.id, -32000, format!("{error:#}")),
        });
    }
    if response.error.is_none()
        && let Some(max_entries) = history_entries
        && let Err(error) = clipboard::set_limit(history, max_entries)
    {
        return Ok(Response::error(response.id, error.code, error.message));
    }
    // Only the calling client waits for the durable write. A timeout or write
    // error must never turn a stop request into an unacknowledged shutdown.
    if response.error.is_none()
        && let Some(result) = checkpoint
    {
        match wait_for_reply(result, timeout) {
            Some(Ok(())) => (),
            Some(Err(e)) => return Ok(Response::error(response.id, -32000, e.to_string())),
            None => {
                return Ok(Response::error(
                    response.id,
                    -32000,
                    "checkpoint writer did not respond",
                ));
            }
        }
    }
    Ok(response)
}

pub(crate) type CaptureReply = mpsc::SyncSender<Result<Frame>>;
