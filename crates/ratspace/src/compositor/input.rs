use anyhow::{Context, Result, bail};
use crossterm::event::{KeyCode, KeyModifiers, ModifierKeyCode};
use smithay::input::keyboard::{Keysym, ModifiersState, keysyms};

use crate::{
    config::{BindingsConfig, LeaderBindings, MultiplexerBinding},
    multiplexer::MultiplexerAction,
};

/// Resolve every mode together so an invalid shortcut cannot partially replace the live set.
pub(super) struct Bindings {
    pub(super) terminal: Vec<KeyBinding>,
    pub(super) multiplexer: ModeBindings,
    pub(super) space: ModeBindings,
    pub(super) resize: ModeBindings,
    pub(super) movement: ModeBindings,
}

impl Bindings {
    pub(super) fn resolve(bindings: &BindingsConfig) -> Result<Self> {
        let terminal =
            terminal_bindings(bindings.terminal.as_ref()).context("load terminal key bindings")?;
        let multiplexer = ModeBindings::resolve(&bindings.multiplexer)
            .context("load multiplexer key bindings")?;
        let space = ModeBindings::resolve(&bindings.space).context("load space key bindings")?;
        let resize = ModeBindings::resolve(&bindings.resize).context("load resize key bindings")?;
        let movement =
            ModeBindings::resolve(&bindings.movement).context("load move key bindings")?;
        anyhow::ensure!(
            !resize
                .keys
                .iter()
                .chain(&movement.keys)
                .any(|b| b.component.is_some()),
            "component shortcuts belong in multiplexer or space bindings"
        );
        Ok(Self {
            terminal,
            multiplexer,
            space,
            resize,
            movement,
        })
    }
}

/// A validated multiplexer key binding ready for input matching.
pub(super) struct KeyBinding {
    pub(super) component: Option<String>,
    /// Key code that triggers this action.
    pub(super) key: KeyCode,
    /// Modifiers required with the key.
    pub(super) modifiers: KeyModifiers,
    /// Action invoked by the key combination.
    pub(super) action: MultiplexerAction,
}

/// Keep the resolved modifier alongside the shortcuts for mouse gestures and pane modes.
pub(super) struct ModeBindings {
    pub(super) leader: KeyModifiers,
    pub(super) keys: Vec<KeyBinding>,
}

impl ModeBindings {
    pub(super) fn resolve(config: &LeaderBindings) -> Result<Self> {
        let leader = parse_modifiers(&config.leader).context("invalid leader modifier")?;
        if leader.is_empty() {
            bail!("leader modifier must not be empty");
        }
        let keys = resolve_bindings(&config.keys, leader)?;
        Ok(Self { leader, keys })
    }
}

pub(super) fn held_modifiers(modifiers: &ModifiersState) -> KeyModifiers {
    let mut held = KeyModifiers::empty();
    held.set(KeyModifiers::CONTROL, modifiers.ctrl);
    held.set(KeyModifiers::ALT, modifiers.alt);
    held.set(KeyModifiers::SHIFT, modifiers.shift);
    held.set(KeyModifiers::SUPER, modifiers.logo);
    held
}

pub(super) fn terminal_bindings(
    list: Option<&crate::config::BindingList>,
) -> Result<Vec<KeyBinding>> {
    let Some(list) = list else {
        return Ok([
            ('c', MultiplexerAction::Copy),
            ('v', MultiplexerAction::Paste),
        ]
        .into_iter()
        .map(|(key, action)| KeyBinding {
            component: None,
            key: KeyCode::Char(key),
            modifiers: KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            action,
        })
        .collect());
    };
    let bindings = resolve_bindings(&list.keys, KeyModifiers::empty())?;
    for binding in &bindings {
        if !matches!(
            binding.action,
            MultiplexerAction::Copy | MultiplexerAction::Paste
        ) {
            bail!("unsupported terminal action {:?}", binding.action);
        }
    }
    Ok(bindings)
}

