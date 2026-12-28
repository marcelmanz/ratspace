//! A virtual Wayland output. Keep client buffers in Smithay until a viewer needs pixels.
use std::{
    cell::Cell,
    io::{Read, Write},
    os::unix::net::UnixStream,
    rc::Rc,
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use signal_hook::{
    consts::{SIGCHLD, SIGINT, SIGTERM},
    low_level::pipe,
};
use smithay::{
    reexports::calloop::{
        EventLoop, Interest, Mode, PostAction,
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
    utils::Transform,
};

use crate::compositor::state::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VirtualSize {
    pub width: i32,
    pub height: i32,
}

impl VirtualSize {
    pub fn fit(width: i32, height: i32) -> Self {
        // Keep a very large or minimized viewer usable by fitting the session
        // inside the virtual output budget. Pointer coordinates are normalized.
        let factor = (f64::from(4096 * 2160) / (f64::from(width) * f64::from(height)))
            .sqrt()
            .min(8192. / f64::from(width.max(height)))
            .min(1.);
        let width = (f64::from(width) * factor).floor().max(320.) as i32;
        let height = (f64::from(height) * factor).floor().max(200.) as i32;
        Self { width, height }
    }
}

impl Default for VirtualSize {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

impl FromStr for VirtualSize {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = "expected WIDTHxHEIGHT in pixels, for example 1920x1080";
        let (w, h) = value.split_once(['x', 'X']).ok_or(invalid)?;
        let width: i32 = w.parse().map_err(|_| invalid)?;
        let height: i32 = h.parse().map_err(|_| invalid)?;
        if !(320..=8192).contains(&width)
            || !(200..=8192).contains(&height)
            || width * height > 4096 * 2160
        {
            return Err(
                "use at least 320x200, at most 8192 per side and at most 4096x2160 pixels total",
            );
        }
        Ok(Self { width, height })
    }
}

pub(crate) fn init(
    event_loop: &EventLoop<'static, State>,
    state: &mut State,
    size: VirtualSize,
) -> Result<()> {
    let output = super::virtual_output(
        state,
        (size.width, size.height).into(),
        1.0,
        Transform::Normal,
        "Headless",
        60_000,
    );

    // Coalesce surface commits. No vblank timer runs when clients are idle.
    let pending = Rc::new(Cell::new(None::<(_, bool)>));
    let last_frame = Rc::new(Cell::new(None::<Instant>));
    let handle = event_loop.handle().downgrade();
    state.set_redraw_requester(Rc::new(move |refresh| {
        let background = refresh.is_none();
        let Some(handle) = handle.upgrade() else {
            return;
        };
        if let Some((token, was_background)) = pending.get() {
            if background || !was_background {
                return;
            }
            // Don't make a new viewer wait for a background frame.
            handle.remove(token);
            pending.set(None);
        }
        // Keep Wayland animations progressing at a lower rate while detached.
        // PTY, API and component wakeups are independent of this timer.
        let period = Duration::from_nanos(1_000_000_000_000 / u64::from(refresh.unwrap_or(10_000)));
        let output = output.clone();
        let armed = pending.clone();
        // Pace from frame start, so client work and rendering don't add a
        // second delay. After idle, the next interactive frame is due now.
        let now = Instant::now();
        let due = if background {
            now + period
        } else {
            last_frame
                .get()
                .map_or(now, |last| (last + period).max(now))
        };
        let presented = last_frame.clone();
        match handle.insert_source(Timer::from_deadline(due), move |_, _, state| {
            armed.set(None);
            presented.set(Some(Instant::now()));
            state.capture_session();
            state.present_view(&output);
            state.send_frame_callbacks(&output);
            TimeoutAction::Drop
        }) {
            Ok(token) => pending.set(Some((token, background))),
            Err(error) => eprintln!("ratspace: schedule virtual frame: {error:?}"),
        }
    }));
    stop_on_signal(event_loop)
}

// Let the normal shutdown path reap children and unlink both sockets. A signal pipe
// leaves the signal mask of subsequently launched shells and apps untouched.
pub(crate) fn stop_on_signal(event_loop: &EventLoop<'static, State>) -> Result<()> {
    let (reader, writer) = UnixStream::pair().context("create shutdown signal pipe")?;
    let stopping = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        signal_hook::flag::register(signal, stopping.clone())?;
        pipe::register(signal, writer.try_clone()?)?;
    }
    // A child may close all its PTY descriptors well before exiting.
    pipe::register(SIGCHLD, writer)?;
    reader.set_nonblocking(true)?;
    event_loop
        .handle()
        .insert_source(
            Generic::new(reader, Interest::READ, Mode::Level),
            move |_, reader, state| {
                let mut pipe = &**reader;
                let _ = pipe.read(&mut [0; 128]);
                if stopping.swap(false, Ordering::Relaxed) {
                    if state.viewing_session() {
                        state.close_output();
                    } else {
                        state.stop();
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| anyhow!("watch shutdown signals: {error:?}"))?;
    Ok(())
}

pub(crate) fn ready(info: &crate::session::Info, json: bool) -> Result<()> {
    let mut out = std::io::stdout().lock();
    if json {
        writeln!(out, "{}", serde_json::to_string(info)?)?;
    } else {
        writeln!(out, "Ratspace headless ({}x{})", info.width, info.height)?;
        writeln!(out, "RATSPACE_SESSION={}", info.name)?;
        writeln!(out, "RATSPACE_SOCKET={}", info.socket.display())?;
        writeln!(out, "WAYLAND_DISPLAY={}", info.wayland_display.display())?;
    }
    out.flush().context("report headless workspace")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_allows_portrait_and_limits_the_pixel_budget() {
        assert_eq!(
            "1080x1920".parse(),
            Ok(VirtualSize {
                width: 1080,
                height: 1920
            })
        );
        assert_eq!("1920X1080".parse(), Ok(VirtualSize::default()));
        for invalid in [
            "",
            "x",
            "0x0",
            "-400x600",
            "10x200",
            "800x600x1",
            "8192x8192",
            "999999999x999999999",
        ] {
            assert!(invalid.parse::<VirtualSize>().is_err(), "{invalid}");
        }
    }
}
