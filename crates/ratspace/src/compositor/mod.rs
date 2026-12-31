pub(crate) use renderer::toast::NotificationPreview;
mod animation;
mod input;
mod palette;
mod pane_style;
mod renderer;
pub(crate) mod state;
mod status;
mod transfers;

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use smithay::reexports::calloop::EventLoop;

use crate::{
    config::Config,
    multiplexer::{Multiplexer, Pane, PaneId},
    session::{Host, Info, Lease},
};

use crate::output::{WinitOutput, headless};

#[cfg(feature = "tty")]
use crate::output::TtyOutput;

use self::{renderer::TerminalRenderer, state::State};

pub(crate) enum SessionStart {
    Foreground { json: bool },
    Background,
}

/// Owns Ratspace's Wayland server, shell, and selected display backend.
pub struct Compositor {
    // Drop the host keyboard and clipboard before winit disconnects its Wayland display.
    state: State,
    event_loop: EventLoop<'static, State>,
}

impl Compositor {
    /// Only the presentation and input loop belong to the attached client.
    pub(crate) fn attach(config: &Config, info: Option<&Info>, tty: bool) -> Result<()> {
        let mut event_loop = EventLoop::try_new()?;
        headless::stop_on_signal(&event_loop)?;
        let viewer = info
            .map(|info| state::view::Viewer::connect(&event_loop, info))
            .transpose()?;
        let display = smithay::reexports::wayland_server::Display::new()?;
        let mut state = State::new(
            &mut event_loop,
            display,
            config,
            state::view::Role::Viewer(viewer),
        )?;
        let ((width, height), scale) = if tty {
            #[cfg(feature = "tty")]
            {
                (
                    TtyOutput::init(&mut event_loop, &mut state, config)?,
                    config.output.scale,
                )
            }
            #[cfg(not(feature = "tty"))]
            anyhow::bail!("TTY output is disabled, rebuild Ratspace with --features tty")
        } else {
            let window = WinitOutput::init(&mut event_loop, &mut state)?;
            (window.size(), window.scale_factor())
        };
        // Open the window or acquire the seat before starting an independent
        // desktop. A failed display initialization must not leave a host behind.
        if info.is_none() {
            let info = Host {
                size: Some(headless::VirtualSize::fit(width, height)),
                splash: true,
                ..Default::default()
            }
            .launch()?;
            println!("🐀🌌  {}   ·   ratspace attach {}", info.name, info.name);
            state.viewer = Some(state::view::Viewer::connect(&event_loop, &info)?);
            state.share_host_clipboard();
        }
        state.set_output_size(width, height, scale)?;
        #[cfg(feature = "tty")]
        state.activate_tty_portals();
        while !state.stopped {
            event_loop
                .dispatch(None, &mut state)
                .context("dispatch session viewer")?;
            state.sync_host_selection(false);
        }
        state.failure.take().map_or(Ok(()), Err)
    }

    /// Start the session host independently of its display.
    pub(crate) fn run_headless(config: &Config, host: Host, start: SessionStart) -> Result<()> {
        let Host {
            name,
            size,
            create,
            splash,
        } = host;
        let automatic = splash && name.is_none();
        let fresh = create || name.is_none();
        let mut lease = Lease::acquire(name, size.unwrap_or_default())?;
        let (writer, saved) = crate::session::store::Writer::open(&lease.info.name, fresh)?;
        let size = size
            .or_else(|| saved.as_ref().map(|s| s.size()))
            .unwrap_or_default();
        (lease.info.width, lease.info.height) = (size.width, size.height);
        let mut compositor = Self::initialize(config, lease, writer, size)?;
        compositor.state.start_xwayland(&compositor.event_loop);
        // A standalone --headless server can collect notifications immediately.
        // Background sessions wait for a viewer so they cannot claim another desktop's inbox.
        let json = match start {
            SessionStart::Foreground { json } => {
                compositor.state.activate_notifications(false);
                json
            }
            SessionStart::Background => true,
        };
        let restored = match saved {
            Some(desktop) => compositor.state.restore_desktop(desktop)?,
            None => false,
        };
        if !restored {
            compositor.start_workspace()?;
            compositor.state.startup_splash = splash;
        }
        let lease = compositor.state.lease.as_ref().context("missing session")?;
        State::listen_for_viewer(&compositor.event_loop, &lease.info)?;
        lease.publish()?;
        headless::ready(&lease.info, json)?;
        compositor.state.automatic_session = automatic;
        compositor.run_loop()
    }

