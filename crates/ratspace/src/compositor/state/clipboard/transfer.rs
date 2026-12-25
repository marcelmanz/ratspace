//! Run clipboard I/O off the compositor thread. A client can take time to
//! respond and may itself need the Wayland event loop to make progress.
use super::{Message, PaneId};
use copypasta::ClipboardProvider;
use smithay::reexports::{
    calloop::channel,
    rustix::{
        event::{PollFd, PollFlags, poll},
        fs::{OFlags, fcntl_getfl, fcntl_setfl},
    },
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::{
        Arc,
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(2);

pub(super) enum Input {
    Host,
    Client(UnixStream),
    Text(Arc<str>),
}

pub(super) enum Destination {
    Host,
    Client(OwnedFd),
    Terminal(PaneId),
}

enum Job {
    Install(Box<dyn ClipboardProvider>),
    Transfer(Input, Destination),
}

pub(super) struct Worker {
    jobs: Option<SyncSender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(super) fn new(sender: channel::Sender<Message>) -> io::Result<Self> {
        let (jobs, receiver) = mpsc::sync_channel(16);
        let thread = thread::Builder::new()
            .name("ratspace-clipboard".into())
            .spawn(move || {
                let mut host: Option<Box<dyn ClipboardProvider>> = None;
                for job in receiver {
                    let (input, destination) = match job {
                        Job::Install(provider) => {
                            host = Some(provider);
                            continue;
                        }
                        Job::Transfer(input, destination) => (input, destination),
                    };
                    let text = match input {
                        Input::Host => host.as_mut().and_then(|host| host.get_contents().ok()),
                        Input::Client(reader) => read_client(reader).ok(),
                        Input::Text(text) => {
                            if let Destination::Client(fd) = destination {
                                let _ = write_client(fd, text.as_bytes());
                                continue;
                            }
                            Some(text.to_string())
                        }
                    };
                    let Some(text) = text.filter(|text| text.len() <= MAX_BYTES) else {
                        continue;
                    };
                    match destination {
                        Destination::Host => {
                            if let Some(host) = host.as_mut() {
                                let _ = host.set_contents(text);
                            }
                        }
                        Destination::Terminal(id) => {
                            let _ = sender.send(Message::Paste(id, text));
                        }
                        Destination::Client(fd) => {
                            let _ = write_client(fd, text.as_bytes());
                        }
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    pub(super) fn install(&self, provider: Box<dyn ClipboardProvider>) {
        let _ = self.jobs.as_ref().unwrap().try_send(Job::Install(provider));
    }

    pub(super) fn transfer(&self, input: Input, destination: Destination) {
        let _ = self
            .jobs
            .as_ref()
            .unwrap()
            .try_send(Job::Transfer(input, destination));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn read_client(mut reader: UnixStream) -> io::Result<String> {
    let deadline = Instant::now() + TIMEOUT;
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    loop {
        reader.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > MAX_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(super) fn write_client(fd: OwnedFd, mut data: &[u8]) -> io::Result<()> {
    fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
    let mut file = File::from(fd);
    let deadline = Instant::now() + TIMEOUT;
    while !data.is_empty() {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match file.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let timeout = deadline
                    .saturating_duration_since(Instant::now())
                    .try_into()
                    .unwrap();
                poll(&mut [PollFd::new(&file, PollFlags::OUT)], Some(&timeout))?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_transfer_preserves_unicode_across_chunks() {
        let text = "a鼠🌌".repeat(100_000);
        let source = text.clone();
        let (reader, writer) = UnixStream::pair().unwrap();
        let send = thread::spawn(move || write_client(writer.into(), source.as_bytes()));
        assert_eq!(read_client(reader).unwrap(), text);
        send.join().unwrap().unwrap();
    }
}
