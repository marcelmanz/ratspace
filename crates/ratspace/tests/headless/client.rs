//! Minimal shared-memory XDG client. Request a second frame after the first callback.
use smithay::reexports::rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager,
        wl_data_offer, wl_keyboard, wl_output, wl_registry, wl_seat, wl_shm, wl_shm_pool,
        wl_surface,
    },
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2, zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

#[derive(Default)]
struct Client {
    selection: Option<wl_data_offer::WlDataOffer>,
    pasted: Vec<UnixStream>,
    exported: Option<String>,
    mode: Option<(i32, i32, i32)>,
    scale: Option<i32>,
    configured: bool,
    maximized: bool,
    fullscreen: bool,
    window_size: (i32, i32),
    frames: u32,
    closed: bool,
    keyboard: Option<(wl_surface::WlSurface, u32)>,
    keys: Vec<u32>,
    popup: Option<(i32, i32, i32, i32)>,
    keymap: Option<String>,
}

#[allow(dead_code)] // Only the headless layout test reads the keymap.
pub(super) fn keymap(socket: UnixStream) -> String {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let seat: wl_seat::WlSeat = registry.bind(&queue.handle(), 1..=1, ()).unwrap();
    let _keyboard = seat.get_keyboard(&queue.handle(), ());
    let mut client = Client::default();
    queue.roundtrip(&mut client).unwrap();
    client.keymap.expect("missing wl_keyboard.keymap")
}

pub(super) fn output_scale(socket: UnixStream) -> i32 {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let _output: wl_output::WlOutput = registry.bind(&queue.handle(), 2..=2, ()).unwrap();
    let mut client = Client::default();
    queue.roundtrip(&mut client).unwrap();
    client.scale.expect("missing wl_output.scale")
}

