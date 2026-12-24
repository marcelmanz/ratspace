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

fn serve(stream: UnixStream, sender: channel::Sender<Dispatch>) -> Result<()> {
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let mut events = None;
    let mut stop = false;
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
            dispatch(request, &sender, &mut events)?
        }
        Err(response) => response,
    };
    let mut writer = BufWriter::new(&stream);
    serde_json::to_writer(&mut writer, &response)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    // Only shut down after the compositor validated the target and the
    // acknowledgement reached the socket. Never race exit against the reply.
    if stop && response.error.is_none() {
        let _ = sender.send(Dispatch::Stop);
    }
    if response.error.is_none()
        && let Some(events) = events
    {
        events.forward(&stream, writer)?;
    }
    Ok(())
}

fn dispatch(
    request: Request,
    sender: &channel::Sender<Dispatch>,
    events: &mut Option<subscription::Events>,
) -> Result<Response> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut checkpoint = None;
    let transport = match request.method.as_str() {
        "session.save" | "session.stop" => {
            let (reply, result) = mpsc::sync_channel(1);
            checkpoint = Some(result);
            Transport::Checkpoint(reply)
        }
        "events.subscribe" => {
            let (subscriber, receiver) = subscription::channel()?;
            *events = Some(receiver);
            Transport::Subscribe(subscriber)
        }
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
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let response = receiver
        .recv_timeout(remaining())
        .context("compositor did not respond")?;
    // Only the calling client waits for the durable write. A timeout or write
    // error must never turn a stop request into an unacknowledged shutdown.
    if response.error.is_none()
        && let Some(result) = checkpoint
    {
        match result.recv_timeout(remaining()) {
            Ok(Ok(())) => (),
            Ok(Err(e)) => return Ok(Response::error(response.id, -32000, e.to_string())),
            Err(_) => {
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
