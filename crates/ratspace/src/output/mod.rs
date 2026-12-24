#[cfg(feature = "tty")]
mod cursor;
pub(crate) mod headless;
mod scene;
pub(crate) mod shared;
#[cfg(feature = "tty")]
mod tty;
mod winit;

use std::{env, io, os::fd::AsFd};

use crate::compositor::state::State;
use smithay::{
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::rustix::fs,
    utils::Transform,
};

#[cfg(feature = "tty")]
pub(crate) use tty::TtyOutput;
pub(crate) use winit::WinitOutput;

/// Registers an output global and maps it at the origin.
fn virtual_output(
    state: &mut State,
    size: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale_factor: f64,
    transform: Transform,
    model: &str,
) -> Output {
    let output = Output::new(
        env!("CARGO_PKG_NAME").to_owned(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Ratspace".into(),
            model: model.into(),
        },
    );
    output.create_global::<State>(state.display_handle());
    let mode = Mode {
        size,
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        Some(transform),
        Some(Scale::Fractional(scale_factor)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.install_output(output.clone());
    output
}

pub(crate) fn has_display() -> bool {
    [crate::config::WAYLAND_DISPLAY, "WAYLAND_SOCKET", "DISPLAY"]
        .into_iter()
        .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()))
}

/// Prefer the host display when one is set, even if a console is inherited.
pub(crate) fn detect_tty() -> bool {
    if has_display() {
        return false;
    }
    // A shell may redirect any of the standard streams.
    [
        io::stdin().as_fd(),
        io::stdout().as_fd(),
        io::stderr().as_fd(),
    ]
    .into_iter()
    .filter_map(|fd| fs::fstat(fd).ok())
    .any(|stat| {
        fs::FileType::from_raw_mode(stat.st_mode).is_char_device()
            && is_virtual_console(stat.st_rdev)
    })
}

fn is_virtual_console(device: fs::Dev) -> bool {
    // Linux reserves 4:0 through 4:63 for /dev/ttyN. Serial ports start at 4:64.
    matches!((fs::major(device), fs::minor(device)), (4, 0..=63))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_linux_virtual_consoles_select_direct_output() {
        for minor in [0, 1, 63] {
            assert!(is_virtual_console(fs::makedev(4, minor)));
        }
        for (major, minor) in [(4, 64), (5, 0), (136, 1), (188, 0)] {
            assert!(!is_virtual_console(fs::makedev(major, minor)));
        }
    }
}
