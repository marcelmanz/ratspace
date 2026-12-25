//! Keyboard routing and focus transitions between pane shells and app surfaces.

use anyhow::Result;
use smithay::{
    backend::input::{KeyState, Keycode},
    input::keyboard::FilterResult,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::SERIAL_COUNTER,
};

use crate::{
    compositor::input as compositor_input,
    multiplexer::{Multiplexer, MultiplexerAction, PaneId},
    terminal::input,
};

use super::{PaneMode, State};

impl State {
    pub(super) fn focused_pane_id(&self) -> Option<PaneId> {
        if self.app_focus.is_some() || self.layer_focus.is_some() {
            return None;
        }
        let mux = self.multiplexer.as_ref()?;
        let id = mux.active_pane_id();
        if self.space.visible && self.space.focus != Some(super::space::Target::Terminal(id)) {
            return None;
        }
        mux.pane(id)?.is_open().then_some(id)
    }

    /// Deliver both initial and repeated keys through the same focus checks.
    pub(super) fn send_pane_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> Result<Option<PaneId>> {
        let Some(id) = self.focused_pane_id() else {
            return Ok(None);
        };
        let Some(pane) = self
            .multiplexer
            .as_mut()
            .and_then(Multiplexer::active_pane_mut)
        else {
            return Ok(None);
        };
        if let Some(terminal) = pane.terminal_mut() {
            let Some(bytes) = input::encode_key(event, terminal) else {
                return Ok(None);
            };
            let scrolled = terminal.scroll_to_bottom();
            pane.write_to_shell(&bytes)?;
            if scrolled {
                self.redraw_terminal()?;
                self.request_redraw();
            }
        } else {
            pane.component_event(crossterm::event::Event::Key(event));
        }
        Ok(Some(id))
    }

    /// Focuses the next pane's app, or returns to its shell.
    pub(super) fn focus_next_pane(&mut self) -> Result<()> {
        let scrolling = self.multiplexer.as_ref().is_some_and(|multiplexer| {
            multiplexer.layout_mode() == crate::multiplexer::LayoutMode::Scrolling
        });
        if scrolling {
            self.begin_pane_animation();
        }
        let changed = self
            .multiplexer
            .as_mut()
            .is_some_and(Multiplexer::focus_next_pane);
        if scrolling && changed {
            self.finish_pane_animation();
            self.resize_terminal()?;
        } else if scrolling {
            self.pending_pane_geometry = None;
        }
        self.update_pane_focus(changed)
    }

    /// Focuses the previous pane's app, or returns to its shell.
    pub(super) fn focus_previous_pane(&mut self) -> Result<()> {
        let scrolling = self.multiplexer.as_ref().is_some_and(|multiplexer| {
            multiplexer.layout_mode() == crate::multiplexer::LayoutMode::Scrolling
        });
        if scrolling {
            self.begin_pane_animation();
        }
        let changed = self
            .multiplexer
            .as_mut()
            .is_some_and(Multiplexer::focus_previous_pane);
        if scrolling && changed {
            self.finish_pane_animation();
            self.resize_terminal()?;
        } else if scrolling {
            self.pending_pane_geometry = None;
        }
        self.update_pane_focus(changed)
    }

    /// Focuses the active pane's app or shell after pane navigation.
    fn update_pane_focus(&mut self, pane_changed: bool) -> Result<()> {
        if !pane_changed {
            return Ok(());
        }
        let surface = self.focused_window_for_active_pane();
        let focus_changed = self.app_focus != surface;
        if focus_changed {
            self.set_app_focus(surface);
        }
        if pane_changed || focus_changed {
            self.redraw_terminal()?;
            self.request_redraw();
        }
        Ok(())
    }

    /// Returns the most recently created app surface assigned to the active pane.
    fn focused_window_in_active_pane(&self) -> Option<WlSurface> {
        let active_pane = self.multiplexer.as_ref()?.active_pane_id();
        self.window_panes
            .iter()
            .rev()
            .find_map(|(surface, pane)| (*pane == active_pane).then(|| surface.clone()))
    }

