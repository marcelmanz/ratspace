//! Smithay protocol handler implementations for compositor state.

use smithay::{
    backend::allocator::dmabuf::Dmabuf,
    delegate_compositor, delegate_cursor_shape, delegate_data_device, delegate_dmabuf,
    delegate_output, delegate_seat, delegate_shm, delegate_viewporter, delegate_xdg_shell,
    desktop::Window,
    input::{Seat, SeatHandler, SeatState},
    reexports::wayland_server::{
        Client, Resource,
        backend::{ClientData, ClientId, DisconnectReason},
        protocol::{wl_buffer, wl_output::WlOutput, wl_surface::WlSurface},
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        output::OutputHandler,
        selection::data_device::{
            ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            set_data_device_focus,
        },
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
        },
        shm::{ShmHandler, ShmState},
    },
};

use crate::multiplexer::Multiplexer;

use super::State;

impl State {
    /// Find the shell that launched a Wayland client by walking its process ancestry.
    fn pane_for_process(&self, mut pid: u32) -> Option<crate::multiplexer::PaneId> {
        let mux = self.multiplexer.as_ref()?;
        while pid > 1 {
            if let Some(pane) = mux
                .pane_ids()
                .find(|id| mux.pane(*id).and_then(|pane| pane.process_id()) == Some(pid))
            {
                return Some(pane);
            }
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            let parent = status
                .lines()
                .find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u32>().ok())?;
            if parent == pid {
                break;
            }
            pid = parent;
        }
        None
    }
}

/// Releases client buffer resources when their Wayland buffers are destroyed.
impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

/// Implements surface lifecycle and damage tracking for Wayland clients.
impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        smithay::backend::renderer::utils::on_commit_buffer_handler::<Self>(surface);
        self.commit_layer(surface);
        if !smithay::wayland::compositor::is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self.desktop.elements().find(|window| {
                window
                    .toplevel()
                    .is_some_and(|toplevel| toplevel.wl_surface() == &root)
            }) {
                window.on_commit();
            }
        }
        let pane_size = if self.space.visible {
            self.space_app_bounds(surface).map(|(_, size)| size)
        } else {
            self.window_pane_id(surface)
                .and_then(|pane_id| self.pane_bounds_target(pane_id).map(|(_, size)| size))
        };
        super::xdg_shell::handle_commit(
            &self.desktop,
            surface,
            pane_size,
            self.space.resizing_app() == Some(surface),
        );
        self.desktop.refresh();
        self.request_redraw();
    }
}

/// Provides shared-memory buffers to Wayland clients.
impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

/// Tracks clients that bind the compositor's output.
impl OutputHandler for State {
    fn output_bound(&mut self, _output: smithay::output::Output, _wl_output: WlOutput) {}
}

/// Routes the Wayland keyboard seat for app focus and shell input.
impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|surface| self.display_handle.get_client(surface.id()).ok());
        set_data_device_focus(&self.display_handle, seat, client);
    }

    #[cfg(feature = "tty")]
    fn led_state_changed(&mut self, _: &Seat<Self>, leds: smithay::input::keyboard::LedState) {
        for keyboard in &mut self.keyboards {
            keyboard.led_update(leds.into());
        }
    }

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.cursor_image = image;
        self.request_redraw();
    }
}

impl smithay::wayland::tablet_manager::TabletSeatHandler for State {}
delegate_cursor_shape!(State);

/// Stores surface bookkeeping for each connected Wayland client.
#[derive(Default)]
pub(super) struct ClientState {
    /// Smithay state associated with the client's compositor surfaces.
    compositor_state: CompositorClientState,
}

/// Receives Wayland client connection and disconnection notifications.
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

// These macros connect the handlers above to Smithay's Wayland protocol dispatchers.
delegate_compositor!(State);
delegate_shm!(State);
delegate_dmabuf!(State);
delegate_seat!(State);
delegate_output!(State);
delegate_xdg_shell!(State);
delegate_data_device!(State);
delegate_viewporter!(State);

/// Handles client initiated drag-and-drop requests.
impl ClientDndGrabHandler for State {}

/// Handles compositor initiated drag-and-drop requests.
impl ServerDndGrabHandler for State {}

/// Exposes the Wayland clipboard and data device manager.
impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

