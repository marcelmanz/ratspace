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
    runtime::RuntimeDir,
};

use crate::output::{WinitOutput, headless};

#[cfg(feature = "tty")]
use crate::output::TtyOutput;

use self::{renderer::TerminalRenderer, state::State};

/// Owns Ratspace's Wayland server, shell, and selected display backend.
pub struct Compositor {
    // Drop the host keyboard and clipboard before winit disconnects its Wayland display.
    state: State,
    event_loop: EventLoop<'static, State>,
    // Remove the socket directory after the event loop drops its listeners.
    runtime: RuntimeDir,
}

impl Compositor {
    /// Creates the nested output and a Wayland socket for the shell.
    pub(crate) fn new(config: &Config) -> Result<Self> {
        let mut compositor = Self::initialize(config, false, RuntimeDir::create()?)?;
        let output = WinitOutput::init(&mut compositor.event_loop, &mut compositor.state)?;
        let (width, height) = output.size();
        compositor.finish(width, height, output.scale_factor(), config)
    }

    /// Creates a DRM output and Wayland socket for running directly on a TTY.
    #[cfg(feature = "tty")]
    pub(crate) fn new_tty(config: &Config) -> Result<Self> {
        let mut compositor = Self::initialize(config, false, RuntimeDir::create()?)?;
        let (width, height) = TtyOutput::init(
            &mut compositor.event_loop,
            &mut compositor.state,
            &config.pointer,
        )?;
        compositor.finish(width, height, 1.0, config)
    }