    /// Toggles keyboard focus between the active pane's app and its shell.
    fn toggle_terminal_focus(&mut self) -> Result<()> {
        if let Some(surface) = self
            .app_focus
            .as_ref()
            .map(|surface| self.app_root_surface(surface))
        {
            if let Some(pane) = self.window_pane_id(&surface) {
                self.begin_window_fade(surface, pane, 1.0);
                self.terminal_visible_panes.insert(pane);
            }
            self.set_app_focus(None);
        } else if let Some(surface) = self.focused_window_in_active_pane() {
            if let Some(pane) = self.window_pane_id(&surface) {
                self.begin_window_fade(surface.clone(), pane, 0.0);
                self.terminal_visible_panes.remove(&pane);
            }
            self.set_app_focus(Some(surface));
        } else {
            return Ok(());
        }
        self.redraw_terminal()?;
        self.request_redraw();
        Ok(())
    }

    /// Routes keyboard events to the focused Wayland app or the shell.
    pub(crate) fn process_input_event<I: smithay::backend::input::InputBackend>(
        &mut self,
        event: smithay::backend::input::InputEvent<I>,
    ) {
        use smithay::backend::input::{InputEvent, KeyboardKeyEvent};
        if matches!(&event, InputEvent::Keyboard { event } if event.state() == KeyState::Pressed) {
            self.sync_host_caps_lock();
        }
        let _ = self.process_input_event_inner(event, false);
        // Pointer events can return early from the dispatcher without a redraw.
        let _ = self.display_handle.flush_clients();
    }

    /// Routes TTY keyboard events and returns a requested virtual terminal switch.
    #[cfg(feature = "tty")]
    pub(crate) fn process_tty_input_event(
        &mut self,
        event: smithay::backend::input::InputEvent<
            smithay::backend::libinput::LibinputInputBackend,
        >,
    ) -> Option<u8> {
        use smithay::{backend::input::InputEvent, reexports::input::DeviceCapability};

        match event {
            InputEvent::DeviceAdded { mut device }
                if device.has_capability(DeviceCapability::Keyboard) =>
            {
                if let Some(keyboard) = self.seat.get_keyboard() {
                    device.led_update(keyboard.led_state().into());
                }
                self.keyboards.push(device);
                return None;
            }
            InputEvent::DeviceRemoved { device } => {
                self.keyboards.retain(|keyboard| *keyboard != device);
                return None;
            }
            _ => {}
        }
        let vt_switch = self.process_input_event_inner(event, true);
        let _ = self.display_handle.flush_clients();
        vt_switch
    }

    fn process_input_event_inner<I: smithay::backend::input::InputBackend>(
        &mut self,
        event: smithay::backend::input::InputEvent<I>,
        allow_vt_switch: bool,
    ) -> Option<u8> {
        use smithay::backend::input::{
            ButtonState, Event, InputEvent, KeyboardKeyEvent, PointerButtonEvent,
        };

        if self.viewer.is_some() {
            if let InputEvent::Keyboard { event } = event {
                return self.process_key(
                    event.key_code(),
                    event.state(),
                    event.time() as u32,
                    allow_vt_switch,
                );
            }
            self.forward_pointer(event);
            return None;
        }
        if self.idle() && !matches!(&event, InputEvent::Keyboard { .. }) {
            return None;
        }
        if !self.idle()
            && matches!(&event, InputEvent::PointerButton { event } if event.state() == ButtonState::Pressed)
        {
            self.dismiss_splash();
        }

        if matches!(&event, InputEvent::PointerButton { event }
            if event.button_code() == 0x110 && event.state() == ButtonState::Released)
            && self.selecting.take().is_some()
        {
            self.space.pointer_to_app.remove(&0x110);
            return None;
        }
        let event = self.process_overlay_pointer(event)?;
        let event = self.process_layer_pointer(event)?;
        let event = if self.space.visible {
            self.process_space_pointer(event)?
        } else {
            event
        };
        let event = self.process_pointer(event)?;
        let InputEvent::Keyboard { event, .. } = event else {
            return None;
        };
        self.process_key(
            event.key_code(),
            event.state(),
            Event::time(&event) as u32,
            allow_vt_switch,
        )
    }

