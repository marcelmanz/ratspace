//! Run clipboard I/O off the compositor thread. A client can take time to
//! respond and may itself need the Wayland event loop to make progress.
use super::{Message, PaneId};
use crate::clipboard_history::SharedHistory;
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
    Bytes(Arc<[u8]>),
}

pub(super) enum Destination {
    Host,
    Client(OwnedFd),
    Terminal(PaneId),
    Capture { export: bool, share: Option<u64> },
}

enum Job {
    Install(Box<dyn ClipboardProvider>),
    Transfer(Input, Destination),
}

pub(super) struct Worker {
    sender: channel::Sender<Message>,
    jobs: Option<SyncSender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(super) fn new(
        sender: channel::Sender<Message>,
        history: Option<SharedHistory>,
    ) -> io::Result<Self> {
        let (jobs, receiver) = mpsc::sync_channel(16);
        let messages = sender.clone();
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
                        Input::Bytes(bytes) => {
                            if let Destination::Client(fd) = destination {
                                let _ = write_client(fd, &bytes);
                            }
                            continue;
                        }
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
                        Destination::Capture { export, share } => {
                            if let Some(generation) = share {
                                let _ = messages
                                    .send(Message::Share(generation, Arc::from(text.as_str())));
                            }
                            if let Some(host) = host.as_mut().filter(|_| export) {
                                let _ = host.set_contents(text.clone());
                            }
                            if let Some(history) = &history
                                && let Err(error) = history.lock().unwrap().record(&text)
                            {
                                eprintln!("ratspace: cannot save clipboard history: {error}");
                                let _ = messages.send(Message::NotSaved(error.to_string()));
                            }
                        }
                        Destination::Terminal(id) => {
                            let _ = messages.send(Message::Paste(id, text));
                        }
                        Destination::Client(fd) => {
                            let _ = write_client(fd, text.as_bytes());
                        }
                    }
                }
            })?;
        Ok(Self {
            sender,
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    pub(super) fn install(&self, provider: Box<dyn ClipboardProvider>) {
        let _ = self.jobs.as_ref().unwrap().try_send(Job::Install(provider));
    }

    pub(super) fn transfer(&self, input: Input, destination: Destination) {
        let jobs = self.jobs.as_ref().unwrap();
        let is_copy = matches!(destination, Destination::Capture { .. });
        if let Err(error) = jobs.try_send(Job::Transfer(input, destination)) {
            eprintln!("ratspace: clipboard copy or paste was dropped: {error}");
            if is_copy {
                let reason = "Too many copies and pastes at once";
                let _ = self.sender.send(Message::NotSaved(reason.into()));
            }
        }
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
    use crate::clipboard_history::History;
    use std::{error::Error, sync::Mutex};

    struct FakeHost(mpsc::Sender<String>);

    impl ClipboardProvider for FakeHost {
        fn get_contents(&mut self) -> Result<String, Box<dyn Error + Send + Sync>> {
            Ok(String::new())
        }

        fn set_contents(&mut self, text: String) -> Result<(), Box<dyn Error + Send + Sync>> {
            Ok(self.0.send(text)?)
        }
    }

    #[test]
    fn capture_records_every_text_but_exports_only_when_asked() {
        let root = tempfile::tempdir().unwrap();
        let history = History::open(Some(&root.path().join("clipboard.db")), 100).unwrap();
        let history = Arc::new(Mutex::new(history));
        let (sender, messages) = channel::channel();
        let (host, exported) = mpsc::channel();
        let worker = Worker::new(sender, Some(history.clone())).unwrap();
        worker.install(Box::new(FakeHost(host)));
        for (text, export) in [("private", false), ("shared", true)] {
            let (reader, writer) = UnixStream::pair().unwrap();
            write_client(writer.into(), text.as_bytes()).unwrap();
            worker.transfer(
                Input::Client(reader),
                Destination::Capture {
                    export,
                    share: export.then_some(42),
                },
            );
        }
        worker.transfer(
            Input::Text("terminal".into()),
            Destination::Capture {
                export: true,
                share: None,
            },
        );
        drop(worker);
        assert!(matches!(messages.try_recv(), Ok(Message::Share(42, text)) if &*text == "shared"));
        assert!(messages.try_recv().is_err());
        let recorded = history.lock().unwrap().list().unwrap();
        let recorded: Vec<_> = recorded.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(recorded, ["terminal", "shared", "private"]);
        assert_eq!(exported.iter().collect::<Vec<_>>(), ["shared", "terminal"]);
    }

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