/// Firefox restores the maximized state before committing its first surface.
pub(super) fn check_initial_size(socket: UnixStream, expected: (i32, i32)) {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let q = queue.handle();
    let compositor: wl_compositor::WlCompositor = registry.bind(&q, 1..=1, ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = registry.bind(&q, 1..=1, ()).unwrap();
    for fullscreen in [false, true] {
        let surface = compositor.create_surface(&q, ());
        let xdg = wm.get_xdg_surface(&surface, &q, ());
        let window = xdg.get_toplevel(&q, ());
        let request = || {
            if fullscreen {
                window.set_fullscreen(None)
            } else {
                window.set_maximized()
            }
        };
        let mut client = Client::default();
        request();
        queue.roundtrip(&mut client).unwrap();
        assert!(!client.configured, "sent a size before assigning a pane");
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(client.window_size, expected);
        assert_eq!(client.maximized, !fullscreen);
        assert_eq!(client.fullscreen, fullscreen);
        // The client still expects a reply, even for an unchanged size.
        client.configured = false;
        request();
        queue.roundtrip(&mut client).unwrap();
        assert!(client.configured);
        assert_eq!(client.window_size, expected);
        if !fullscreen {
            window.unset_maximized();
            queue.roundtrip(&mut client).unwrap();
            assert!(!client.maximized);
            assert_eq!(client.window_size, expected);
        }
        window.destroy();
        xdg.destroy();
        surface.destroy();
        queue.roundtrip(&mut client).unwrap();
    }
}

#[allow(dead_code)] // Only session tests drive the viewer keyboard.
pub(super) fn exercise_fullscreen(socket: UnixStream, toggle: impl Fn(), resize: impl Fn()) {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let q = queue.handle();
    let compositor: wl_compositor::WlCompositor = registry.bind(&q, 1..=1, ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = registry.bind(&q, 1..=1, ()).unwrap();
    let surface = compositor.create_surface(&q, ());
    let xdg = wm.get_xdg_surface(&surface, &q, ());
    let window = xdg.get_toplevel(&q, ());
    window.set_maximized();
    surface.commit();
    let mut client = Client::default();
    queue.roundtrip(&mut client).unwrap();
    let tiled = client.window_size;
    assert!(
        tiled.0 < 800 || tiled.1 < 480,
        "expected a split, got {tiled:?}"
    );
    for keyboard in [false, true] {
        if keyboard {
            toggle();
        } else {
            window.set_fullscreen(None);
        }
        wait_for(&mut queue, &mut client, |c| c.fullscreen);
        assert_eq!(client.window_size, (800, 480));
        surface.commit();
        if keyboard {
            toggle();
        } else {
            window.unset_fullscreen();
        }
        wait_for(&mut queue, &mut client, |c| !c.fullscreen);
        assert_eq!(client.window_size, tiled);
        assert!(client.maximized);
    }
    window.set_fullscreen(None);
    wait_for(&mut queue, &mut client, |c| c.fullscreen);
    resize();
    wait_for(&mut queue, &mut client, |c| c.window_size == (1024, 600));
    assert!(client.fullscreen);
    // Destroy the player without sending unset_fullscreen first.
    window.destroy();
    xdg.destroy();
    surface.destroy();
    queue.roundtrip(&mut client).unwrap();
}

pub(super) fn exercise(socket: UnixStream, inspect: impl FnOnce()) {
    exercise_with_buffer(socket, (64, 64), |_| inspect());
}

pub(super) fn exercise_with_buffer(
    socket: UnixStream,
    (width, height): (i32, i32),
    inspect: impl FnOnce(&mut dyn FnMut() -> (i32, i32)),
) -> Vec<u32> {
    exercise_client(socket, (width, height), false, |roundtrip| {
        inspect(&mut || roundtrip(false).window_size)
    })
    .keys
}

#[allow(dead_code)] // Only the session viewer test can inject a Wayland paste.
pub(super) fn exercise_paste(
    socket: UnixStream,
    inspect: impl FnOnce(&mut dyn FnMut() -> usize),
) -> Vec<UnixStream> {
    let client = exercise_client(socket, (64, 64), true, |roundtrip| {
        inspect(&mut || roundtrip(false).pastes)
    });
    // Both the transfer and the user's next paste must release Ctrl and V.
    assert_eq!(&client.keys[..8], &[29, 47, 47, 29, 29, 47, 47, 29]);
    client.pasted
}

#[allow(dead_code)]
pub(super) fn exercise_frames(
    socket: UnixStream,
    inspect: impl FnOnce(&mut dyn FnMut(bool) -> u32),
) {
    exercise_client(socket, (64, 64), false, |roundtrip| {
        inspect(&mut |request| roundtrip(request).frames)
    });
}

struct Progress {
    frames: u32,
    window_size: (i32, i32),
    pastes: usize,
}

fn exercise_client(
    socket: UnixStream,
    (width, height): (i32, i32),
    clipboard: bool,
    inspect: impl FnOnce(&mut dyn FnMut(bool) -> Progress),
) -> Client {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let handle = queue.handle();
    let bind = 1..=1;
    let compositor: wl_compositor::WlCompositor = registry.bind(&handle, bind.clone(), ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = registry.bind(&handle, bind.clone(), ()).unwrap();
    let shm: wl_shm::WlShm = registry.bind(&handle, bind.clone(), ()).unwrap();
    let seat: wl_seat::WlSeat = registry.bind(&handle, bind.clone(), ()).unwrap();
    let _keyboard = seat.get_keyboard(&handle, ());
    if clipboard {
        let manager: wl_data_device_manager::WlDataDeviceManager =
            registry.bind(&handle, 1..=3, ()).unwrap();
        manager.get_data_device(&seat, &handle, ());
    }
    let _output: wl_output::WlOutput = registry.bind(&handle, bind, ()).unwrap();
    let surface = compositor.create_surface(&handle, ());
    let xdg = wm.get_xdg_surface(&surface, &handle, ());
    let window = xdg.get_toplevel(&handle, ());
    window.set_title("Virtual window".into());
    window.set_app_id("org.ratspace.Test".into());
    surface.commit();
    let mut client = Client::default();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.configured);
    assert_eq!(client.mode, Some((1280, 720, 60000)));

    let file = tempfile::tempfile().unwrap();
    let bytes = width * height * 4;
    file.set_len(bytes as u64).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&file, &[3, 17, 222, 0], 0).unwrap();
    let pool = shm.create_pool(file.as_fd(), bytes, &handle, ());
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        width * 4,
        wl_shm::Format::Xrgb8888,
        &handle,
        (),
    );
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, width, height);
    for expected in 1..=2 {
        surface.frame(&handle, ());
        surface.commit();
        wait_for(&mut queue, &mut client, |c| c.frames == expected);
    }
    inspect(&mut |request| {
        if request {
            surface.frame(&handle, ());
            surface.commit();
        }
        queue.roundtrip(&mut client).unwrap();
        Progress {
            frames: client.frames,
            window_size: client.window_size,
            pastes: client.pasted.len(),
        }
    });
    wait_for(&mut queue, &mut client, |c| c.closed);
    window.destroy();
    xdg.destroy();
    surface.destroy();
    // Apps can disconnect immediately after sending their destroy requests.
    connection.flush().unwrap();
    client
}

