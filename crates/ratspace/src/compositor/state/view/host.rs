//! Accept one interactive viewer. Malformed packets, a crashed window or a
//! stalled consumer must never block PTYs or terminate the session.
use super::{State, surface::ViewSurface};
use crate::{
    output::shared::{self, gpu::Readback},
    session::{
        Info,
        wire::{self, Pointer, Reply, Request},
    },
};
use anyhow::{Context, Result, anyhow, ensure};
use rustix::net::{SocketFlags, accept_with};
use smithay::{
    backend::{input::KeyState, renderer::Renderer},
    input::pointer::{CursorIcon, CursorImageStatus},
    output::Output,
    reexports::calloop::{
        EventLoop, Interest, LoopHandle, Mode, PostAction,
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
};
use std::{
    cell::RefCell,
    collections::HashSet,
    io,
    net::Shutdown,
    os::{fd::AsFd, unix::net::UnixStream},
    sync::Arc,
    time::{Duration, Instant},
};

pub(in crate::compositor::state) struct Attachment {
    socket: Arc<UnixStream>,
    buttons: HashSet<u32>,
    cursor: Option<CursorIcon>,
    pub(in crate::compositor::state) surface: Option<RefCell<ViewSurface>>,
    resize: Option<(i32, i32, f64)>,
    refresh_mhz: u32,
    render_node: Option<u64>,
    tty: bool,
    switching: bool,
    pending: bool,
    dirty: bool,
    stats: FrameStats,
}

// Cumulative counters only. No sampling loop or per-frame logging.
#[derive(Default, serde::Serialize)]
struct FrameStats {
    sent: u64,
    unchanged: u64,
    backpressured: u64,
    render_us: u64,
}

impl State {
    pub(in crate::compositor::state) fn frame_rate_mhz(&self) -> u32 {
        self.attachment
            .as_ref()
            .map_or(60_000, |peer| peer.refresh_mhz)
            .min(u32::from(self.max_fps) * 1000)
    }

    pub(in crate::compositor::state) fn frame_stats(&self) -> serde_json::Value {
        let Some(peer) = &self.attachment else {
            return serde_json::json!({"attached":false});
        };
        let path = peer
            .surface
            .as_ref()
            .map(|surface| match &*surface.borrow() {
                ViewSurface::Software(_) => "software",
                ViewSurface::Direct(_) => "dmabuf",
                ViewSurface::Readback(_) => "gpu-readback",
            });
        serde_json::json!({
            "attached": true,
            "path": path,
            "frames": peer.stats,
            "refresh_mhz": peer.refresh_mhz,
            "frame_limit_mhz": self.frame_rate_mhz(),
        })
    }

    pub(in crate::compositor) fn listen_for_viewer(
        event_loop: &EventLoop<'static, State>,
        info: &Info,
    ) -> Result<()> {
        let handle = event_loop.handle();
        let weak = handle.downgrade();
        let listener = wire::listen(info)?;
        handle
            .insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                move |_, listener, state| {
                    if let Ok(fd) =
                        accept_with(&**listener, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC)
                        && let Some(handle) = weak.upgrade()
                        && let Err(error) = state.accept_viewer(&handle, UnixStream::from(fd))
                    {
                        eprintln!("ratspace: accept viewer: {error:#}");
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|error| anyhow!("watch viewer socket: {error:?}"))?;
        Ok(())
    }

    fn accept_viewer(
        &mut self,
        handle: &LoopHandle<'static, State>,
        socket: UnixStream,
    ) -> Result<()> {
        if self.attachment.is_some() {
            wire::send(&socket, &Reply::Busy, None)?;
            return Ok(());
        }
        let socket = Arc::new(socket);
        wire::send(&socket, &Reply::Hello(wire::VERSION), None)?;
        let weak = Arc::downgrade(&socket);
        handle
            .insert_source(
                Timer::from_duration(Duration::from_secs(10)),
                move |_, _, state| {
                    if state.detached() && weak.upgrade().is_some_and(|peer| state.is_viewer(&peer))
                    {
                        state.detach_viewer();
                    }
                    TimeoutAction::Drop
                },
            )
            .map_err(|e| anyhow!("watch viewer handshake: {e:?}"))?;
        let peer = socket.clone();
        handle
            .insert_source(
                Generic::new(socket.try_clone()?, Interest::READ, Mode::Level),
                move |_, _, state| {
                    for _ in 0..32 {
                        if state.stopped || !state.is_viewer(&peer) {
                            return Ok(PostAction::Remove);
                        }
                        let packet = match wire::receive(&peer) {
                            Ok((packet, _)) => packet,
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                state.detach_viewer();
                                return Ok(PostAction::Remove);
                            }
                        };
                        if let Err(error) = state.handle_viewer(packet) {
                            eprintln!("ratspace: viewer: {error:#}");
                            state.detach_viewer();
                            return Ok(PostAction::Remove);
                        }
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| anyhow!("watch viewer input: {e:?}"))?;
        self.status_provider = Self::start_status(handle, &self.bar_command);
        self.attachment = Some(Attachment {
            socket,
            buttons: HashSet::new(),
            cursor: Some(CursorIcon::Default),
            surface: None,
            resize: None,
            refresh_mhz: 60_000,
            render_node: None,
            tty: false,
            switching: false,
            pending: false,
            dirty: false,
            stats: FrameStats::default(),
        });
        Ok(())
    }

    pub(in crate::compositor::state) fn switch_session(
        &mut self,
        socket: UnixStream,
        visit: bool,
    ) -> Result<()> {
        ensure!(!self.detached(), "this session has no viewer");
        let peer = self.attachment.as_mut().unwrap();
        ensure!(!peer.switching, "a session switch is already in progress");
        // The viewer owns the window or VT. Pass the live connection to it
        // and let its normal disconnect release our input and frame buffers.
        let mode = if visit { Reply::Visit } else { Reply::Switch };
        wire::send(&peer.socket, &mode, Some(socket.as_fd()))?;
        peer.switching = true;
        Ok(())
    }

    pub(in crate::compositor::state) fn reload_viewer_pointer(&self) -> Result<()> {
        if let Some(viewer) = &self.attachment
            && viewer.tty
            && !viewer.switching
        {
            wire::send(&viewer.socket, &Reply::ReloadPointer, None)?;
        }
        Ok(())
    }

    pub(in crate::compositor::state) fn request_host_png(&self, fd: impl AsFd) {
        if let Some(peer) = &self.attachment {
            let _ = wire::send(&peer.socket, &Reply::ReadHostPng, Some(fd.as_fd()));
        }
    }

    fn is_viewer(&self, peer: &Arc<UnixStream>) -> bool {
        self.attachment
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(&a.socket, peer))
    }

    fn handle_viewer(&mut self, request: Request) -> Result<()> {
        if matches!(
            &request,
            Request::Key { .. }
                | Request::Pointer(Pointer::Button(_) | Pointer::Scroll(_) | Pointer::PinchEnd(_))
        ) {
            self.schedule_save();
        }
        let attachment = self.attachment.as_mut().unwrap();
        match request {
            Request::Resize {
                width,
                height,
                scale,
                tty,
                render_node,
                refresh_mhz,
                clipboard_offers,
            } => {
                shared::check_size(width, height)?;
                ensure!(width >= 320 && height >= 200, "viewer resolution too small");
                ensure!((0.5..=8.).contains(&scale), "invalid display scale");
                if clipboard_offers && !tty {
                    wire::send(&attachment.socket, &Reply::ClipboardOffers, None)?;
                }
                if attachment.surface.is_none() {
                    attachment.render_node = render_node;
                }
                attachment.refresh_mhz = match refresh_mhz {
                    10_000..=1_000_000 => refresh_mhz,
                    _ => 60_000, // Older viewers omit the refresh rate.
                };
                attachment.tty = tty;
                attachment.resize = Some((width, height, scale));
                self.request_redraw();
            }
            Request::Close => {
                if self.detach_on_close || attachment.switching {
                    self.detach_viewer();
                } else {
                    self.quit_session();
                }
            }
            Request::SwitchFailed => attachment.switching = false,
            Request::RejectGpu => {
                ensure!(
                    attachment.pending
                        && attachment
                            .surface
                            .as_ref()
                            .is_some_and(|s| matches!(*s.borrow(), ViewSurface::Direct(_))),
                    "unexpected GPU rejection"
                );
                let gpu = self.session_gpu.as_ref().context("no session GPU")?;
                let output = self.output.as_ref().context("missing output")?;
                let surface = Readback::new(gpu, output, self.output_size)?;
                attachment.surface = Some(RefCell::new(ViewSurface::Readback(surface)));
                attachment.render_node = None;
                attachment.pending = false;
                attachment.dirty = false;
                self.request_redraw();
            }
            Request::Ready => {
                ensure!(attachment.pending, "unexpected frame acknowledgement");
                attachment.pending = false;
                // The frame timer already fired while the viewer was reading.
                // Reuse that tick instead of waiting a second refresh period.
                if std::mem::take(&mut attachment.dirty)
                    && let Some(output) = self.output.clone()
                {
                    self.render_view(&output)?;
                }
            }
            Request::HostSelection { png, text } => self.offer_host_selection(png, text),
            Request::Clipboard => {
                let peer = Arc::downgrade(&attachment.socket);
                self.install_viewer_clipboard(peer)
            }
            Request::Focus(focused) => {
                if !focused {
                    self.release_buttons();
                }
                self.host_focus(focused);
            }
            Request::CapsLock(caps) => self.apply_caps_lock(caps),
            Request::Key {
                code,
                pressed,
                time,
            } => {
                ensure!((8..=768 + 8).contains(&code), "invalid keycode");
                let key_state = if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                };
                if self.cast_key(code, pressed) {
                    self.sync_viewer_cursor()?;
                    return Ok(());
                }
                self.process_key(code.into(), key_state, time, false);
                if self.hovered_terminal.is_some() {
                    self.sync_viewer_cursor()?;
                }
                self.display_handle.flush_clients()?;
            }
            Request::Pointer(pointer) => {
                if self.cast_pointer(&pointer) {
                    self.sync_viewer_cursor()?;
                    return Ok(());
                }
                let attachment = self.attachment.as_mut().unwrap();
                if let Pointer::Button(event) = &pointer {
                    if event.data.pressed {
                        ensure!(attachment.buttons.len() < 32, "too many pressed buttons");
                        attachment.buttons.insert(event.data.code);
                    } else {
                        attachment.buttons.remove(&event.data.code);
                    }
                }
                self.process_input_event(pointer.event());
                self.sync_viewer_cursor()?;
            }
        }
        Ok(())
    }

    pub(in crate::compositor::state) fn quit_session(&mut self) {
        if let Some(peer) = &self.attachment {
            // Skip the detach animation on a normal quit.
            let _ = wire::send(&peer.socket, &Reply::Quit, None);
        }
        self.discard_checkpoint = (self.startup_splash || self.splash.is_some())
            && self
                .multiplexer
                .as_ref()
                .is_some_and(|mux| mux.panes().nth(1).is_none());
        self.stop();
    }

    fn release_buttons(&mut self) {
        let Some(attachment) = self.attachment.as_mut() else {
            return;
        };
        // A synthetic release on focus loss must never activate a hyperlink.
        if self.selecting.take().is_some() {
            attachment.buttons.remove(&0x110);
            self.space.pointer_to_app.remove(&0x110);
        }
        for code in std::mem::take(&mut attachment.buttons) {
            self.process_input_event(Pointer::button(0, code, false).event());
        }
    }

    pub(in crate::compositor::state) fn detach_viewer(&mut self) -> bool {
        if self.attachment.is_none() {
            return false;
        }
        self.release_buttons();
        self.host_focus(false);
        self.cast.stop();
        self.remove_viewer_clipboard();
        if let Some(writer) = &mut self.checkpoints {
            writer.due = Some(std::time::Instant::now());
        }
        let attachment = self.attachment.take().unwrap();
        let _ = attachment.socket.shutdown(Shutdown::Both);
        drop(attachment);
        // Let the next attached session receive desktop messages. History
        // belongs to this host and survives the viewer going away.
        self.viewer_left_inbox();
        self.inbox.hide_banners();
        self.status_provider = None;
        self.status_blocks.clear();
        self.status_ready_at = None;
        self.dismiss_splash();
        self.wallpaper.image = None;
        if let Some(renderer) = &mut self.terminal_renderer {
            renderer.release_frames();
        }
        if let Some(gpu) = &self.session_gpu {
            // There may be no next frame to retire these two large targets.
            let _ = gpu.renderer.borrow_mut().cleanup_texture_cache();
        }
        // The next viewer may have a different keyboard and pointer. A modal
        // grab left behind would also block control through the workspace API.
        self.pane_mode = None;
        self.pane_repeat = None;
        self.notice = None;
        self.tab_notice = None;
        self.bar_animation = Default::default();
        self.bar_key = None;
        self.leader_pressed_at = None;
        self.tab_swipe = Default::default();
        self.terminal_scroll = Default::default();
        self.space.drag = None;
        self.space.last_blank_click = None;
        self.space.pointer_to_app.clear();
        self.space.pinch_scale = None;
        self.space.pinch_remainder = 0.;
        self.space.wheel_zoom_remainder = 0.;
        self.space.pending_zoom = 0.;
        self.space.terminal_entrances.clear();
        self.space.exits.clear();
        self.terminal_mouse_button = None;
        self.dragged_pane = None;
        self.drag_preview_area = None;
        self.drag_target_pane = None;
        self.resize_drag = None;
        self.cancel_link();
        self.space.snapshots = None;
        self.pointer_location = None;
        self.pane_animations.clear();
        self.floating_exit = None;
        self.tab_transition = None;
        self.window_fade = None;
        if self.space.visible
            && let Err(e) = self.animate_space()
        {
            eprintln!("ratspace: finish Space transition: {e:#}");
        }
        true
    }

    fn sync_viewer_cursor(&mut self) -> Result<()> {
        let icon = match self.pointer_cursor() {
            Some((_, CursorImageStatus::Named(icon))) => Some(icon),
            Some(_) => None,
            None => Some(CursorIcon::Default),
        };
        if let Some(peer) = &mut self.attachment
            && peer.cursor != icon
        {
            peer.cursor = icon;
            wire::send(
                &peer.socket,
                &Reply::Cursor(icon.map(|icon| icon.name().to_owned())),
                None,
            )?;
        }
        Ok(())
    }

    pub(crate) fn present_view(&mut self, output: &Output) {
        if let Err(e) = self.render_view(output) {
            eprintln!("ratspace: present viewer frame: {e:#}");
            self.detach_viewer();
        }
    }

    fn render_view(&mut self, output: &Output) -> Result<()> {
        let Some(peer) = self.attachment.as_mut() else {
            return Ok(());
        };
        if peer.pending {
            peer.stats.backpressured += 1;
            peer.dirty = true;
            return Ok(());
        }
        if let Some((width, height, scale)) = peer.resize.take() {
            let first = peer.surface.is_none();
            if first
                || self.output_size != (width, height)
                || output.current_scale().fractional_scale() != scale
            {
                let node = peer.render_node;
                let surface = self.new_view_surface(output, (width, height), node)?;
                let peer = self.attachment.as_mut().unwrap();
                if !matches!(surface, ViewSurface::Direct(_)) {
                    peer.render_node = None;
                }
                peer.surface = Some(RefCell::new(surface));
                if first {
                    let tty = peer.tty;
                    self.activate_notifications(tty);
                    self.wallpaper.load_or_warn();
                }
                self.set_output_size(width, height, scale)?;
                if first {
                    self.notify_history_open_error();
                    self.show_return_hint();
                }
                if first
                    && (std::mem::take(&mut self.startup_splash)
                        || self
                            .multiplexer
                            .as_ref()
                            .is_some_and(crate::multiplexer::Multiplexer::all_panes_closed))
                {
                    self.start_splash()?;
                }
            }
        }
        let start = Instant::now();
        self.prepare_frame()?;
        self.sync_viewer_cursor()?;
        let Some(peer) = &self.attachment else {
            return Ok(());
        };
        if let Some(surface) = &peer.surface {
            let pending = surface.borrow_mut().present(self, output, &peer.socket)?;
            let peer = self.attachment.as_mut().unwrap();
            peer.pending = pending;
            peer.stats.render_us += start.elapsed().as_micros() as u64;
            if pending {
                peer.stats.sent += 1;
            } else {
                peer.stats.unchanged += 1;
            }
            if self.cast.active() {
                self.present_cast(pending);
            }
        }
        Ok(())
    }
}