fn resolve_bindings(
    bindings: &[MultiplexerBinding],
    modifiers: KeyModifiers,
) -> Result<Vec<KeyBinding>> {
    let mut resolved = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let key = parse_key(&binding.key)
            .with_context(|| format!("unknown key {:?} in binding", binding.key))?;
        let additional_modifiers = if binding.with.trim().is_empty() {
            KeyModifiers::empty()
        } else {
            parse_modifiers(&binding.with)
                .with_context(|| format!("invalid modifiers for key {:?}", binding.key))?
        };
        let modifiers = modifiers | additional_modifiers;

        if resolved
            .iter()
            .any(|existing: &KeyBinding| existing.key == key && existing.modifiers == modifiers)
        {
            bail!("duplicate key binding for {:?}", binding.key);
        }

        match (&binding.component, binding.action) {
            (Some(name), MultiplexerAction::ToggleComponent) if !name.trim().is_empty() => {
                if name.contains('/') && !std::path::Path::new(name).is_absolute() {
                    bail!("component must be an executable on PATH or an absolute path");
                }
            }
            (_, MultiplexerAction::ToggleComponent) => {
                bail!("ToggleComponent requires a component name")
            }
            (Some(_), _) => bail!("component is only valid for ToggleComponent"),
            _ => {}
        }
        resolved.push(KeyBinding {
            component: binding.component.clone(),
            key,
            modifiers,
            action: binding.action,
        });
    }
    Ok(resolved)
}

/// Keyboard modes that temporarily take over pane input.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PaneMode {
    Move,
    Resize,
}

impl PaneMode {
    pub(super) fn action<'a>(
        self,
        key: KeyCode,
        modifiers: KeyModifiers,
        mut bindings: impl Iterator<Item = &'a KeyBinding>,
        modal: &ModeBindings,
    ) -> Option<MultiplexerAction> {
        use MultiplexerAction::*;
        let (toggle, exit) = match self {
            Self::Move => (MoveMode, ExitMove),
            Self::Resize => (ResizeMode, ExitResize),
        };
        // Mode toggles stay available, but ordinary shortcuts like Leader+H
        // must not steal direction keys while the leader is held.
        let shortcut = bindings
            .find(|b| b.key == key && b.modifiers == modifiers)
            .map(|b| b.action);
        if let Some(action @ (MoveMode | ResizeMode)) = shortcut {
            return Some(if action == toggle { exit } else { action });
        }
        modal
            .keys
            .iter()
            .find(|binding| {
                binding.key == key
                    && (binding.modifiers == modifiers
                        || binding.modifiers - modal.leader == modifiers)
            })
            .map(|binding| binding.action)
            .or_else(|| (key == KeyCode::Esc).then_some(exit))
            .or_else(|| shortcut.filter(|a| self == Self::Move && a.move_to_tab_number().is_some()))
    }
}

/// Converts a configured key name into a Crossterm key.
pub(super) fn parse_key(key: &str) -> Option<KeyCode> {
    let key = key.trim().to_ascii_lowercase();
    if let Some(number) = key
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        && (1..=35).contains(&number)
    {
        return Some(KeyCode::F(number));
    }

    Some(match key.as_str() {
        "backspace" => KeyCode::Backspace,
        "tab" => KeyCode::Tab,
        "enter" | "return" => KeyCode::Enter,
        "escape" | "esc" => KeyCode::Esc,
        "home" => KeyCode::Home,
        "left" | "arrowleft" => KeyCode::Left,
        "up" | "arrowup" => KeyCode::Up,
        "right" | "arrowright" => KeyCode::Right,
        "down" | "arrowdown" => KeyCode::Down,
        "pageup" | "page_up" => KeyCode::PageUp,
        "pagedown" | "page_down" => KeyCode::PageDown,
        "end" => KeyCode::End,
        "insert" => KeyCode::Insert,
        "delete" => KeyCode::Delete,
        "space" => KeyCode::Char(' '),
        "shift" => KeyCode::Modifier(ModifierKeyCode::LeftShift),
        "ctrl" | "control" => KeyCode::Modifier(ModifierKeyCode::LeftControl),
        "alt" => KeyCode::Modifier(ModifierKeyCode::LeftAlt),
        "super" => KeyCode::Modifier(ModifierKeyCode::LeftSuper),
        _ => {
            let mut chars = key.chars();
            let character = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            KeyCode::Char(character)
        }
    })
}