// Do not send round trips while waiting. They would wake an idle compositor
// and could mask a missed frame timer or a buffered close request.
fn wait_for(
    queue: &mut wayland_client::EventQueue<Client>,
    client: &mut Client,
    done: impl Fn(&Client) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(3);
    queue.flush().unwrap();
    loop {
        queue.dispatch_pending(client).unwrap();
        if done(client) {
            return;
        }
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let wait = Timespec::try_from(end.saturating_duration_since(Instant::now())).unwrap();
        let mut fds = [PollFd::from_borrowed_fd(
            read.connection_fd(),
            PollFlags::IN,
        )];
        assert_ne!(
            poll(&mut fds, Some(&wait)).unwrap(),
            0,
            "timed out waiting for Wayland event"
        );
        read.read().unwrap();
    }
}

delegate_noop!(Client: ignore zxdg_exporter_v2::ZxdgExporterV2);
delegate_noop!(Client: ignore zxdg_importer_v2::ZxdgImporterV2);
delegate_noop!(Client: ignore zxdg_imported_v2::ZxdgImportedV2);

impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &zxdg_exported_v2::ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            state.exported = Some(handle);
        }
    }
}

/// Three independent windows on one Wayland connection, as with browser Ctrl+N.
#[allow(dead_code)]
pub(super) fn exercise_windows(
    socket: UnixStream,
    order: [usize; 3],
    mut inspect: impl FnMut(usize),
) {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let q = queue.handle();
    let compositor: wl_compositor::WlCompositor = registry.bind(&q, 1..=1, ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = registry.bind(&q, 1..=1, ()).unwrap();
    let shm: wl_shm::WlShm = registry.bind(&q, 1..=1, ()).unwrap();
    let file = tempfile::tempfile().unwrap();
    file.set_len(64 * 64 * 4).unwrap();
    let pool = shm.create_pool(file.as_fd(), 64 * 64 * 4, &q, ());
    let mut client = Client::default();
    let windows = order.map(|_| {
        let surface = compositor.create_surface(&q, ());
        let xdg = wm.get_xdg_surface(&surface, &q, ());
        let window = xdg.get_toplevel(&q, ());
        window.set_app_id("browser".into());
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        let buffer = pool.create_buffer(0, 64, 64, 256, wl_shm::Format::Xrgb8888, &q, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        (window, xdg, surface)
    });
    inspect(3);
    for (i, index) in order.into_iter().enumerate() {
        let (window, xdg, surface) = &windows[index];
        window.destroy();
        xdg.destroy();
        surface.destroy();
        queue.roundtrip(&mut client).unwrap();
        inspect(2 - i);
    }
}

pub(super) fn exercise_children(
    socket: UnixStream,
    portal: bool,
    inspect_popup: impl FnOnce(),
    inspect_dialog: impl FnOnce(),
) {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let q = queue.handle();
    let compositor: wl_compositor::WlCompositor = registry.bind(&q, 1..=1, ()).unwrap();
    let seat: wl_seat::WlSeat = registry.bind(&q, 1..=1, ()).unwrap();
    let _keyboard = seat.get_keyboard(&q, ());
    let wm: xdg_wm_base::XdgWmBase = registry.bind(&q, 1..=1, ()).unwrap();
    let shm: wl_shm::WlShm = registry.bind(&q, 1..=1, ()).unwrap();
    let surface = compositor.create_surface(&q, ());
    let xdg = wm.get_xdg_surface(&surface, &q, ());
    let window = xdg.get_toplevel(&q, ());
    surface.commit();
    let mut client = Client::default();
    queue.roundtrip(&mut client).unwrap();
    let file = tempfile::tempfile().unwrap();
    file.set_len(64 * 64 * 4).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&file, &[3, 17, 222, 0], 0).unwrap();
    let pool = shm.create_pool(file.as_fd(), 64 * 64 * 4, &q, ());
    let buffer = pool.create_buffer(0, 64, 64, 256, wl_shm::Format::Xrgb8888, &q, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut client).unwrap();
    let (focused, serial) = client.keyboard.take().unwrap();
    assert_eq!(focused, surface);

    let panel = compositor.create_surface(&q, ());
    let child = wm.get_xdg_surface(&panel, &q, ());
    let pos = wm.create_positioner(&q, ());
    pos.set_size(24, 16);
    pos.set_anchor_rect(60, 0, 4, 8);
    pos.set_anchor(xdg_positioner::Anchor::BottomRight);
    pos.set_gravity(xdg_positioner::Gravity::BottomRight);
    pos.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::SlideX);
    let popup = child.get_popup(Some(&xdg), &pos, &q, ());
    popup.grab(&seat, serial);
    panel.commit();
    queue.roundtrip(&mut client).unwrap();
    assert_eq!(client.popup, Some((40, 8, 24, 16)));
    assert_eq!(client.keyboard.take().unwrap().0, panel);
    let image = pool.create_buffer(0, 24, 16, 96, wl_shm::Format::Xrgb8888, &q, ());
    panel.attach(Some(&image), 0, 0);
    panel.frame(&q, ());
    panel.commit();
    wait_for(&mut queue, &mut client, |c| c.frames == 1);
    inspect_popup();
    popup.destroy();
    child.destroy();
    panel.destroy();
    wait_for(&mut queue, &mut client, |c| c.keyboard.is_some());
    assert_eq!(client.keyboard.take().unwrap().0, surface);

    let dialog = compositor.create_surface(&q, ());
    let xdg_dialog = wm.get_xdg_surface(&dialog, &q, ());
    let chooser = xdg_dialog.get_toplevel(&q, ());
    chooser.set_title("Choose file".into());
    if portal {
        // GTK commits once before importing the browser's parent handle.
        dialog.commit();
        let exporter: zxdg_exporter_v2::ZxdgExporterV2 = registry.bind(&q, 1..=1, ()).unwrap();
        let importer: zxdg_importer_v2::ZxdgImporterV2 = registry.bind(&q, 1..=1, ()).unwrap();
        let _exported = exporter.export_toplevel(&surface, &q, ());
        queue.roundtrip(&mut client).unwrap();
        let imported = importer.import_toplevel(client.exported.take().unwrap(), &q, ());
        imported.set_parent_of(&dialog);
    } else {
        chooser.set_parent(Some(&window));
        dialog.commit();
    }
    queue.roundtrip(&mut client).unwrap();
    dialog.attach(Some(&image), 0, 0);
    dialog.frame(&q, ());
    dialog.commit();
    wait_for(&mut queue, &mut client, |c| c.frames == 2);
    assert_eq!(client.keyboard.take().unwrap().0, dialog);
    inspect_dialog();
    chooser.destroy();
    xdg_dialog.destroy();
    dialog.destroy();
    wait_for(&mut queue, &mut client, |c| c.keyboard.is_some());
    assert_eq!(client.keyboard.take().unwrap().0, surface);
    window.destroy();
    xdg.destroy();
    surface.destroy();
    queue.roundtrip(&mut client).unwrap();
}

