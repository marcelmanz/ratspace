mod input;
mod palette;
mod pane_style;
mod renderer;
pub(crate) mod state;
mod status;

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use smithay::reexports::calloop::{EventLoop, timer::Timer};

use crate::{config::Config, multiplexer::Multiplexer};

use crate::output::WinitOutput;

#[cfg(feature = "tty")]
use crate::output::TtyOutput;

use self::{renderer::TerminalRenderer, state::State};

/// Owns Ratspace's Wayland server, shell, and selected display backend.
pub struct Compositor {
    // Drop the host keyboard and clipboard before winit disconnects its Wayland display.
    state: State,
    event_loop: EventLoop<'static, State>,
}

impl Compositor {
    /// Creates the nested output and a Wayland socket for the shell.
    pub(crate) fn new(config: &Config) -> Result<Self> {
        let (mut event_loop, mut state) = Self::initialize(config)?;
        let output = WinitOutput::init(&mut event_loop, &mut state)?;
        let (width, height) = output.size();
        Self::finish(
            event_loop,
            state,
            width,
            height,
            output.scale_factor(),
            config,
        )
    }

    /// Creates a DRM output and Wayland socket for running directly on a TTY.
    #[cfg(feature = "tty")]
    pub(crate) fn new_tty(config: &Config) -> Result<Self> {
        let (mut event_loop, mut state) = Self::initialize(config)?;
        let scale = config.output.scale;
        let (width, height) = TtyOutput::init(&mut event_loop, &mut state, &config.pointer, scale)?;
        Self::finish(event_loop, state, width, height, scale, config)
    }

    /// Creates the shared Wayland protocol state and compositor event loop.
    fn initialize(config: &Config) -> Result<(EventLoop<'static, State>, State)> {
        let mut event_loop = EventLoop::try_new().context("create compositor event loop")?;
        let display =
            smithay::reexports::wayland_server::Display::new().context("create Wayland display")?;
        let mut state = State::new(&mut event_loop, display, config)?;
        state.start_api(&mut event_loop)?;
        Ok((event_loop, state))
    }

    /// Initializes terminal rendering and the shared shell polling loop.
    fn finish(
        event_loop: EventLoop<'static, State>,
        mut state: State,
        width: i32,
        height: i32,
        scale_factor: f64,
        config: &Config,
    ) -> Result<Self> {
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

        event_loop
            .handle()
            .insert_source(
                Timer::from_duration(Duration::from_millis(10)),
                |_, _, state| {
                    if let Err(error) = state.poll_shell() {
                        state.stop_with_error(error.context("shell PTY failed"));
                    }
                    if let Err(error) = state.animate_panes() {
                        state.stop_with_error(error.context("animate pane layout"));
                    }
                    if let Err(error) = state.animate_splash() {
                        state.stop_with_error(error.context("animate startup splash"));
                    }
                    state.publish_api_events();
                    smithay::reexports::calloop::timer::TimeoutAction::ToDuration(
                        Duration::from_millis(10),
                    )
                },
            )
            .map_err(|error| anyhow!("watch shell PTY: {error:?}"))?;

        Ok(Self { event_loop, state })
    }

    /// Returns the initial shell size in terminal cells.
    pub fn terminal_size(&self) -> (u16, u16) {
        self.state.terminal_size()
    }

    /// Returns the socket name used by this compositor's Wayland clients.
    pub fn wayland_display(&self) -> &std::ffi::OsStr {
        &self.state.socket_name
    }

    pub(crate) fn environment(&self) -> &std::collections::HashMap<String, String> {
        self.state.shell_environment()
    }

    /// Runs the compositor until all shells exit or a compositor error occurs.
    pub(crate) fn run(mut self, multiplexer: Multiplexer) -> Result<()> {
        self.state.multiplexer = Some(multiplexer);
        self.state.resize_terminal()?;
        self.state.start_splash()?;
        self.state.request_redraw();

        let result = self
            .event_loop
            .run(None, &mut self.state, |_| {})
            .context("run compositor event loop");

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