    pub(super) fn process_key(
        &mut self,
        key_code: Keycode,
        key_state: KeyState,
        time: u32,
        allow_vt_switch: bool,
    ) -> Option<u8> {
        use crossterm::event::KeyCode;

        if self.viewer.is_some() {
            return self.forward_key(key_code, key_state, time, allow_vt_switch);
        }
        let serial = SERIAL_COUNTER.next_serial();
        let keyboard = self.seat.get_keyboard().expect("keyboard was created");
        // Defer focus changes until Smithay finishes dispatching the key event.
        let mut component = None;
        let mut binding_action = None;
        let mut vt_switch = None;
        let mut splash_key = None;
        keyboard.input::<(), _>(
            self,
            key_code,
            key_state,
            serial,
            time,
            |state, modifiers, sym| {
                let held = compositor_input::held_modifiers(modifiers);
                let down = held.contains(state.bindings.multiplexer.leader);
                let was_down = state.leader_pressed_at.is_some();
                if key_state == KeyState::Released
                    && state.bar_key.is_some_and(|(key, _)| key == key_code)
                {
                    state.bar_key = None;
                }
                let mut bar_key_pressed = false;
                if key_state == KeyState::Pressed {
                    let key = sym
                        .raw_latin_sym_or_raw_current_sym()
                        .and_then(compositor_input::crossterm_key);
                    if let Some(binding) = state.bindings.multiplexer.keys.iter().find(|binding| {
                        binding.action == MultiplexerAction::ShowBar
                            && compositor_input::key_modifier(binding.key).is_none()
                            && Some(binding.key) == key
                            && held.contains(binding.modifiers)
                    }) {
                        state.bar_key = Some((key_code, binding.modifiers));
                        bar_key_pressed = true;
                    }
                }
                let show_status = state.bindings.multiplexer.keys.iter().any(|binding| {
                    binding.action == MultiplexerAction::ShowBar
                        && compositor_input::key_modifier(binding.key)
                            .is_some_and(|modifier| held.contains(binding.modifiers | modifier))
                }) || state
                    .bar_key
                    .is_some_and(|(_, required)| held.contains(required));
                let leader_changed = down != was_down;
                let status_changed = state.set_bar_status(show_status);
                if leader_changed {
                    state.set_leader_down(down);
                }
                if leader_changed || status_changed {
                    if let Err(error) = state.redraw_terminal() {
                        state.stop_with_error(error);
                    }
                    state.request_redraw();
                }
                // Re-resolve the held key when Shift or a lock changes mid-repeat.
                let symbol = sym.modified_sym();
                let key_event = |symbol| {
                    let key = compositor_input::crossterm_key(symbol)?;
                    let mut event = crossterm::event::KeyEvent::new(key, held);
                    event.state.set(
                        crossterm::event::KeyEventState::CAPS_LOCK,
                        modifiers.caps_lock,
                    );
                    Some(event)
                };
                if symbol.is_modifier_key()
                    && let Some(repeat) = &mut state.shell_key_repeat
                {
                    let event = keyboard.with_pressed_keysyms(|keys| {
                        keys.into_iter()
                            .find(|key| key.raw_code() == repeat.key_code)
                            .and_then(|key| key_event(key.modified_sym()))
                    });
                    if let Some(event) = event {
                        repeat.event = event;
                    } else {
                        state.shell_key_repeat = None;
                    }
                }
                if key_state == KeyState::Released {
                    if state
                        .pane_repeat
                        .as_ref()
                        .is_some_and(|repeat| repeat.key_code == key_code)
                    {
                        state.pane_repeat = None;
                    }
                    if state
                        .shell_key_repeat
                        .as_ref()
                        .is_some_and(|repeat| repeat.key_code == key_code)
                    {
                        state.shell_key_repeat = None;
                    }
                    // Pair releases with the original press, even if a shortcut
                    // changed the input mode or keyboard focus in between.
                    return if state.forwarded_keys.remove(&key_code) {
                        FilterResult::Forward
                    } else {
                        FilterResult::Intercept(())
                    };
                }
                if symbol == smithay::input::keyboard::Keysym::Escape && state.cancel_link() {
                    return FilterResult::Intercept(());
                }
                if bar_key_pressed {
                    state.shell_key_repeat = None;
                    return FilterResult::Intercept(());
                }
                if allow_vt_switch
                    && let Some(vt) = compositor_input::vt_switch_target(
                        sym.raw_latin_sym_or_raw_current_sym(),
                        modifiers.ctrl,
                        modifiers.alt,
                    )
                {
                    vt_switch = Some(vt);
                    return FilterResult::Intercept(());
                }
                // Detach must also work on the empty-session splash and in modal tools.
                if state.attachment.is_some()
                    && let Some(key) = sym
                        .raw_latin_sym_or_raw_current_sym()
                        .and_then(compositor_input::crossterm_key)
                    && state.bindings.multiplexer.keys.iter().any(|b| {
                        b.action == MultiplexerAction::Detach && b.key == key && b.modifiers == held
                    })
                {
                    binding_action = Some(MultiplexerAction::Detach);
                    return FilterResult::Intercept(());
                }
                if state.splash.is_some() {
                    let key = sym
                        .raw_latin_sym_or_raw_current_sym()
                        .and_then(compositor_input::crossterm_key);
                    // The startup shell is already running. Let other keys reach it.
                    if state.idle()
                        || (held.is_empty()
                            && matches!(key, Some(KeyCode::Enter | KeyCode::Char('q'))))
                    {
                        splash_key = key;
                        return FilterResult::Intercept(());
                    }
                    state.dismiss_splash();
                }
                if symbol.is_modifier_key() || state.exclusive_layer().is_some() {
                    state.forwarded_keys.insert(key_code);
                    return FilterResult::Forward;
                }
                let key_event = key_event(symbol);
                let action = key_event.as_ref().and_then(|event| {
                    let binding_sym = sym.raw_latin_sym_or_raw_current_sym()?;
                    let binding_key = compositor_input::crossterm_key(binding_sym)?;
                    let bindings = state
                        .bindings
                        .space
                        .keys
                        .iter()
                        .filter(|_| state.space.visible)
                        .chain(&state.bindings.multiplexer.keys);
                    if let Some(mode) = state.pane_mode {
                        let modal = match mode {
                            PaneMode::Move => &state.bindings.movement,
                            PaneMode::Resize => &state.bindings.resize,
                        };
                        return mode.action(binding_key, event.modifiers, bindings, modal);
                    }
                    bindings
                        .chain(&state.bindings.terminal)
                        .find(|binding| {
                            binding.action != MultiplexerAction::Detach
                                && binding.key == binding_key
                                && binding.modifiers == event.modifiers
                        })
                        .map(|binding| {
                            component = binding.component.clone();
                            binding.action
                        })
                        .filter(|action| {
                            !matches!(action, MultiplexerAction::Copy | MultiplexerAction::Paste)
                                || state.focused_pane_id().is_some()
                        })
                });

                if (state.pane_mode.is_some()
                    || (state.layer_focus.is_none()
                        && state.space.visible
                        && state.space.focus.is_none()))
                    && action.is_none()
                {
                    return FilterResult::Intercept(());
                }
                // Match compositor bindings before routing keys to the focused app or shell.
                if (state.app_focus.is_some() || state.layer_focus.is_some()) && action.is_none() {
                    state.forwarded_keys.insert(key_code);
                    return FilterResult::Forward;
                }
                if let Some(action) = action {
                    state.shell_key_repeat = None;
                    binding_action = Some(action);
                    return FilterResult::Intercept(());
                }
                if let Some(event) = key_event {
                    match state.send_pane_key(event) {
                        Ok(Some(pane)) if state.keyboard_repeat_rate > 0 => {
                            state.shell_key_repeat = Some(super::ShellKeyRepeat {
                                pane,
                                key_code,
                                event,
                                next_repeat: std::time::Instant::now()
                                    + state.keyboard_repeat_delay,
                                interval: std::time::Duration::from_secs_f64(
                                    1.0 / f64::from(state.keyboard_repeat_rate),
                                ),
                            });
                        }
                        Err(error) => {
                            state.stop_with_error(error.context("send keyboard input to pane"))
                        }
                        _ => {}
                    }
                }
                FilterResult::Intercept(())
            },
        );

        if self.splash.is_some() && binding_action.is_none() {
            match splash_key {
                Some(KeyCode::Enter) if self.idle() => {
                    if let Err(error) = self.create_tab() {
                        self.stop_with_error(error);
                    }
                }
                Some(KeyCode::Enter) => self.dismiss_splash(),
                Some(KeyCode::Char('q')) => {
                    self.shell_closed = self.idle();
                    self.stop();
                }
                _ => {}
            }
            return vt_switch;
        }
        let mut numbered_tab_changed = false;
        let refresh_space = self.space.visible
            && matches!(
                binding_action,
                Some(
                    MultiplexerAction::NewPane
                        | MultiplexerAction::ToggleComponent
                        | MultiplexerAction::NewTab
                        | MultiplexerAction::CycleLayout
                        | MultiplexerAction::ToggleFloatingPane
                )
            );
        match binding_action {
            Some(MultiplexerAction::Detach) => {
                self.detach_viewer();
                return None;
            }
            Some(MultiplexerAction::Copy) => self.copy_selection(),
            Some(MultiplexerAction::Paste) => self.paste_selection(),
            Some(MultiplexerAction::ToggleSpace) => {
                if let Err(error) = self.toggle_space(false) {
                    self.stop_with_error(error.context("switch space"));
                }
            }
            Some(MultiplexerAction::ResizeMode) => self.set_pane_mode(Some(PaneMode::Resize)),
            Some(MultiplexerAction::MoveMode) => self.set_pane_mode(Some(PaneMode::Move)),
            Some(MultiplexerAction::ExitResize | MultiplexerAction::ExitMove) => {
                self.set_pane_mode(None);
            }
            Some(
                action @ (MultiplexerAction::ResizeLeft
                | MultiplexerAction::ResizeRight
                | MultiplexerAction::ResizeUp
                | MultiplexerAction::ResizeDown
                | MultiplexerAction::MoveLeft
                | MultiplexerAction::MoveRight
                | MultiplexerAction::MoveUp
                | MultiplexerAction::MoveDown),
            ) => {
                if let Err(error) = self.adjust_pane(key_code, action) {
                    self.stop_with_error(error.context("adjust pane"));
                }
            }
            Some(
                action @ (MultiplexerAction::PanLeft
                | MultiplexerAction::PanRight
                | MultiplexerAction::PanUp
                | MultiplexerAction::PanDown
                | MultiplexerAction::ZoomIn
                | MultiplexerAction::ZoomOut),
            ) => {
                if self.space.visible
                    && let Err(error) = self.control_space_camera(action)
                {
                    self.stop_with_error(error.context("move space camera"));
                }
            }
            Some(MultiplexerAction::ResetView) => {
                if self.space.visible
                    && let Err(error) = self.reset_space_camera(false)
                {
                    self.stop_with_error(error.context("reset space camera"));
                }
            }
            Some(MultiplexerAction::ToggleFullscreen) => {
                if self.space.visible
                    && let Err(error) = self.toggle_space_fullscreen()
                {
                    self.stop_with_error(error.context("toggle space fullscreen"));
                }
            }
            Some(MultiplexerAction::ToggleComponent) => {
                if let Some(name) = component
                    && let Err(error) = self.toggle_component(&name)
                {
                    eprintln!("ratspace: {error:#}");
                    self.notice = Some((std::time::Instant::now(), "Component unavailable"));
                    let _ = self.redraw_terminal();
                    self.request_redraw();
                }
            }
            Some(MultiplexerAction::NewPane) => {
                if let Err(error) = self.split_active_pane(None) {
                    self.stop_with_error(error.context("split terminal pane"));
                }
            }
            Some(MultiplexerAction::ClosePane) => {
                if let Err(error) = self.close_active_pane() {
                    self.stop_with_error(error.context("close pane"));
                }
            }
            Some(MultiplexerAction::CloseTab) => {
                if let Err(error) = self.close_active_tab() {
                    self.stop_with_error(error.context("close tab"));
                }
            }
            Some(MultiplexerAction::CloseWindow) => self.close_focused_window(),
            Some(MultiplexerAction::ToggleTerminalFocus)
                if self
                    .multiplexer
                    .as_ref()
                    .and_then(Multiplexer::active_pane)
                    .is_some_and(|p| p.is_dialog()) => {}
            Some(MultiplexerAction::ToggleTerminalFocus) => {
                if self.space.visible {
                    let target = if matches!(self.space.focus, Some(super::space::Target::App(_))) {
                        self.multiplexer
                            .as_ref()
                            .map(|mux| super::space::Target::Terminal(mux.active_pane_id()))
                    } else {
                        self.focused_window_in_active_pane()
                            .map(super::space::Target::App)
                    };
                    if let Some(target) = target {
                        let surface = match (&self.space.focus, &target) {
                            (
                                Some(super::space::Target::App(surface)),
                                super::space::Target::Terminal(_),
                            ) => Some((surface.clone(), 1.0)),
                            (_, super::space::Target::App(surface))
                                if self.window_pane_id(surface).is_some_and(|pane| {
                                    self.terminal_visible_panes.contains(&pane)
                                }) =>
                            {
                                Some((surface.clone(), 0.0))
                            }
                            _ => None,
                        };
                        if let Some((surface, to)) = surface
                            && let Some(pane) = self.window_pane_id(&surface)
                        {
                            self.begin_window_fade(surface, pane, to);
                            if to == 1.0 {
                                self.terminal_visible_panes.insert(pane);
                            } else {
                                self.terminal_visible_panes.remove(&pane);
                            }
                        }
                        self.space.selected = Some(target.clone());
                        self.space_focus(Some(target));
                        if let Err(error) = self.redraw_terminal() {
                            self.stop_with_error(error.context("toggle space focus"));
                        }
                        self.request_redraw();
                    }
                } else if let Err(error) = self.toggle_terminal_focus() {
                    self.stop_with_error(error.context("toggle app and terminal focus"));
                }
            }
            Some(MultiplexerAction::FocusNextPane) => {
                if let Err(error) = self.focus_next_pane() {
                    self.stop_with_error(error.context("focus terminal pane"));
                }
            }
            Some(MultiplexerAction::FocusPreviousPane) => {
                if let Err(error) = self.focus_previous_pane() {
                    self.stop_with_error(error.context("focus terminal pane"));
                }
            }
            Some(MultiplexerAction::NewTab) => {
                if let Err(error) = self.create_tab() {
                    self.stop_with_error(error.context("create multiplexer tab"));
                }
            }
            Some(MultiplexerAction::NextTab) => {
                if let Err(error) = self.switch_tab(1) {
                    self.stop_with_error(error.context("switch multiplexer tab"));
                }
            }
            Some(MultiplexerAction::PreviousTab) => {
                if let Err(error) = self.switch_tab(-1) {
                    self.stop_with_error(error.context("switch multiplexer tab"));
                }
            }
            Some(MultiplexerAction::CycleLayout) => {
                if let Err(error) = self.cycle_layout() {
                    self.stop_with_error(error.context("change pane layout"));
                }
            }
            Some(MultiplexerAction::ToggleFloatingPane) => {
                if let Err(error) = self.toggle_floating_pane() {
                    self.stop_with_error(error.context("toggle floating pane"));
                }
            }
            Some(
                action @ (MultiplexerAction::IncreaseFontSize
                | MultiplexerAction::DecreaseFontSize
                | MultiplexerAction::ResetFontSize
                | MultiplexerAction::IncreasePaneFontSize
                | MultiplexerAction::DecreasePaneFontSize
                | MultiplexerAction::ResetPaneFontSize),
            ) => {
                if let Err(error) = self.change_font_size(action) {
                    self.stop_with_error(error.context("change terminal font size"));
                }
            }
            Some(action) => {
                if let Some(number) = action.move_to_tab_number() {
                    if let Err(error) = self.move_pane_to_tab(number) {
                        self.stop_with_error(error.context("move pane to tab"));
                    }
                } else if let Some(number) = action.tab_number() {
                    match self.select_numbered_tab(number) {
                        Ok(changed) => numbered_tab_changed = changed,
                        Err(error) => self.stop_with_error(error.context("select tab")),
                    }
                }
            }
            None => {}
        }
        if self.shell_closed {
            return vt_switch;
        }
        let sync_focus = self.space.visible
            && matches!(
                binding_action,
                Some(
                    MultiplexerAction::NewPane
                        | MultiplexerAction::ToggleComponent
                        | MultiplexerAction::NewTab
                        | MultiplexerAction::NextTab
                        | MultiplexerAction::PreviousTab
                        | MultiplexerAction::FocusNextPane
                        | MultiplexerAction::FocusPreviousPane
                )
            )
            || (self.space.visible && numbered_tab_changed);
        if sync_focus {
            self.sync_space_focus();
        }
        if refresh_space || (self.space.visible && numbered_tab_changed) {
            self.sync_space_layout();
            if let Err(error) = self.update_space_placements(true) {
                self.stop_with_error(error.context("refresh space layout"));
            }
            self.request_redraw();
        } else if sync_focus {
            if let Err(error) = self.redraw_terminal() {
                self.stop_with_error(error.context("sync space focus"));
            }
            self.request_redraw();
        }
        if self.space.visible
            && matches!(
                binding_action,
                Some(MultiplexerAction::FocusNextPane | MultiplexerAction::FocusPreviousPane)
            )
        {
            self.follow_space_pane();
        }
        if self.space.visible
            && matches!(
                binding_action,
                Some(
                    MultiplexerAction::NextTab
                        | MultiplexerAction::PreviousTab
                        | MultiplexerAction::NewTab
                )
            )
            || (self.space.visible && numbered_tab_changed)
        {
            self.pan_space_tab();
        }
        vt_switch
    }