delegate_noop!(Client: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Client: ignore wl_data_offer::WlDataOffer);

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    wayland_client::event_created_child!(Client, wl_data_device::WlDataDevice,
        [0 => (wl_data_offer::WlDataOffer, ())]);

    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_device::Event::Selection { id } = event {
            state.selection = id;
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter {
                serial, surface, ..
            } => {
                state.keyboard = Some((surface, serial));
            }
            wl_keyboard::Event::Key {
                key,
                state: pressed,
                ..
            } => {
                if key == 47
                    && pressed == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed)
                    && let Some(offer) = &state.selection
                {
                    let (reader, writer) = UnixStream::pair().unwrap();
                    offer.receive("image/png".into(), writer.as_fd());
                    state.pasted.push(reader);
                }
                state.keys.push(key)
            }
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                let mut keymap = vec![0; size as usize];
                std::fs::File::from(fd)
                    .read_exact_at(&mut keymap, 0)
                    .unwrap();
                state.keymap = Some(String::from_utf8(keymap).unwrap());
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::Configure {
            x,
            y,
            width,
            height,
        } = event
        {
            state.popup = Some((x, y, width, height));
        }
    }
}

delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore xdg_positioner::XdgPositioner);

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Close => state.closed = true,
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                state.window_size = (width, height);
                state.fullscreen = states.as_chunks::<4>().0.iter().any(|bytes| {
                    u32::from_ne_bytes(*bytes) == xdg_toplevel::State::Fullscreen as u32
                });
                state.maximized = states.as_chunks::<4>().0.iter().any(|bytes| {
                    u32::from_ne_bytes(*bytes) == xdg_toplevel::State::Maximized as u32
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event {
            state.scale = Some(factor);
        }
        if let wl_output::Event::Mode {
            width,
            height,
            refresh,
            ..
        } = event
        {
            state.mode = Some((width, height, refresh));
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        state: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.frames += 1;
    }
}

delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
