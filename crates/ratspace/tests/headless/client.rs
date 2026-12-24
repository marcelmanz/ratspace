//! Minimal shared-memory XDG client. Request a second frame after the first callback.
use smithay::reexports::rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    os::{fd::AsFd, unix::net::UnixStream},
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool,
        wl_surface,
    },
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Default)]
struct Client {
    mode: Option<(i32, i32, i32)>,
    configured: bool,
    frames: u32,
    closed: bool,
}

pub(super) fn exercise(socket: UnixStream, inspect: impl FnOnce()) {
    let connection = Connection::from_socket(socket).unwrap();
    let (registry, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let handle = queue.handle();
    let bind = 1..=1;
    let compositor: wl_compositor::WlCompositor = registry.bind(&handle, bind.clone(), ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = registry.bind(&handle, bind.clone(), ()).unwrap();
    let shm: wl_shm::WlShm = registry.bind(&handle, bind.clone(), ()).unwrap();
    let _output: wl_output::WlOutput = registry.bind(&handle, bind, ()).unwrap();
    let surface = compositor.create_surface(&handle, ());
    let xdg = wm.get_xdg_surface(&surface, &handle, ());
    let window = xdg.get_toplevel(&handle, ());
    window.set_title("Virtual window".into());
    surface.commit();
    let mut client = Client::default();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.configured);
    assert_eq!(client.mode, Some((1280, 720, 60000)));

    let file = tempfile::tempfile().unwrap();
    file.set_len(64 * 64 * 4).unwrap();
    let pool = shm.create_pool(file.as_fd(), 64 * 64 * 4, &handle, ());
    let buffer = pool.create_buffer(0, 64, 64, 64 * 4, wl_shm::Format::Xrgb8888, &handle, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, 64, 64);
    for expected in 1..=2 {
        surface.frame(&handle, ());
        surface.commit();
        wait_for(&mut queue, &mut client, |c| c.frames == expected);
    }
    inspect();
    wait_for(&mut queue, &mut client, |c| c.closed);
    window.destroy();
    xdg.destroy();
    surface.destroy();
    queue.roundtrip(&mut client).unwrap();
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

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Close = event {
            state.closed = true;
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
