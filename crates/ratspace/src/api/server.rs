//! Local socket transport. Workspace calls run on the compositor loop.
mod session;
mod subscription;
pub(crate) use subscription::Subscriber;

use super::{MAX_REQUEST, REQUEST_TIMEOUT, Request, Response};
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
    Request,
    Subscribe(Subscriber),
    Switch(UnixStream),
    Reload(Box<crate::Config>),
    Checkpoint(mpsc::SyncSender<Result<()>>),
}

pub(crate) fn start<D: 'static>(
    event_loop: &EventLoop<'static, D>,
    path: &Path,
    sender: channel::Sender<Dispatch>,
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
                        if let Err(error) = thread::Builder::new()
                            .name("ratspace-api-client".into())
                            .spawn(move || {
                                let _ = serve(stream, sender);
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

fn serve(stream: UnixStream, sender: channel::Sender<Dispatch>) -> Result<()> {
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let mut events = None;
    let mut stop = false;
    let mut delete = false;
    let response = match read_request(&stream) {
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
        Ok(request) => {
            stop = request.method == "session.stop";
            delete = request.method == "session.delete";
            dispatch(request, &sender, &mut events)?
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
    events: &mut Option<subscription::Events>,
) -> Result<Response> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut checkpoint = None;
    let delete = request.method == "session.delete";
    let transport = match request.method.as_str() {
        "session.save" | "session.stop" | "session.delete" => {
            let (reply, result) = mpsc::sync_channel(1);
            checkpoint = Some(result);
            Transport::Checkpoint(reply)
        }
        "events.subscribe" => {
            let (subscriber, receiver) = subscription::channel()?;
            *events = Some(receiver);
            Transport::Subscribe(subscriber)
        }
        // Read the host's XDG config off the compositor thread. The caller
        // can request a reload but cannot supply a path or remote settings.
        "config.reload" => match crate::Config::load() {
            Ok(config) => Transport::Reload(Box::new(config)),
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
