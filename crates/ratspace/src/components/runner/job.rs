//! A fresh process group per invocation. Neither pipe shares the component protocol.
use super::{Output, Wake};
use ratspace_component::EventSender;
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    io::{self, Read},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

pub(super) struct Job {
    child: Child,
    pub cancelled: bool,
    closed: usize,
    reaped: bool,
}

impl Job {
    pub fn spawn(command: &str, directory: &Path, events: &EventSender<Wake>) -> io::Result<Self> {
        let child = Command::new("/bin/sh")
            .arg("-c")
            .arg(command)
            .current_dir(directory)
            .process_group(0)
            .env_remove("RATSPACE_COMPONENT_PROTOCOL")
            .env_remove("RATSPACE_COMPONENT_SCOPE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut job = Self {
            child,
            cancelled: false,
            closed: 0,
            reaped: false,
        };
        reader(
            job.child.stdout.take().unwrap(),
            Output::Stdout,
            events.clone(),
        )?;
        reader(
            job.child.stderr.take().unwrap(),
            Output::Stderr,
            events.clone(),
        )?;
        Ok(job)
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
        if let Some(pid) = Pid::from_raw(self.child.id() as i32) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }

    pub fn close_pipe(&mut self) {
        self.closed += 1;
    }

    pub fn pipes_closed(&self) -> bool {
        self.closed == 2
    }

    pub fn done(&mut self) -> Option<i64> {
        if self.closed < 2 {
            return None;
        }
        let status = self.child.try_wait().ok()??;
        self.reaped = true;
        Some(status.code().map(i64::from).unwrap_or(-1))
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // The shell can exit before a grandchild that still owns one of the pipes.
        // Keep the leader unreaped until after the group signal to avoid PID reuse.
        if !self.reaped {
            self.cancel();
            let _ = self.child.wait();
        }
    }
}

fn reader(
    mut pipe: impl Read + Send + 'static,
    output: Output,
    events: EventSender<Wake>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("runner-output".into())
        .spawn(move || {
            let mut buf = [0; 8192];
            let mut partial = Vec::new();
            loop {
                let n = match pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                partial.extend_from_slice(&buf[..n]);
                let split = match std::str::from_utf8(&partial) {
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    _ => partial.len(),
                };
                if split > 0
                    && !events.send(Wake::Data(
                        output,
                        String::from_utf8_lossy(&partial[..split]).into_owned(),
                    ))
                {
                    return;
                }
                partial.drain(..split);
            }
            if !partial.is_empty() {
                events.send(Wake::Data(output, "�".into()));
            }
            events.send(Wake::Closed);
        })?;
    Ok(())
}

// The timer sleeps indefinitely until a job or schedule needs a wakeup.
pub(super) fn clock(events: EventSender<Wake>) -> std::sync::mpsc::Sender<Duration> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(mut delay) = rx.recv() {
            loop {
                match rx.recv_timeout(delay) {
                    Ok(next) => delay = next,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        events.send(Wake::Timer);
                        break;
                    }
                    Err(_) => return,
                }
            }
        }
    });
    tx
}