/// Imports client DMA-BUFs into the renderer before accepting them as Wayland buffers.
impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        self.dmabuf_state
            .as_mut()
            .expect("DMA-BUF state is installed with the output backend")
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        if self
            .dmabuf_importer
            .as_ref()
            .is_some_and(|importer| importer(&dmabuf))
        {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

/// Implements the XDG shell lifecycle for native Wayland application windows.
impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let wl_surface = surface.wl_surface().clone();
        let pid = wl_surface
            .client()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .and_then(|credentials| u32::try_from(credentials.pid).ok())
            .filter(|pid| *pid > 0);
        self.api.register_app(wl_surface.clone(), pid);
        let pane_id = pid
            .and_then(|pid| self.pane_for_process(pid))
            .or_else(|| self.multiplexer.as_ref().map(Multiplexer::active_pane_id));
        let location = pane_id
            .and_then(|pane_id| {
                self.pane_bounds_target(pane_id)
                    .map(|(location, _)| location)
            })
            .unwrap_or((0, 0));
        let window = Window::new_wayland_window(surface.clone());
        self.desktop.map_element(window, location, true);
        if let Some(pane_id) = pane_id {
            self.api.record(
                pane_id,
                "Window opened",
                &format!("app-{}", self.api.app_number(&wl_surface)),
            );
            self.terminal_visible_panes.remove(&pane_id);
            self.window_panes.push((wl_surface.clone(), pane_id));
            if self.space.visible {
                self.space_register_app(wl_surface.clone(), pane_id);
            }
        }
        if self.space.visible {
            if pane_id
                .is_some_and(|id| self.space.focus == Some(super::space::Target::Terminal(id)))
            {
                self.space_focus(Some(super::space::Target::App(wl_surface)));
            }
        } else {
            self.set_app_focus(Some(wl_surface));
        }
        self.desktop.refresh();
        let result = if self.space.visible {
            self.update_space_placements(true)
        } else {
            self.redraw_terminal()
        };
        if let Err(error) = result {
            self.stop_with_error(error.context("hide shell behind graphical app"));
            return;
        }
        self.request_redraw();
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        self.position_popup(&surface, positioner);
        if let Err(error) = self.popups.track_popup(surface.into()) {
            eprintln!("ratspace: cannot track popup: {error}");
        }
    }

    fn grab(
        &mut self,
        surface: PopupSurface,
        seat: smithay::reexports::wayland_server::protocol::wl_seat::WlSeat,
        serial: smithay::utils::Serial,
    ) {
        self.grab_popup(surface, seat, serial);
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.request_redraw();
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        self.position_popup(&surface, positioner);
        surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let wl_surface = surface.wl_surface();
        let number = self.api.app_number(wl_surface);
        self.api.unregister_app(wl_surface);
        let pane = self
            .window_panes
            .iter()
            .find_map(|(window, pane)| (window == wl_surface).then_some(*pane));
        if let Some(id) = pane {
            self.api
                .record(id, "Window closed", &format!("app-{number}"));
        }
        let was_space_focus =
            self.space.focus == Some(super::space::Target::App(wl_surface.clone()));
        let was_app_focus = self
            .app_focus
            .as_ref()
            .is_some_and(|focus| self.app_root_surface(focus) == *wl_surface);
        self.space
            .forget(&super::space::Target::App(wl_surface.clone()));
        self.window_panes
            .retain(|(window_surface, _)| window_surface != wl_surface);
        let window = self
            .desktop
            .elements()
            .find(|window| {
                window
                    .toplevel()
                    .is_some_and(|toplevel| toplevel.wl_surface() == wl_surface)
            })
            .cloned();
        if let Some(window) = window {
            self.desktop.unmap_elem(&window);
        }
        if was_app_focus {
            self.set_app_focus(None);
        }
        self.desktop.refresh();
        if let Some(pane) = pane
            && self.closing_panes.contains(&pane)
            && !self.window_panes.iter().any(|(_, id)| *id == pane)
        {
            if let Err(error) = self.finish_close_pane(pane) {
                self.stop_with_error(error.context("finish closing pane"));
            }
            return;
        }
        if was_space_focus {
            let target = self
                .focused_window_for_active_pane()
                .map(super::space::Target::App)
                .or_else(|| pane.map(super::space::Target::Terminal));
            self.space.selected = target.clone();
            self.space_focus(target);
        } else if was_app_focus && !self.space.visible {
            self.set_app_focus(self.focused_window_for_active_pane());
        }
        if let Err(error) = self.redraw_terminal() {
            self.stop_with_error(error.context("restore shell after graphical app closed"));
            return;
        }
        self.request_redraw();
    }
}