    /// Creates the shared Wayland protocol state and compositor event loop.
    fn initialize(
        config: &Config,
        lease: Lease,
        writer: crate::session::store::Writer,
        size: headless::VirtualSize,
    ) -> Result<Self> {
        let mut event_loop = EventLoop::try_new().context("create compositor event loop")?;
        let display =
            smithay::reexports::wayland_server::Display::new().context("create Wayland display")?;
        let role = state::view::Role::Session(lease.info.wayland_display.clone());
        let mut state = State::new(&mut event_loop, display, config, role)?;
        state.checkpoints = Some(writer);
        headless::init(&event_loop, &mut state, size)?;
        state.start_api(&mut event_loop, &lease.info)?;
        state.start_notifications(&event_loop)?;
        state.lease = Some(lease);
        state.set_output_size(size.width, size.height, 1.0)?;
        state.terminal_renderer = Some(TerminalRenderer::new(
            size.width,
            size.height,
            config,
            state.pane_style,
        )?);
        state.request_redraw();
        Ok(Self { state, event_loop })
    }

    /// Start the first shell once the workspace endpoints and output are ready.
    fn start_workspace(&mut self) -> Result<()> {
        let (cols, rows) = self.state.terminal_size();
        let pane = Pane::new(cols, rows, &self.state.host, PaneId::first())?;
        self.state.multiplexer = Some(Multiplexer::new(pane));
        self.state.resize_terminal()?;
        self.state.request_redraw();

        Ok(())
    }

    /// Interactive outputs keep their animation cadence. A headless workspace
    /// sleeps until input, a reader wakeup or a specific deadline.
    fn dispatch(&mut self) -> Result<()> {
        let mut next_tick = Instant::now();
        let mut next = Some(next_tick);
        let mut detached = self.state.detached();
        while !self.state.stopped {
            let timeout = next.map(|due: Instant| due.saturating_duration_since(Instant::now()));
            self.event_loop
                .dispatch(timeout, &mut self.state)
                .context("dispatch compositor events")?;
            if self.state.stopped {
                break;
            }
            self.state.sync_session();
            let was_detached = detached;
            detached = self.state.detached();
            if was_detached != detached {
                next = None;
            }
            let now = Instant::now();
            if detached {
                self.state.output_ready = false;
                let panes = self.state.poll_shell()?;
                let events = self.state.publish_api_events();
                next = panes.into_iter().chain(events).min();
            } else if self.state.output_ready || next.is_none_or(|due| now >= due) {
                self.state.output_ready = false;
                let panes = self.state.poll_shell()?;
                // Keep animation work independent of PTY read frequency. A busy
                // pane can resume on the next turn without waiting for a tick.
                if now >= next_tick {
                    self.state.tick_desktop(now)?;
                    self.state.animate_panes()?;
                    self.state.animate_splash()?;
                    self.state.animate_notifications(now);
                    self.state.publish_api_events();
                    next_tick = now + Duration::from_millis(8);
                }
                next = Some(panes.map_or(next_tick, |due| due.min(next_tick)));
            }
            if let Some(due) = self.state.publish_streams(now) {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
            if let Some(due) = self.state.notification_deadline(now) {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
            if let Some(due) = self.state.checkpoint_due()? {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        Ok(())
    }

    fn run_loop(mut self) -> Result<()> {
        let result = self.dispatch().and_then(|()| {
            if self.state.failure.is_none() {
                self.state
                    .save_desktop(crate::session::store::Save::Shutdown {
                        discard: self.state.automatic_session && self.state.discard_checkpoint,
                    })?;
            }
            Ok(())
        });

        // Deliver every hangup before waiting for any child. Serial PTY
        // destructors otherwise add a separate grace period for each pane.
        if let Some(mux) = self.state.multiplexer.take() {
            self.state
                .pty_reapers
                .extend(mux.into_panes().filter_map(Pane::close));
        }
        // The last pane can stop the event loop before its cleanup worker runs.
        for reaper in self.state.pty_reapers.drain(..) {
            let _ = reaper.join();
        }
        result?;

        self.state.failure.take().map_or(Ok(()), Err)
    }
}
