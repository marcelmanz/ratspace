//! Resources shared by every process launched in a workspace.
use smithay::reexports::calloop::LoopSignal;
use std::{
    collections::HashMap,
    ffi::OsString,
    sync::mpsc::{self, Receiver, SyncSender},
};

pub(crate) struct PaneHost {
    pub headless: bool,
    pub display: OsString,
    pub environment: HashMap<String, String>,
    pub signal: LoopSignal,
}

impl PaneHost {
    pub fn output_channel<T>(&self, capacity: usize) -> (OutputSender<T>, Receiver<T>) {
        // Interactive outputs already drain their queues on the animation clock.
        OutputSender::channel(capacity, self.headless.then(|| self.signal.clone()))
    }
}

/// Bounded output with a wakeup for both data and EOF. Drop order matters here.
/// The queue must be disconnected before the final wakeup reaches the compositor.
pub(crate) struct OutputSender<T> {
    queue: SyncSender<T>,
    wake: WakeOnDrop,
}

impl<T> OutputSender<T> {
    pub fn channel(capacity: usize, signal: Option<LoopSignal>) -> (Self, Receiver<T>) {
        let (queue, receiver) = mpsc::sync_channel(capacity);
        (
            Self {
                queue,
                wake: WakeOnDrop(signal),
            },
            receiver,
        )
    }

    pub fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        self.queue.send(value)?;
        self.wake.notify();
        Ok(())
    }
}

struct WakeOnDrop(Option<LoopSignal>);

impl WakeOnDrop {
    fn notify(&self) {
        if let Some(signal) = &self.0 {
            signal.wakeup();
        }
    }
}

impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        self.notify();
    }
}
