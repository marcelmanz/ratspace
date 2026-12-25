use std::{
    collections::HashSet,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use crossterm::event::KeyModifiers;
use rustc_hash::FxHashMap;
use smithay::{
    backend::allocator::dmabuf::Dmabuf,
    backend::renderer::element::memory::MemoryRenderBuffer,
    desktop::{PopupManager, Space, Window},
    input::{Seat, SeatState},
    output::Output,
    reexports::{
        calloop::{EventLoop, Interest, Mode, PostAction, generic::Generic},
        wayland_server::{
            Display, DisplayHandle, ListeningSocket, protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Size},
    wayland::{
        compositor::CompositorState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::DmabufState,
        output::OutputManagerState,
        selection::data_device::DataDeviceState,
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{ToplevelSurface, XdgShellState},
        },
        shm::ShmState,
        viewporter::ViewporterState,
    },
};

use crate::{
    config::{BarPosition, Config},
    multiplexer::{Multiplexer, PaneHost, PaneId},
};

use super::input::PaneMode;
use super::{input as compositor_input, pane_style::PaneStyle, renderer::TerminalRenderer, status};

mod api;
mod bar;
mod checkpoint;
mod clipboard;
mod close;
mod focus;
mod handlers;
mod host_keyboard;
mod layer_shell;
mod overlay_input;
mod pane_geometry;
mod pane_mode;
mod panes;
mod pointer;
mod polling;
mod popups;
mod reload;
pub(super) mod space;
mod space_input;
mod terminal_pointer;
mod toplevel;
mod touchpad;
pub(in crate::compositor) mod view;
mod windows;
mod xdg_shell;

use self::handlers::ClientState;
pub(crate) use self::windows::PaneWindowRenderElement;
use super::animation::Animation;

pub(crate) type DmabufImporter = Rc<dyn Fn(&Dmabuf) -> bool>;

type PointerReload = Box<dyn Fn(&crate::config::PointerConfig) -> Result<()>>;

const SPLASH_DURATION: Duration = Duration::from_secs(2);
const SPLASH_FADE_DURATION: Duration = Duration::from_millis(300);

/// Holds Wayland protocol state and the terminal panes shown on the output.
pub(crate) struct State {
    pub(super) host: PaneHost,
    window_groups: std::collections::HashMap<String, std::num::NonZeroUsize>,
    viewer: Option<view::Viewer>,
    attachment: Option<view::Attachment>,
    pixman: Option<std::cell::RefCell<smithay::backend::renderer::pixman::PixmanRenderer>>,
    bar_command: Vec<String>,
    /// Handle for publishing globals and managing connected clients.
    display_handle: DisplayHandle,
    pub(super) stopped: bool,
    /// Time origin used for Wayland frame callbacks.
    start_time: Instant,
    /// Current output dimensions in physical pixels.
    output_size: (i32, i32),
    /// Wayland output advertised to connected clients.
    output: Option<smithay::output::Output>,
    /// State and globals for wl_compositor and wl_surface.
    compositor_state: CompositorState,
    /// State and globals for shared-memory client buffers.
    shm_state: ShmState,
    /// State and globals for DMA-BUF client buffers.
    dmabuf_state: Option<DmabufState>,
    /// Imports client DMA-BUFs into the active output renderer.
    dmabuf_importer: Option<DmabufImporter>,
    /// State and global for Wayland clipboard and drag-and-drop devices.
    data_device_state: DataDeviceState,
    host_locks: Option<host_keyboard::HostLocks>,
    clipboard: clipboard::Clipboard,
    /// Keeps wl_output globals alive for the display lifetime.
    _output_manager_state: OutputManagerState,
    /// State for the Wayland keyboard seat.
    seat_state: SeatState<State>,
    /// Wayland seat advertised to clients.
    seat: Seat<State>,
    #[cfg(feature = "tty")]
    keyboards: Vec<smithay::reexports::input::Device>,
    /// XDG shell global used by native Wayland application windows.
    xdg_shell_state: XdgShellState,
    pending_toplevels: Vec<ToplevelSurface>,
    layer_shell_state: WlrLayerShellState,
    popups: PopupManager,
    popup_grab: Option<smithay::desktop::PopupGrab<Self>>,
    layer_focus: Option<WlSurface>,
    layer_pointer_buttons: HashSet<u32>,
    overlay_pointer_buttons: HashSet<u32>,
    /// Keeps the wp_viewporter global alive for the display lifetime.
    _viewporter_state: ViewporterState,
    _cursor_shape_state: CursorShapeManagerState,
    /// Surface space containing application windows above the terminal.
    desktop: Space<Window>,
    /// Associates each application window with the pane active when it opened.
    window_panes: Vec<(WlSurface, PaneId)>,
    api: api::WorkspaceApi,
    pub(super) checkpoints: Option<crate::session::store::Writer>,
    /// Panes waiting for their graphical applications to accept a close request.
    closing_panes: HashSet<PaneId>,
    /// Background cleanup for explicitly closed shells.
    pub(super) pty_reapers: Vec<std::thread::JoinHandle<()>>,
    /// Current application keyboard focus, or none while typing into the shell.
    app_focus: Option<WlSurface>,
    /// Panes whose terminal is shown instead of their graphical windows.
    terminal_visible_panes: HashSet<PaneId>,
    window_fade: Option<WindowFade>,
    /// Most recent pointer position in output logical coordinates.
    pointer_location: Option<(f64, f64)>,
    /// Only direct outputs draw a software cursor and own libinput devices.
    tty_pointer: Option<PointerReload>,
    cursor_image: smithay::input::pointer::CursorImageStatus,
    touchpad_scroll_speed: f64,
    terminal_scroll: terminal_pointer::Scroll,
    scroll_dirty: bool,
    tab_swipe: touchpad::TabSwipe,
    shell_poll_cursor: usize,
    next_title_check: Instant,
    selecting: Option<terminal_pointer::Drag>,
    terminal_mouse_button: Option<(PaneId, fux_vt::keys::mouse::MouseButton, u16, u16)>,
    /// Drag from the header or with the leader, keeping the grab point under the pointer.
    dragged_pane: Option<PaneId>,
    drag_offset: (u16, u16),
    resize_drag: Option<(PaneId, crate::multiplexer::SplitAxis, i8, (f64, f64))>,
    /// Pane currently highlighted as the border-drag drop target.
    drag_target_pane: Option<PaneId>,
    /// Floating pane geometry preview following the pointer during a drag.
    drag_preview_area: Option<ratatui::layout::Rect>,
    /// A tab indicator press is consumed until its matching release.
    /// Active pane geometry transitions, keyed by stable pane ID.
    pane_animations: FxHashMap<PaneId, PaneTransition>,
    /// Last rendered animation frame, to avoid repainting above display refresh rates.
    last_pane_animation_frame: Option<Instant>,
    /// Current pane geometry captured before a layout mutation.
    pending_pane_geometry: Option<FxHashMap<PaneId, ratatui::layout::Rect>>,
    tab_transition: Option<TabTransition>,
    splash: Option<Splash>,
    /// Keys forwarded to the Wayland seat, awaiting their matching releases.
    forwarded_keys: HashSet<smithay::backend::input::Keycode>,
    /// Shell key currently repeating while it remains held.
    shell_key_repeat: Option<ShellKeyRepeat>,
    /// Delay before a held shell key starts repeating.
    keyboard_repeat_delay: Duration,
    /// Repeated shell key events per second; zero disables repetition.
    keyboard_repeat_rate: i32,
    /// Schedule a frame. The flag marks a named session without a viewer.
    redraw_requester: Option<Rc<dyn Fn(bool)>>,
    /// Validated keyboard bindings for shell pane actions.
    bindings: compositor_input::Bindings,
    pane_mode: Option<PaneMode>,
    pane_repeat: Option<pane_mode::PaneKeyRepeat>,
    leader_pressed_at: Option<Instant>,
    bar_key: Option<(smithay::backend::input::Keycode, KeyModifiers)>,
    bar_animation: bar::BarAnimation,
    tab_notice: Option<Instant>,
    notice: Option<(Instant, &'static str)>,
    bar_position: BarPosition,
    status_provider: Option<bar::StatusSource>,
    status_blocks: Vec<status::Block>,
    status_ready_at: Option<Instant>,
    /// Pane styling shared by terminal rendering and geometry calculations.
    pub(super) pane_style: PaneStyle,
    /// Multiplexer receiving PTY output and keyboard input.
    pub(super) multiplexer: Option<Multiplexer>,
    /// Pixel renderer for the shell's terminal cells.
    pub(super) terminal_renderer: Option<TerminalRenderer>,
    space: space::Space,
    animations: crate::config::Animations,
    star_interval: Option<Duration>,
    /// Whether every shell PTY closed and caused the event loop to stop.
    pub(super) shell_closed: bool,
    /// First compositor or shell error raised by an event callback.
    pub(super) failure: Option<anyhow::Error>,
}

fn notice_opacity(start: Instant) -> f32 {
    let elapsed = start.elapsed().as_secs_f32();
    (elapsed / 0.16)
        .min(((1.8 - elapsed) / 0.4).clamp(0.0, 1.0))
        .clamp(0.0, 1.0)
}

fn notice_overlay_opacity(start: Instant, now: Instant, persistent: bool, tabs: f32) -> f32 {
    let fade_in = (now.saturating_duration_since(start).as_secs_f32() / 0.16).min(1.0);
    if persistent {
        fade_in
    } else {
        tabs.min(fade_in)
    }
}

/// Timing and translated key for repeating shell input.
struct ShellKeyRepeat {
    pane: PaneId,
    key_code: smithay::backend::input::Keycode,
    event: crossterm::event::KeyEvent,
    next_repeat: Instant,
    interval: Duration,
}

struct PaneTransition {
    from: ratatui::layout::Rect,
    to: ratatui::layout::Rect,
    clock: Animation,
}

struct WindowFade {
    surface: WlSurface,
    pane: PaneId,
    space: bool,
    clock: Animation,
    from: f32,
    to: f32,
}

impl WindowFade {
    fn amount(&self) -> f32 {
        let t = self.clock.progress(Instant::now()) as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        self.from + (self.to - self.from) * eased
    }
}

struct TabTransition {
    clock: Animation,
    direction: isize,
    pixels: MemoryRenderBuffer,
    font_layers: Vec<super::renderer::FontLayer>,
    cell_pixels: (usize, usize),
    source_size: (f64, f64),
    windows: Vec<(WlSurface, ((i32, i32), Size<i32, Logical>), bool)>,
}

struct Splash {
    idle: bool,
    started: Instant,
    last_frame: Instant,
    logo_step: u8,
    star_tick: u8,
}

/// Creates Wayland globals and routes output, input, and shell events.
impl State {
    pub(crate) fn output_clear_color(&self) -> [f32; 4] {
        self.terminal_renderer
            .as_ref()
            .map_or([0.0, 0.0, 0.0, 1.0], TerminalRenderer::background_rgba)
    }

    /// Builds the protocol state, client socket, and display event source.
    pub(super) fn new(
        event_loop: &mut EventLoop<'static, Self>,
        display: Display<Self>,
        config: &Config,
        role: view::Role,
    ) -> Result<Self> {
        let (private_socket, viewer) = match role {
            view::Role::Desktop => (None, None),
            view::Role::Session(path) => (Some(path), None),
            view::Role::Viewer(viewer) => (None, Some(viewer)),
        };
        let headless = private_socket.is_some();
        let bindings = compositor_input::Bindings::resolve(&config.bindings)?;
        let pane_style = PaneStyle::new(&config.compositor.style)?;
        let status_provider = if headless || viewer.is_some() {
            None
        } else {
            Self::start_status(&event_loop.handle(), &config.bar.command)
        };
        let display_handle = display.handle();
        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, vec![]);
        let clipboard = clipboard::Clipboard::new(event_loop, &display_handle)?;
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&display_handle);
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&display_handle);
        let viewporter_state = ViewporterState::new::<Self>(&display_handle);
        let cursor_shape_state = CursorShapeManagerState::new::<Self>(&display_handle);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&display_handle, "ratspace");
        seat.add_keyboard(
            Default::default(),
            config.keyboard.repeat_delay,
            config.keyboard.repeat_rate,
        )
        .context("create Wayland keyboard")?;
        seat.add_pointer();

        let socket_name = if viewer.is_some() {
            Default::default()
        } else {
            let listener = match &private_socket {
                Some(path) => ListeningSocket::bind_absolute(path.clone()),
                None => ListeningSocket::bind_auto("wayland", 1..33),
            }
            .context("create Wayland listening socket")?;
            let socket_name = match private_socket {
                Some(path) => path.into_os_string(),
                None => listener
                    .socket_name()
                    .context("missing Wayland display name")?
                    .to_owned(),
            };
            event_loop
                .handle()
                .insert_source(
                    Generic::new(listener, Interest::READ, Mode::Level),
                    |_, listener, state| {
                        while let Some(stream) = listener.accept()? {
                            state
                                .display_handle
                                .insert_client(stream, Arc::new(ClientState::default()))?;
                        }
                        Ok(PostAction::Continue)
                    },
                )
                .context("register Wayland listener")?;
            socket_name
        };
        event_loop
            .handle()
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    // This event source owns the display for the compositor lifetime.
                    unsafe { display.get_mut().dispatch_clients(state)? };
                    state.display_handle.flush_clients()?;
                    Ok(PostAction::Continue)
                },
            )
            .context("register Wayland display")?;

        Ok(Self {
            window_groups: config.window_groups.clone(),
            host: PaneHost {
                headless,
                signal: event_loop.get_signal(),
                display: socket_name,
                environment: config.env.clone(),
            },
            display_handle,
            stopped: false,
            start_time: Instant::now(),
            output_size: (1, 1),
            output: None,
            compositor_state,
            shm_state,
            dmabuf_state: None,
            dmabuf_importer: None,
            data_device_state,
            host_locks: None,
            clipboard,
            _output_manager_state: output_manager_state,
            seat_state,
            seat,
            #[cfg(feature = "tty")]
            keyboards: Vec::new(),
            xdg_shell_state,
            pending_toplevels: Vec::new(),
            layer_shell_state,
            popups: PopupManager::default(),
            popup_grab: None,
            layer_focus: None,
            layer_pointer_buttons: HashSet::new(),
            overlay_pointer_buttons: HashSet::new(),
            _viewporter_state: viewporter_state,
            _cursor_shape_state: cursor_shape_state,
            desktop: Space::default(),
            window_panes: Vec::new(),
            api: api::WorkspaceApi::default(),
            checkpoints: None,
            closing_panes: HashSet::new(),
            pty_reapers: Vec::new(),
            app_focus: None,
            terminal_visible_panes: HashSet::new(),
            window_fade: None,
            pointer_location: None,
            tty_pointer: None,
            cursor_image: smithay::input::pointer::CursorImageStatus::default_named(),
            touchpad_scroll_speed: config.pointer.touchpad_scroll_speed,
            terminal_scroll: Default::default(),
            scroll_dirty: false,
            tab_swipe: touchpad::TabSwipe::default(),
            shell_poll_cursor: 0,
            next_title_check: Instant::now(),
            selecting: None,
            terminal_mouse_button: None,
            dragged_pane: None,
            drag_offset: (0, 0),
            resize_drag: None,
            drag_target_pane: None,
            drag_preview_area: None,
            pane_animations: FxHashMap::default(),
            last_pane_animation_frame: None,
            pending_pane_geometry: None,
            tab_transition: None,
            splash: None,
            forwarded_keys: HashSet::new(),
            shell_key_repeat: None,
            keyboard_repeat_delay: Duration::from_millis(config.keyboard.repeat_delay.max(0) as u64),
            keyboard_repeat_rate: config.keyboard.repeat_rate.max(0),
            redraw_requester: None,
            bindings,
            pane_mode: None,
            pane_repeat: None,
            leader_pressed_at: None,
            bar_key: None,
            bar_animation: bar::BarAnimation::default(),
            tab_notice: None,
            notice: None,
            bar_position: config.bar.position,
            status_provider,
            bar_command: config.bar.command.clone(),
            attachment: None,
            viewer,
            pixman: None,
            status_blocks: Vec::new(),
            status_ready_at: None,
            pane_style,
            multiplexer: None,
            terminal_renderer: None,
            space: space::Space::default(),
            animations: config.compositor.animations,
            star_interval: config.theme.space.interval(),
            shell_closed: false,
            failure: None,
        })
    }

    /// Returns the terminal cell dimensions for the current output.
    pub(super) fn terminal_size(&self) -> (u16, u16) {
        self.terminal_renderer
            .as_ref()
            .map(TerminalRenderer::cell_size)
            .expect("terminal renderer initialized with compositor output")
    }

    /// Resizes the output and updates the terminal and shell dimensions.
    pub(crate) fn set_output_size(
        &mut self,
        width: i32,
        height: i32,
        scale_factor: f64,
    ) -> Result<()> {
        self.output_size = (width.max(1), height.max(1));
        if let Some(viewer) = &mut self.viewer {
            if let Err(error) =
                viewer.resize(self.output_size, scale_factor, self.tty_pointer.is_some())
            {
                if self.terminal_renderer.is_none() {
                    return Err(error);
                }
                self.close_output();
            }
            if self.tty_pointer.is_some() && self.pointer_location.is_none() {
                // A previous viewer may have left a different keyboard lock state.
                let caps = self
                    .seat
                    .get_keyboard()
                    .is_some_and(|k| k.modifier_state().caps_lock);
                self.forward(crate::session::wire::Request::CapsLock(caps));
            }
        }
        if self.tty_pointer.is_some() && self.pointer_location.is_none() {
            self.pointer_location = Some((
                f64::from(width.max(1)) / 2.0 / scale_factor,
                f64::from(height.max(1)) / 2.0 / scale_factor,
            ));
        }
        self.pane_animations.clear();
        self.tab_transition = None;
        self.pending_pane_geometry = None;
        self.dragged_pane = None;
        self.resize_drag = None;
        self.drag_target_pane = None;
        self.drag_preview_area = None;
        if let Some(output) = &self.output {
            output.change_current_state(
                Some(smithay::output::Mode {
                    size: self.output_size.into(),
                    refresh: output.current_mode().map_or(60_000, |mode| mode.refresh),
                }),
                None,
                Some(smithay::output::Scale::Fractional(scale_factor)),
                None,
            );
        }
        self.arrange_layers();
        if let Some(renderer) = &mut self.terminal_renderer {
            renderer.resize(self.output_size.0, self.output_size.1);
            if let Some(splash) = &self.splash {
                renderer.start_splash(
                    self.output_size.0,
                    self.output_size.1,
                    splash.logo_step,
                    splash.star_tick,
                )?;
            }
            self.resize_terminal()?;
        }
        self.desktop.refresh();
        Ok(())
    }

    /// Registers the output and maps it into the desktop space.
    pub(crate) fn install_output(&mut self, output: Output) {
        self.desktop.map_output(&output, (0, 0));
        self.output = Some(output);
        self.desktop.refresh();
    }

    /// Installs DMA-BUF protocol state and the renderer used to validate imports.
    pub(crate) fn install_dmabuf_support(
        &mut self,
        dmabuf_state: DmabufState,
        importer: DmabufImporter,
    ) {
        self.dmabuf_state = Some(dmabuf_state);
        self.dmabuf_importer = Some(importer);
    }

    /// Advertises shared-memory formats supported by the active renderer.
    pub(crate) fn update_shm_formats(
        &mut self,
        formats: impl IntoIterator<Item = smithay::reexports::wayland_server::protocol::wl_shm::Format>,
    ) {
        self.shm_state.update_formats(formats);
    }

    /// Stores the host-window callback used to schedule a compositor frame.
    pub(crate) fn set_redraw_requester(&mut self, requester: Rc<dyn Fn(bool)>) {
        self.redraw_requester = Some(requester);
    }

    /// Requests a frame from the host window when terminal or surface content changes.
    pub(super) fn request_redraw(&self) {
        if let Some(requester) = &self.redraw_requester {
            requester(self.checkpoints.is_some() && self.attachment.is_none());
        }
    }

    /// Sends an error to the event loop and stops further processing.
    pub(crate) fn stop_with_error(&mut self, error: anyhow::Error) {
        if self.failure.is_none() {
            self.failure = Some(error);
        }
        self.stop();
    }

    /// Returns the Wayland display handle used to publish backend globals.
    pub(crate) fn display_handle(&self) -> &DisplayHandle {
        &self.display_handle
    }

    #[cfg(feature = "tty")]
    pub(crate) fn enable_software_cursor(
        &mut self,
        reload: impl Fn(&crate::config::PointerConfig) -> Result<()> + 'static,
    ) {
        self.tty_pointer = Some(Box::new(reload));
    }

    pub(crate) fn space_resize_cursor(&self) -> bool {
        let Some(location) = self.pointer_location else {
            return false;
        };
        self.space.visible
            && (matches!(self.space.drag, Some(space::Drag::Resize { .. })) || {
                let world = self.space_point(location);
                self.space
                    .at(
                        world.0,
                        world.1,
                        &self.window_panes,
                        &self.terminal_visible_panes,
                    )
                    .is_some_and(|target| self.space_resize_hit(&target, world).is_some())
            })
    }

    pub(crate) fn pointer_cursor(
        &self,
    ) -> Option<((f64, f64), smithay::input::pointer::CursorImageStatus)> {
        let location = self.pointer_location?;
        let image = if let Some(viewer) = &self.viewer {
            viewer.cursor.clone()
        } else if self.space_resize_cursor() {
            smithay::input::pointer::CursorImageStatus::Named(
                smithay::input::pointer::CursorIcon::NwseResize,
            )
        } else if self.surface_at_pointer(location).is_some()
            || self
                .seat
                .get_pointer()
                .is_some_and(|pointer| pointer.is_grabbed() && pointer.current_focus().is_some())
        {
            self.cursor_image.clone()
        } else {
            smithay::input::pointer::CursorImageStatus::default_named()
        };
        Some((location, image))
    }

    fn set_pointer_location(&mut self, location: (f64, f64)) -> (f64, f64) {
        let old = self.pointer_location.replace(location);
        if (self.tty_pointer.is_some()
            || matches!(
                self.cursor_image,
                smithay::input::pointer::CursorImageStatus::Surface(_)
            ))
            && old != Some(location)
        {
            self.request_redraw();
        }
        location
    }

    /// Returns the terminal's Smithay memory buffer when terminal rendering is ready.
    pub(crate) fn terminal_pixels(&self) -> Option<&MemoryRenderBuffer> {
        if let Some(viewer) = &self.viewer {
            return viewer.frame.as_ref().map(|frame| &frame.pixels);
        }
        self.terminal_renderer
            .as_ref()
            .map(TerminalRenderer::pixels)
    }

    /// Start the splash after the shell is ready, without delaying its startup.
    pub(in crate::compositor) fn start_splash(&mut self) -> Result<()> {
        if self.detached() {
            return Ok(());
        }
        let idle = self
            .multiplexer
            .as_ref()
            .is_some_and(Multiplexer::all_panes_closed);
        if !self.animations.enabled && !idle {
            return Ok(());
        }
        let renderer = self
            .terminal_renderer
            .as_mut()
            .context("terminal renderer not initialized")?;
        let logo_step = if self.animations.enabled { 0 } else { 4 };
        renderer.start_splash(self.output_size.0, self.output_size.1, logo_step, 0)?;
        let now = Instant::now();
        self.splash = Some(Splash {
            idle,
            started: now,
            last_frame: now,
            logo_step,
            star_tick: 0,
        });
        self.request_redraw();
        Ok(())
    }

    fn idle(&self) -> bool {
        if self.detached() {
            return self
                .multiplexer
                .as_ref()
                .is_some_and(|mux| mux.active_pane().is_none());
        }
        self.splash.as_ref().is_some_and(|s| s.idle)
    }

    fn return_to_splash(&mut self) -> Result<()> {
        self.set_app_focus(None);
        self.shell_key_repeat = None;
        self.pane_mode = None;
        self.notice = None;
        self.leader_pressed_at = None;
        self.bar_key = None;
        self.pane_repeat = None;
        self.tab_transition = None;
        self.pane_animations.clear();
        self.pending_pane_geometry = None;
        self.window_fade = None;
        if self.space.visible
            && let Some(renderer) = self.terminal_renderer.as_mut()
        {
            renderer.set_font_size(self.space.mux_font_size)?;
        }
        self.space = Default::default();
        self.start_splash()
    }

    pub(super) fn dismiss_splash(&mut self) {
        if self.splash.take().is_some() {
            if let Some(renderer) = &mut self.terminal_renderer {
                renderer.end_splash();
            }
            self.request_redraw();
        }
    }

    pub(in crate::compositor) fn animate_splash(&mut self) -> Result<()> {
        let Some(splash) = &mut self.splash else {
            return Ok(());
        };
        let now = Instant::now();
        let elapsed = now.duration_since(splash.started);
        if !splash.idle && (!self.animations.enabled || elapsed >= SPLASH_DURATION) {
            self.dismiss_splash();
            return Ok(());
        }
        let (step, star_tick) = if self.animations.enabled {
            let step = (elapsed.as_millis() / 50).min(4) as u8;
            let tick = self.star_interval.map_or(0, |interval| {
                (elapsed.as_millis() / interval.as_millis()).wrapping_mul(2) as u8
            });
            (step, tick)
        } else {
            (4, 0)
        };
        if step != splash.logo_step || star_tick != splash.star_tick {
            splash.logo_step = step;
            splash.star_tick = star_tick;
            self.terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?
                .draw_splash(step, star_tick)?;
            splash.last_frame = now;
            self.request_redraw();
        } else if !splash.idle
            && elapsed >= SPLASH_DURATION - SPLASH_FADE_DURATION
            && now.duration_since(splash.last_frame) >= Duration::from_millis(16)
        {
            splash.last_frame = now;
            self.request_redraw();
        }
        Ok(())
    }

    pub(crate) fn splash_overlay(&self) -> Option<(&MemoryRenderBuffer, (f64, f64), f32)> {
        let elapsed = self.splash.as_ref()?.started.elapsed();
        let opacity = if self.idle() {
            1.0
        } else {
            (SPLASH_DURATION.saturating_sub(elapsed).as_secs_f32()
                / SPLASH_FADE_DURATION.as_secs_f32())
            .clamp(0.0, 1.0)
        };
        let pixels = self.terminal_renderer.as_ref()?.splash_pixels()?;
        Some((
            pixels,
            (f64::from(self.output_size.0), f64::from(self.output_size.1)),
            opacity,
        ))
    }

    /// Pixel area occupied by the terminal grid before mapping it to the output.
    pub(crate) fn terminal_source_size(&self) -> (f64, f64) {
        if let Some(frame) = self.viewer.as_ref().and_then(|v| v.frame.as_ref()) {
            return (f64::from(frame.size.0), f64::from(frame.size.1));
        }
        if self.space.visible {
            return (f64::from(self.output_size.0), f64::from(self.output_size.1));
        }
        let Some(renderer) = self.terminal_renderer.as_ref() else {
            return (f64::from(self.output_size.0), f64::from(self.output_size.1));
        };
        let (cols, rows) = renderer.cell_size();
        let (width, height) = renderer.cell_pixel_size();
        (
            (usize::from(cols) * width).min(self.output_size.0 as usize) as f64,
            (usize::from(rows) * height).min(self.output_size.1 as usize) as f64,
        )
    }

    /// Vertical origin of a bar element in physical output pixels.
    pub(crate) fn bar_y(&self, height: usize) -> f64 {
        match self.bar_position {
            BarPosition::Top => 0.0,
            BarPosition::Bottom => (f64::from(self.output_size.1) - height as f64).max(0.0),
        }
    }

    /// The workspace overlay, its physical size, and fade-in opacity.
    pub(crate) fn tab_overlay(&self) -> Option<(&MemoryRenderBuffer, (usize, usize), f32)> {
        let opacity = self.bar_opacities_at(Instant::now()).0;
        let renderer = self.terminal_renderer.as_ref()?;
        let (buffer, size) = renderer.tab_pixels();
        (size.0 > 0 && opacity > 0.0).then_some((buffer, size, opacity))
    }

    /// Notice buffer, physical size, horizontal source offset, and opacity.
    pub(crate) fn notice_overlay(
        &self,
    ) -> Option<(&MemoryRenderBuffer, (usize, usize), usize, f32)> {
        let (started, _) = self.notice?;
        let (buffer, size, offset) = self.terminal_renderer.as_ref()?.notice_pixels();
        let now = Instant::now();
        let tabs = self.bar_opacities_at(now).0;
        let opacity = if self.animations.enabled {
            notice_overlay_opacity(started, now, self.pane_mode.is_some(), tabs)
        } else if self.pane_mode.is_some() {
            1.0
        } else {
            tabs
        };
        (size.0 > 0 && opacity > 0.0).then_some((buffer, size, offset, opacity))
    }

    /// Status blocks fade in while the configured gesture is held.
    pub(crate) fn status_overlay(
        &self,
    ) -> Option<(&MemoryRenderBuffer, (usize, usize), usize, f32)> {
        let opacity = self.bar_opacities_at(Instant::now()).1;
        let (buffer, size, offset) = self.terminal_renderer.as_ref()?.status_pixels();
        (size.0 > 0 && opacity > 0.0).then_some((buffer, size, offset, opacity))
    }

    /// Returns the logical size of an output mapped into the compositor space.
    pub(crate) fn output_geometry_size(&self, output: &Output) -> Option<Size<i32, Logical>> {
        self.desktop
            .output_geometry(output)
            .map(|geometry| geometry.size)
    }

    /// Completes frame callbacks and flushes Wayland clients after presenting output.
    pub(crate) fn send_frame_callbacks(&mut self, output: &Output) {
        {
            let map = smithay::desktop::layer_map_for_output(output);
            for layer in map.layers() {
                layer.send_frame(
                    output,
                    self.start_time.elapsed(),
                    Some(Duration::ZERO),
                    |_, _| Some(output.clone()),
                );
            }
        }
        for window in self.desktop.elements() {
            window.send_frame(
                output,
                self.start_time.elapsed(),
                Some(std::time::Duration::ZERO),
                |_, _| Some(output.clone()),
            );
        }
        if let smithay::input::pointer::CursorImageStatus::Surface(surface) = &self.cursor_image {
            smithay::desktop::utils::send_frames_surface_tree(
                surface,
                output,
                self.start_time.elapsed(),
                Some(std::time::Duration::ZERO),
                |_, _| Some(output.clone()),
            );
        }
        self.desktop.refresh();
        self.popups.cleanup();
        if self
            .popup_grab
            .as_ref()
            .is_some_and(|grab| grab.has_ended())
        {
            self.release_popup_grab(None);
            if let Some(keyboard) = self.seat.get_keyboard() {
                let focus = self.layer_focus.clone().or_else(|| self.app_focus.clone());
                keyboard.set_focus(self, focus, smithay::utils::SERIAL_COUNTER.next_serial());
            }
        }
        let _ = self.display_handle.flush_clients();
    }

    /// Stops the compositor event loop when the host output closes.
    pub(crate) fn stop(&mut self) {
        self.stopped = true;
    }
}