/// Parses the modifier expression used by a key binding.
pub(super) fn parse_modifiers(expression: &str) -> Result<KeyModifiers> {
    let mut modifiers = KeyModifiers::empty();
    for modifier in expression
        .split('|')
        .map(str::trim)
        .filter(|modifier| !modifier.is_empty())
    {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            "super" | "cmd" | "command" | "meta" => KeyModifiers::SUPER,
            _ => bail!("unknown modifier {modifier:?}"),
        };
    }
    Ok(modifiers)
}

pub(super) fn crossterm_key(sym: Keysym) -> Option<KeyCode> {
    let raw = sym.raw();
    Some(match raw {
        keysyms::KEY_BackSpace => KeyCode::Backspace,
        keysyms::KEY_Tab => KeyCode::Tab,
        keysyms::KEY_ISO_Left_Tab => KeyCode::BackTab,
        keysyms::KEY_Return | keysyms::KEY_KP_Enter => KeyCode::Enter,
        keysyms::KEY_Escape => KeyCode::Esc,
        keysyms::KEY_Home | keysyms::KEY_KP_Home => KeyCode::Home,
        keysyms::KEY_Left | keysyms::KEY_KP_Left => KeyCode::Left,
        keysyms::KEY_Up | keysyms::KEY_KP_Up => KeyCode::Up,
        keysyms::KEY_Right | keysyms::KEY_KP_Right => KeyCode::Right,
        keysyms::KEY_Down | keysyms::KEY_KP_Down => KeyCode::Down,
        keysyms::KEY_Page_Up | keysyms::KEY_KP_Page_Up => KeyCode::PageUp,
        keysyms::KEY_Page_Down | keysyms::KEY_KP_Page_Down => KeyCode::PageDown,
        keysyms::KEY_End | keysyms::KEY_KP_End => KeyCode::End,
        keysyms::KEY_Insert | keysyms::KEY_KP_Insert => KeyCode::Insert,
        keysyms::KEY_Delete | keysyms::KEY_KP_Delete => KeyCode::Delete,
        keysyms::KEY_F1..=keysyms::KEY_F35 => KeyCode::F((raw - keysyms::KEY_F1 + 1) as u8),
        _ => KeyCode::Char(sym.key_char()?),
    })
}

pub(super) fn key_modifier(key: KeyCode) -> Option<KeyModifiers> {
    match key {
        KeyCode::Modifier(ModifierKeyCode::LeftShift) => Some(KeyModifiers::SHIFT),
        KeyCode::Modifier(ModifierKeyCode::LeftControl) => Some(KeyModifiers::CONTROL),
        KeyCode::Modifier(ModifierKeyCode::LeftAlt) => Some(KeyModifiers::ALT),
        KeyCode::Modifier(ModifierKeyCode::LeftSuper) => Some(KeyModifiers::SUPER),
        _ => None,
    }
}

/// Returns the target VT for a Ctrl+Alt+F1–F12 key combination.
pub(super) fn vt_switch_target(sym: Option<Keysym>, ctrl: bool, alt: bool) -> Option<u8> {
    if !ctrl || !alt {
        return None;
    }

    let raw = sym?.raw();
    (keysyms::KEY_F1..=keysyms::KEY_F12)
        .contains(&raw)
        .then_some((raw - keysyms::KEY_F1 + 1) as u8)
}

#[cfg(test)]
mod tests {
    use super::{ModeBindings, PaneMode};
    use crate::{config::Config, multiplexer::MultiplexerAction};
    use crossterm::event::{KeyCode, KeyModifiers};

