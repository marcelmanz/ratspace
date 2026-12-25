//! An idle event subscriber sleeps until the workspace changes or the socket closes.
use serde_json::Value;
use smithay::reexports::rustix::{
    event::{PollFd, PollFlags, poll},
    io::Errno,
};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Weak, mpsc},
};

const CAPACITY: usize = 16;

pub(crate) struct Subscriber {
    queue: mpsc::SyncSender<Arc<Value>>,
    notify: UnixStream,
    alive: Weak<()>,
}

pub(super) struct Events {
    queue: mpsc::Receiver<Arc<Value>>,
    wake: UnixStream,
    _alive: Arc<()>,
}

pub(super) fn channel() -> io::Result<(Subscriber, Events)> {
    let (sender, receiver) = mpsc::sync_channel(CAPACITY);
    let (notify, wake) = UnixStream::pair()?;
    notify.set_nonblocking(true)?;
    let alive = Arc::new(());
    Ok((
        Subscriber {
            queue: sender,
            notify,
            alive: Arc::downgrade(&alive),
        },
        Events {
            queue: receiver,
            wake,
            _alive: alive,
        },
    ))
}

impl Subscriber {
    pub fn connected(&self) -> bool {
        self.alive.strong_count() > 0
    }

    /// One wake byte per queued snapshot. Never block the compositor on a slow client.
    pub fn send(&self, event: Arc<Value>) -> bool {
        self.queue.try_send(event).is_ok() && (&self.notify).write_all(&[1]).is_ok()
    }
}

impl Events {
    pub(super) fn forward(mut self, client: &UnixStream, mut writer: impl Write) -> io::Result<()> {
        loop {
            // A client may half-close its write side after subscribing. Only a
            // full hangup or an error on the client socket ends the subscription.
            let mut fds = [
                PollFd::new(client, PollFlags::empty()),
                PollFd::new(&self.wake, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
                Ok(_) if !fds[0].revents().is_empty() => return Ok(()),
                Ok(_) => {}
            }
            let count = self.wake.read(&mut [0; CAPACITY])?;
            if count == 0 {
                return Ok(());
            }
            for event in self.queue.try_iter().take(count) {
                serde_json::to_writer(&mut writer, event.as_ref())?;
                writer.write_all(b"\n")?;
            }
            writer.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    #[test]
    fn bounded_queue_flushes_in_order_to_a_half_closed_client() {
        let (sender, events) = channel().unwrap();
        let (client, remote) = UnixStream::pair().unwrap();
        remote.shutdown(Shutdown::Write).unwrap();
        let mut expected = String::new();
        for n in 0..CAPACITY {
            assert!(sender.send(Arc::new(Value::from(n))));
            expected.push_str(&format!("{n}\n"));
        }
        assert!(!sender.send(Arc::new(Value::Null)));
        drop(sender);
        let mut out = Vec::new();
        events.forward(&client, &mut out).unwrap();
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn disconnect_releases_a_quiet_subscriber() {
        let (sender, events) = channel().unwrap();
        let (client, remote) = UnixStream::pair().unwrap();
        drop(remote);
        events.forward(&client, io::sink()).unwrap();
        assert!(!sender.connected());
    }
}
