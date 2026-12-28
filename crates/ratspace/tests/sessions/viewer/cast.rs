//! Exercise the chooser and actual Wayland session without a system portal.
use super::{Home, Viewer, until};
use serde_json::json;
use std::{
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    process::Stdio,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool},
};
use wayland_protocols::ext::{
    image_capture_source::v1::client::{
        ext_image_capture_source_v1::ExtImageCaptureSourceV1 as Source,
        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1 as Outputs,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1::{self as frame, ExtImageCopyCaptureFrameV1 as Frame},
        ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1 as Manager, Options},
        ext_image_copy_capture_session_v1::{
            self as session, ExtImageCopyCaptureSessionV1 as Session,
        },
    },
};

#[derive(Default)]
struct Recorder {
    stopped: usize,
    size: Option<(u32, u32)>,
    ready: usize,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Recorder {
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

delegate_noop!(Recorder: ignore wl_output::WlOutput);
delegate_noop!(Recorder: ignore wl_shm::WlShm);
delegate_noop!(Recorder: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Recorder: ignore wl_buffer::WlBuffer);
delegate_noop!(Recorder: ignore Manager);
delegate_noop!(Recorder: ignore Outputs);
delegate_noop!(Recorder: ignore Source);

impl Dispatch<Session, ()> for Recorder {
    fn event(
        state: &mut Self,
        _: &Session,
        event: session::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            session::Event::Stopped => state.stopped += 1,
            session::Event::BufferSize { width, height } => state.size = Some((width, height)),
            _ => {}
        }
    }
}

impl Dispatch<Frame, ()> for Recorder {
    fn event(
        state: &mut Self,
        _: &Frame,
        event: frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            frame::Event::Ready => state.ready += 1,
            frame::Event::Failed { reason } => panic!("capture failed: {reason:?}"),
            _ => {}
        }
    }
}

#[test]
fn portal_requires_consent_and_copies_only_the_selected_region() {
    let home = Home::new();
    let info = home.run(&["open", "cast"]);
    let display = info["wayland_display"].as_str().unwrap();
    let viewer = Viewer::connect(&info);
    assert_eq!(viewer.receive().0, json!({"Hello":1}));
    viewer.send(json!({"Resize":{"width":800,"height":480,"scale":1.0,"tty":true}}));
    let screen = viewer.receive().1.unwrap();
    let conn = Connection::from_socket(UnixStream::connect(display).unwrap()).unwrap();
    let (globals, mut queue) = registry_queue_init::<Recorder>(&conn).unwrap();
    let q = queue.handle();
    let mut recorder = Recorder::default();
    let output: wl_output::WlOutput = globals.bind(&q, 1..=1, ()).unwrap();
    let outputs: Outputs = globals.bind(&q, 1..=1, ()).unwrap();
    let manager: Manager = globals.bind(&q, 1..=1, ()).unwrap();
    let shm: wl_shm::WlShm = globals.bind(&q, 1..=1, ()).unwrap();
    let source = outputs.create_source(&output, &q, ());
    let start = || manager.create_session(&source, Options::empty(), &q, ());
    let denied = start();
    queue.roundtrip(&mut recorder).unwrap();
    assert_eq!(recorder.stopped, 1);
    assert_eq!(recorder.size, None);
    denied.destroy();

    let mut picker = home
        .binary()
        .arg("portal-picker")
        .env("WAYLAND_DISPLAY", display)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The shell can repaint before the chooser is mapped. Wait for the
    // highlighted selection in the middle of the real viewer buffer.
    let mut center = vec![0; 800 * 180 * 4];
    until(|| {
        viewer.send(json!("Ready"));
        assert!(viewer.receive().0["Frame"].is_object());
        screen.read_exact_at(&mut center, 800 * 150 * 4).unwrap();
        center
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 210 && p[1] > 145 && p[2] < 100)
    });
    // The chooser takes input before the foreground terminal. Drag backwards.
    for key in [111, 36] {
        viewer.key(key, true);
        viewer.key(key, false);
    }
    for (point, pressed) in [(0.75, true), (0.25, false)] {
        viewer.send(json!({"Pointer":{"Motion":{"time":1,"data":[point,point]}}}));
        viewer.send(json!({"Pointer":{"Button":{"time":2,"data":{"pressed":pressed,"code":272}}}}));
    }
    until(|| picker.try_wait().unwrap().is_some());
    assert_eq!(
        picker.wait_with_output().unwrap().stdout,
        b"Monitor: ratspace\n"
    );
    let session = start();
    queue.roundtrip(&mut recorder).unwrap();
    assert_eq!(recorder.size, Some((400, 240)));
    let denied = start();
    queue.roundtrip(&mut recorder).unwrap();
    assert_eq!(recorder.stopped, 2);
    denied.destroy();

    let bytes = 400 * 240 * 4;
    let file = tempfile::tempfile().unwrap();
    file.set_len(bytes).unwrap();
    let pool = shm.create_pool(file.as_fd(), bytes as i32, &q, ());
    let buffer = pool.create_buffer(0, 400, 240, 1600, wl_shm::Format::Abgr8888, &q, ());
    let frame = session.create_frame(&q, ());
    frame.attach_buffer(&buffer);
    frame.capture();
    queue.roundtrip(&mut recorder).unwrap();
    viewer.send(json!("Ready"));
    until(|| {
        queue.roundtrip(&mut recorder).unwrap();
        recorder.ready == 1
    });
    let mut pixels = vec![0; bytes as usize];
    file.read_exact_at(&mut pixels, 0).unwrap();
    assert!(pixels.iter().any(|b| *b != 0));
    // A portal may reopen its preview once for the real browser stream.
    frame.destroy();
    session.destroy();
    let stream = start();
    recorder.size = None;
    queue.roundtrip(&mut recorder).unwrap();
    assert_eq!(recorder.size, Some((400, 240)));
    stream.destroy();
    let _denied = start();
    queue.roundtrip(&mut recorder).unwrap();
    assert_eq!(recorder.stopped, 3);
}