    /// Only the presentation and input loop belong to the attached client.
    pub(crate) fn attach(config: &Config, info: &crate::session::Info, tty: bool) -> Result<()> {
        let mut event_loop = EventLoop::try_new()?;
        let viewer = state::view::Viewer::connect(&event_loop, info)?;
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
                    TtyOutput::init(&mut event_loop, &mut state, &config.pointer)?,
                    1.0,
                )
            }
            #[cfg(not(feature = "tty"))]
            anyhow::bail!("TTY output is disabled, rebuild Ratspace with --features tty")
        } else {
            let window = WinitOutput::init(&mut event_loop, &mut state)?;
            (window.size(), window.scale_factor())
        };
        state.set_output_size(width, height, scale)?;
        while !state.stopped {
            event_loop
                .dispatch(None, &mut state)
                .context("dispatch session viewer")?;
        }
        state.failure.take().map_or(Ok(()), Err)
    }

    /// Start a foreground workspace with no physical display or parent compositor.
    pub(crate) fn run_headless(
        config: &Config,
        size: Option<headless::VirtualSize>,
        name: Option<crate::session::Name>,
        json: bool,
        create: bool,
    ) -> Result<()> {
        let (runtime, writer, saved) = if let Some(name) = name {
            let mut lease = crate::session::Lease::acquire(name, size.unwrap_or_default())?;
            let (writer, saved) = crate::session::store::Writer::open(&lease.info.name, create)?;
            if size.is_none()
                && let Some(desktop) = &saved
            {
                (lease.info.width, lease.info.height) = desktop.size;
            }
            (RuntimeDir::Named(lease), Some(writer), saved)
        } else {
            (RuntimeDir::create()?, None, None)
        };
        let size = size
            .or_else(|| saved.as_ref().map(|s| s.size()))
            .unwrap_or_default();
        let mut compositor = Self::initialize(config, true, runtime)?;
        compositor.state.checkpoints = writer;
        headless::init(&compositor.event_loop, &mut compositor.state, size)?;
        let mut compositor = compositor.finish(size.width, size.height, 1.0, config)?;
        let restored = match saved {
            Some(desktop) => compositor.state.restore_desktop(desktop)?,
            None => false,
        };
        if !restored {
            compositor.start_workspace()?;
        }
        if let RuntimeDir::Named(lease) = &compositor.runtime {
            State::listen_for_viewer(&compositor.event_loop, &lease.info)?;
            lease.publish()?;
        }
        headless::ready(&compositor.runtime, size, json)?;
        compositor.run_loop()
    }

    /// Creates the shared Wayland protocol state and compositor event loop.
    fn initialize(config: &Config, headless: bool, runtime: RuntimeDir) -> Result<Self> {
        let mut event_loop = EventLoop::try_new().context("create compositor event loop")?;
        let display =
            smithay::reexports::wayland_server::Display::new().context("create Wayland display")?;
        let role = if headless {
            state::view::Role::Session(runtime.wayland_socket())
        } else {
            state::view::Role::Desktop
        };
        let state = State::new(&mut event_loop, display, config, role)?;
        Ok(Self {
            state,
            event_loop,
            runtime,
        })
    }

    /// Initializes terminal rendering and the shared shell polling loop.
    fn finish(
        mut self,
        width: i32,
        height: i32,
        scale_factor: f64,
        config: &Config,
    ) -> Result<Self> {
        let state = &mut self.state;
        state.start_api(&mut self.event_loop, &self.runtime)?;
        state.set_output_size(width, height, scale_factor)?;
        state.terminal_renderer = Some(TerminalRenderer::new(
            width,
            height,
            &config.font,
            &config.bar,
            &config.theme,
            state.pane_style,
        )?);
        state.request_redraw();

        Ok(self)
    }

    pub(crate) fn run(mut self) -> Result<()> {
        self.start_workspace()?;
        self.run_loop()
    }

    /// Start the first shell once the workspace endpoints and output are ready.
    fn start_workspace(&mut self) -> Result<()> {
        let (cols, rows) = self.state.terminal_size();
        let pane = Pane::new(cols, rows, &self.state.host, PaneId::first())?;
        self.state.multiplexer = Some(Multiplexer::new(pane));
        self.state.resize_terminal()?;
        self.state.start_splash()?;
        self.state.request_redraw();

        Ok(())
    }

    /// Interactive outputs keep their animation cadence. A headless workspace
    /// sleeps until input, a reader wakeup or a specific deadline.
    fn dispatch(&mut self) -> Result<()> {
        let mut next = Some(Instant::now());
        let mut detached = self.state.detached();
        while !self.state.stopped {
            let timeout = next.map(|due: Instant| due.saturating_duration_since(Instant::now()));
            self.event_loop
                .dispatch(timeout, &mut self.state)
                .context("dispatch compositor events")?;
            if self.state.stopped {
                break;
            }
            if let RuntimeDir::Named(lease) = &mut self.runtime {
                self.state.sync_session(lease);
            }
            let was_detached = detached;
            detached = self.state.detached();
            if was_detached != detached {
                next = None;
            }
            if detached {
                let panes = self.state.poll_shell()?;
                let events = self.state.publish_api_events();
                next = panes.into_iter().chain(events).min();
            } else if next.is_none_or(|due| Instant::now() >= due) {
                self.state.poll_shell()?;
                self.state.animate_panes()?;
                self.state.animate_splash()?;
                self.state.publish_api_events();
                next = Some(Instant::now() + Duration::from_millis(10));
            }
            if let Some(due) = self.state.checkpoint_due()? {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        Ok(())
    }

    fn run_loop(mut self) -> Result<()> {
        let result = self.dispatch().and_then(|()| {
            if matches!(self.runtime, RuntimeDir::Named(_)) && self.state.failure.is_none() {
                self.state
                    .save_desktop(crate::session::store::Save::Shutdown)?;
            }
            Ok(())
        });

        // Deliver every hangup before waiting for any child. Serial PTY
        // destructors otherwise add a separate grace period for each pane.
        if self.state.host.headless
            && let Some(mux) = self.state.multiplexer.take()
        {
            self.state
                .pty_reapers
                .extend(mux.into_panes().map(Pane::close));
        }
        // The last pane can stop the event loop before its cleanup worker runs.
        for reaper in self.state.pty_reapers.drain(..) {
            let _ = reaper.join();
        }
        result?;

        if let Some(error) = self.state.failure.take() {
            return Err(error);
        }
        if self.state.shell_closed
            && let Some(multiplexer) = &mut self.state.multiplexer
        {
            multiplexer.wait()?;
        }
        Ok(())
    }
}