    #[test]
    fn pane_modes_accept_remapped_keys_with_and_without_their_leader() {
        let config: crate::config::BindingsConfig = toml::from_str(
            r#"
            [multiplexer]
            leader = "alt"
            keys = [{ key = "r", action = "ResizeMode" }]
            [space]
            leader = "super"
            keys = [{ key = "h", with = "shift", action = "MoveLeft" }]
            [resize]
            leader = "ctrl"
            keys = [{ key = "h", action = "ResizeLeft" }]
            [move]
            leader = "super"
            keys = [{ key = "d", action = "MoveRight" }]
        "#,
        )
        .unwrap();
        let mux = ModeBindings::resolve(&config.multiplexer).unwrap();
        let space = ModeBindings::resolve(&config.space).unwrap();
        let resize = ModeBindings::resolve(&config.resize).unwrap();
        assert_eq!(
            space.keys[0].modifiers,
            KeyModifiers::SUPER | KeyModifiers::SHIFT
        );
        let movement = ModeBindings::resolve(&config.movement).unwrap();
        let move_key = |key, mods| PaneMode::Move.action(key, mods, mux.keys.iter(), &movement);
        for mods in [KeyModifiers::NONE, KeyModifiers::SUPER] {
            assert_eq!(
                move_key(KeyCode::Char('d'), mods),
                Some(MultiplexerAction::MoveRight)
            );
        }
        assert_eq!(move_key(KeyCode::Char('d'), KeyModifiers::ALT), None);
        assert_eq!(
            move_key(KeyCode::Esc, KeyModifiers::NONE),
            Some(MultiplexerAction::ExitMove)
        );

        let action =
            |key, modifiers| PaneMode::Resize.action(key, modifiers, mux.keys.iter(), &resize);
        assert_eq!(
            action(KeyCode::Char('r'), KeyModifiers::ALT),
            Some(MultiplexerAction::ExitResize)
        );
        for modifiers in [KeyModifiers::NONE, KeyModifiers::CONTROL] {
            assert_eq!(
                action(KeyCode::Char('h'), modifiers),
                Some(MultiplexerAction::ResizeLeft)
            );
        }
        assert_eq!(action(KeyCode::Char('h'), KeyModifiers::ALT), None);
        assert_eq!(
            action(KeyCode::Esc, KeyModifiers::NONE),
            Some(MultiplexerAction::ExitResize)
        );
    }

    #[test]
    fn move_mode_works_in_both_views_with_or_without_the_leader() {
        use MultiplexerAction::*;
        let config: Config = toml::from_str(include_str!("../../config/ratspace.toml")).unwrap();
        let mux = ModeBindings::resolve(&config.bindings.multiplexer).unwrap();
        let space = ModeBindings::resolve(&config.bindings.space).unwrap();
        let movement = ModeBindings::resolve(&config.bindings.movement).unwrap();
        let resize = ModeBindings::resolve(&config.bindings.resize).unwrap();
        for in_space in [false, true] {
            let bindings = || space.keys.iter().filter(|_| in_space).chain(&mux.keys);
            let action = |key, mods| PaneMode::Move.action(key, mods, bindings(), &movement);
            for n in 1..=9 {
                let key = KeyCode::Char(char::from_digit(n, 10).unwrap());
                let binding = action(key, mux.leader | KeyModifiers::SHIFT).unwrap();
                assert_eq!(binding.move_to_tab_number(), Some(n as usize));
                assert_eq!(action(key, KeyModifiers::SHIFT), None);
            }
            let m = KeyCode::Char('m');
            assert_eq!(action(m, mux.leader), Some(ExitMove));
            assert_eq!(action(m, KeyModifiers::NONE), None);
            assert_eq!(action(KeyCode::Char('r'), mux.leader), Some(ResizeMode));
            assert_eq!(
                PaneMode::Resize.action(m, mux.leader, bindings(), &resize),
                Some(MoveMode)
            );
            for mods in [KeyModifiers::NONE, mux.leader] {
                for (letter, arrow, expected) in [
                    ('h', KeyCode::Left, MoveLeft),
                    ('j', KeyCode::Down, MoveDown),
                    ('k', KeyCode::Up, MoveUp),
                    ('l', KeyCode::Right, MoveRight),
                ] {
                    assert_eq!(action(KeyCode::Char(letter), mods), Some(expected));
                    assert_eq!(action(arrow, mods), Some(expected));
                }
                assert_eq!(action(KeyCode::Enter, mods), Some(ExitMove));
                assert_eq!(action(KeyCode::Esc, mods), Some(ExitMove));
            }
        }
    }