    /// Keep Space selection and keyboard focus aligned after multiplexer navigation.
    pub(super) fn sync_space_focus(&mut self) {
        let active_pane = self.multiplexer.as_ref().map(|mux| mux.active_pane_id());
        let target = self
            .app_focus
            .as_ref()
            .map(|surface| self.app_root_surface(surface))
            .or_else(|| {
                let terminal_selected = active_pane.is_some_and(|pane| {
                    self.space.focus == Some(super::space::Target::Terminal(pane))
                });
                (!terminal_selected)
                    .then(|| self.focused_window_for_active_pane())
                    .flatten()
            })
            .map(super::space::Target::App)
            .or_else(|| {
                self.multiplexer
                    .as_ref()
                    .map(|mux| super::space::Target::Terminal(mux.active_pane_id()))
            });
        self.space.selected = target.clone();
        self.space_focus(target);
    }

    /// Moves keyboard focus between a Wayland app and the shell.
    pub(super) fn set_app_focus(&mut self, surface: Option<WlSurface>) {
        self.shell_key_repeat = None;
        let keyboard = self.seat.get_keyboard().expect("keyboard was created");
        let layer = self.exclusive_layer();
        self.layer_focus = layer.clone();
        self.release_popup_grab(layer.as_ref().or(surface.as_ref()));
        keyboard.set_focus(
            self,
            layer.or_else(|| surface.clone()),
            SERIAL_COUNTER.next_serial(),
        );
        self.app_focus = surface;
    }
}