    #[test]
    fn clipboard_shortcuts_can_be_remapped_or_disabled_without_the_leader() {
        let custom =
            toml::from_str(r#"keys = [{ key = "Insert", with = "shift", action = "Paste" }]"#)
                .unwrap();
        let keys = super::terminal_bindings(Some(&custom)).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].key, KeyCode::Insert);
        assert_eq!(keys[0].modifiers, KeyModifiers::SHIFT);
        assert_eq!(keys[0].action, MultiplexerAction::Paste);
        assert!(
            super::terminal_bindings(Some(&Default::default()))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn shift_tab_resolves_to_back_tab() {
        use smithay::input::keyboard::Keysym;
        assert_eq!(
            super::crossterm_key(Keysym::ISO_Left_Tab),
            Some(KeyCode::BackTab)
        );
    }

    #[test]
    fn keypad_navigation_matches_the_main_keys() {
        use smithay::input::keyboard::Keysym;
        for (keypad, key) in [
            (Keysym::KP_Enter, KeyCode::Enter),
            (Keysym::KP_Home, KeyCode::Home),
            (Keysym::KP_Left, KeyCode::Left),
            (Keysym::KP_Up, KeyCode::Up),
            (Keysym::KP_Right, KeyCode::Right),
            (Keysym::KP_Down, KeyCode::Down),
            (Keysym::KP_Page_Up, KeyCode::PageUp),
            (Keysym::KP_Page_Down, KeyCode::PageDown),
            (Keysym::KP_End, KeyCode::End),
            (Keysym::KP_Insert, KeyCode::Insert),
            (Keysym::KP_Delete, KeyCode::Delete),
            (Keysym::KP_4, KeyCode::Char('4')),
        ] {
            assert_eq!(super::crossterm_key(keypad), Some(key));
        }
    }

    #[test]
    fn component_bindings_require_a_name_or_absolute_path() {
        for component in ["", "./from-project"] {
            let config = toml::from_str(&format!(
                r#"keys = [{{ key = "e", action = "ToggleComponent", component = "{component}" }}]"#
            ))
            .unwrap();
            assert!(ModeBindings::resolve(&config).is_err());
        }
    }

    #[test]
    fn pane_fonts_workspace_fonts_and_camera_have_distinct_shortcuts() {
        use MultiplexerAction::*;
        let config: Config = toml::from_str(include_str!("../../config/ratspace.toml")).unwrap();
        let mux = ModeBindings::resolve(&config.bindings.multiplexer).unwrap();
        let space = ModeBindings::resolve(&config.bindings.space).unwrap();
        for (key, local, all, camera) in [
            ('=', IncreasePaneFontSize, IncreaseFontSize, ZoomIn),
            ('-', DecreasePaneFontSize, DecreaseFontSize, ZoomOut),
            ('0', ResetPaneFontSize, ResetFontSize, ResetView),
        ] {
            let actions = |extra| {
                space
                    .keys
                    .iter()
                    .chain(&mux.keys)
                    .filter(|binding| {
                        binding.key == KeyCode::Char(key)
                            && binding.modifiers == (KeyModifiers::SUPER | extra)
                    })
                    .map(|binding| binding.action)
                    .collect::<Vec<_>>()
            };
            assert_eq!(actions(KeyModifiers::NONE), [local]);
            assert_eq!(actions(KeyModifiers::SHIFT), [all]);
            assert_eq!(actions(KeyModifiers::CONTROL), [camera]);
        }
    }

    #[test]
    fn default_binding_lists_resolve_without_duplicates() {
        let config: Config = toml::from_str(include_str!("../../config/ratspace.toml")).unwrap();
        let bindings = config.bindings;
        let fallback = crate::config::LeaderBindings::default();
        for section in [
            &fallback,
            &bindings.multiplexer,
            &bindings.space,
            &bindings.resize,
            &bindings.movement,
        ] {
            let resolved = ModeBindings::resolve(section).unwrap();
            assert_eq!(resolved.leader, KeyModifiers::SUPER);
        }
        let terminal = super::terminal_bindings(bindings.terminal.as_ref()).unwrap();
        let defaults = super::terminal_bindings(None).unwrap();
        assert_eq!(terminal.len(), 2);
        for (binding, default) in terminal.iter().zip(defaults) {
            assert_eq!(binding.key, default.key);
            assert_eq!(binding.modifiers, default.modifiers);
            assert_eq!(binding.action, default.action);
        }
    }
}
