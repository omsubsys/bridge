//! Mock Hyprland IPC and Wayland compositor fixtures for the agent binary.
#![cfg(unix)]
#![allow(clippy::single_match, clippy::unneeded_struct_pattern)]

use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::net::UnixListener,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use tempfile::TempDir;

const ADDRESS: &str = "0x12345678";

#[derive(Clone, Default)]
struct HyprShared {
    client: Arc<Mutex<Option<Value>>>,
    active: Arc<Mutex<Option<String>>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl HyprShared {
    fn set_client(&self, value: Option<Value>) {
        *self.client.lock().unwrap() = value;
    }

    fn set_active(&self, address: Option<String>) {
        *self.active.lock().unwrap() = address;
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn handle_hypr_request(request: &str, shared: &HyprShared) -> String {
    let request = request.trim();
    if request == "j/clients" {
        let client = shared.client.lock().unwrap().clone();
        return match client {
            Some(value) if !value.is_null() => format!("[{value}]"),
            _ => "[]".into(),
        };
    }
    if request == "j/activewindow" {
        let active = shared.active.lock().unwrap().clone();
        return match active {
            Some(address) => json!({"address": address}).to_string(),
            None => "{}".into(),
        };
    }
    if let Some(command) = request.strip_prefix("dispatch ") {
        shared.log.lock().unwrap().push(command.to_owned());
        if let Some(selector) = command.strip_prefix("focuswindow address:") {
            shared.set_active(Some(selector.to_owned()));
            return "ok\n".into();
        }
        if let Some(rest) = command.strip_prefix("resizewindowpixel exact ")
            && let Some((size, _selector)) = rest.split_once(',')
        {
            let parts: Vec<_> = size.split_whitespace().collect();
            if parts.len() == 2
                && let (Ok(width), Ok(height)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>())
                && let Some(client) = shared.client.lock().unwrap().as_mut()
            {
                client["size"] = json!([width, height]);
            }
            return "ok\n".into();
        }
        return "ok\n".into();
    }
    format!("unknown request: {request}\n")
}

struct Runtime {
    dir: TempDir,
    hypr: HyprShared,
}

impl Runtime {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("hypr").join("test");
        fs::create_dir_all(&base).unwrap();
        let hypr = HyprShared::default();
        hypr.set_client(Some(json!({
            "address": ADDRESS,
            "mapped": true,
            "hidden": false,
            "at": [100, 200],
            "size": [96, 64],
            "title": "Fixture Window",
            "class": "fixture",
        })));
        let socket_path = base.join(".socket.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        let shared = hypr.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut request = String::new();
                let _ = stream.read_to_string(&mut request);
                let response = handle_hypr_request(&request, &shared);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { dir, hypr }
    }

    fn runtime_dir(&self) -> &Path {
        self.dir.path()
    }
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn catalogue_lists_mapped_hyprland_windows() {
    let runtime = Runtime::new();
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_wayland-bridge-agent"))
            .args(["--wayland-display", "wayland-test", "--instance", "test"])
            .env("XDG_RUNTIME_DIR", runtime.runtime_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let mut reader = std::io::BufReader::new(stdout);
    let first = wayland_bridge_protocol::protocol::Packet::read_limited(&mut reader, 1024 * 1024)
        .unwrap()
        .expect("catalogue hello");
    assert_eq!(first.window, 0);
    let second = wayland_bridge_protocol::protocol::Packet::read_limited(&mut reader, 1024 * 1024)
        .unwrap()
        .expect("catalogue window");
    let message = wayland_bridge_protocol::messages::Message::decode(&second).unwrap();
    match message {
        wayland_bridge_protocol::messages::Message::Window {
            width,
            height,
            title,
        } => {
            assert_eq!((width, height), (96, 64));
            assert_eq!(title, "Fixture Window");
            assert_eq!(second.window, 0x12345678);
            assert_eq!(second.generation, first.generation);
        }
        other => panic!("unexpected catalogue message: {other:?}"),
    }
    assert!(
        wayland_bridge_protocol::protocol::Packet::read_limited(&mut reader, 1024 * 1024)
            .unwrap()
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// Mock Wayland compositor for the Hyprland toplevel export and virtual input
// protocols. It writes a deterministic pixel pattern into the client's own
// wl_shm buffer and records input requests.
// ---------------------------------------------------------------------------
mod server {
    use super::*;
    use std::{
        os::unix::fs::FileExt,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU32, Ordering},
        },
        time::{Duration, Instant},
    };
    use wayland_protocols_hyprland::toplevel_export::v1::server::{
        hyprland_toplevel_export_frame_v1 as frame, hyprland_toplevel_export_manager_v1 as export,
    };
    use wayland_protocols_wlr::virtual_pointer::v1::server::{
        zwlr_virtual_pointer_manager_v1 as pointer_manager,
        zwlr_virtual_pointer_v1 as virtual_pointer,
    };
    use wayland_server::{
        DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
        protocol::{wl_buffer, wl_seat, wl_shm, wl_shm_pool},
    };

    pub mod virtual_keyboard {
        use wayland_server;
        use wayland_server::protocol::*;
        pub mod __interfaces {
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/virtual-keyboard-unstable-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("./protocols/virtual-keyboard-unstable-v1.xml");
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct KeyEvent {
        pub time: u32,
        pub key: u32,
        pub state: u32,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ModifiersEvent {
        pub depressed: u32,
        pub latched: u32,
        pub locked: u32,
        pub group: u32,
    }

    #[derive(Clone, Default)]
    pub struct ServerShared {
        width: Arc<Mutex<u32>>,
        height: Arc<Mutex<u32>>,
        pub copies: Arc<AtomicU32>,
        pub captures: Arc<AtomicU32>,
        pub fail_capture: Arc<AtomicBool>,
        pub handles: Arc<Mutex<Vec<u32>>>,
        pub keymaps: Arc<Mutex<Vec<String>>>,
        pub keys: Arc<Mutex<Vec<KeyEvent>>>,
        pub modifiers: Arc<Mutex<Vec<ModifiersEvent>>>,
        pub buttons: Arc<Mutex<Vec<(u32, u32)>>>,
        pub axes: Arc<Mutex<Vec<(u32, f64)>>>,
        pub pointer_frames: Arc<AtomicU32>,
    }

    impl ServerShared {
        pub fn new(width: u32, height: u32) -> Self {
            let shared = Self::default();
            *shared.width.lock().unwrap() = width;
            *shared.height.lock().unwrap() = height;
            shared
        }

        pub fn size(&self) -> (u32, u32) {
            (*self.width.lock().unwrap(), *self.height.lock().unwrap())
        }
    }

    struct PoolData {
        file: std::fs::File,
    }

    struct BufferData {
        file: std::fs::File,
        offset: i64,
    }

    pub struct Mock {
        pub shared: ServerShared,
    }

    impl GlobalDispatch<wl_shm::WlShm, ()> for Mock {
        fn bind(
            _state: &mut Self,
            _handle: &DisplayHandle,
            _client: &wayland_server::Client,
            resource: New<wl_shm::WlShm>,
            _global_data: &(),
            data_init: &mut DataInit<'_, Self>,
        ) {
            data_init.init(resource, ());
        }
    }

    impl Dispatch<wl_shm::WlShm, ()> for Mock {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &wl_shm::WlShm,
            request: wl_shm::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                wl_shm::Request::CreatePool { id, fd, size: _ } => {
                    data_init.init(
                        id,
                        PoolData {
                            file: std::fs::File::from(fd),
                        },
                    );
                }
                _ => {}
            }
        }
    }

    impl Dispatch<wl_shm_pool::WlShmPool, PoolData> for Mock {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &wl_shm_pool::WlShmPool,
            request: wl_shm_pool::Request,
            data: &PoolData,
            _dhandle: &DisplayHandle,
            data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                wl_shm_pool::Request::CreateBuffer {
                    id,
                    offset,
                    width: _,
                    height: _,
                    stride: _,
                    format: _,
                } => {
                    let file = data.file.try_clone().expect("duplicate pool fd");
                    data_init.init(
                        id,
                        BufferData {
                            file,
                            offset: i64::from(offset),
                        },
                    );
                }
                _ => {}
            }
        }
    }

    impl Dispatch<wl_buffer::WlBuffer, BufferData> for Mock {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &wl_buffer::WlBuffer,
            _request: wl_buffer::Request,
            _data: &BufferData,
            _dhandle: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
        }
    }

    impl GlobalDispatch<wl_seat::WlSeat, ()> for Mock {
        fn bind(
            _state: &mut Self,
            _handle: &DisplayHandle,
            _client: &wayland_server::Client,
            resource: New<wl_seat::WlSeat>,
            _global_data: &(),
            data_init: &mut DataInit<'_, Self>,
        ) {
            data_init.init(resource, ());
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for Mock {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &wl_seat::WlSeat,
            _request: wl_seat::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
        }
    }

    impl GlobalDispatch<export::HyprlandToplevelExportManagerV1, ()> for Mock {
        fn bind(
            _state: &mut Self,
            _handle: &DisplayHandle,
            _client: &wayland_server::Client,
            resource: New<export::HyprlandToplevelExportManagerV1>,
            _global_data: &(),
            data_init: &mut DataInit<'_, Self>,
        ) {
            data_init.init(resource, ());
        }
    }

    impl Dispatch<export::HyprlandToplevelExportManagerV1, ()> for Mock {
        fn request(
            state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &export::HyprlandToplevelExportManagerV1,
            request: export::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                export::Request::CaptureToplevel {
                    frame: new_frame,
                    overlay_cursor: _,
                    handle,
                } => {
                    state.shared.handles.lock().unwrap().push(handle);
                    state.shared.captures.fetch_add(1, Ordering::SeqCst);
                    let frame_resource = data_init.init(new_frame, ());
                    if state.shared.fail_capture.load(Ordering::SeqCst) {
                        frame_resource.failed();
                        return;
                    }
                    let (width, height) = state.shared.size();
                    let stride = width * 4;
                    frame_resource.buffer(wl_shm::Format::Xrgb8888, width, height, stride);
                    frame_resource.buffer_done();
                }
                _ => {}
            }
        }
    }

    impl Dispatch<frame::HyprlandToplevelExportFrameV1, ()> for Mock {
        fn request(
            state: &mut Self,
            _client: &wayland_server::Client,
            resource: &frame::HyprlandToplevelExportFrameV1,
            request: frame::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                frame::Request::Copy {
                    buffer,
                    ignore_damage: _,
                } => {
                    let Some(data) = buffer.data::<BufferData>() else {
                        resource.failed();
                        return;
                    };
                    let (width, height) = state.shared.size();
                    let stride = (width * 4) as usize;
                    let mut bytes = vec![0xaa; stride * height as usize];
                    for y in 0..height as usize {
                        for x in 0..width as usize {
                            let r = (x % 256) as u8;
                            let g = (y % 256) as u8;
                            let b = 0x80u8;
                            let offset = y * stride + x * 4;
                            // XRGB8888 little endian, unused alpha byte zero.
                            bytes[offset..offset + 4].copy_from_slice(&[b, g, r, 0]);
                        }
                    }
                    data.file
                        .write_all_at(&bytes, data.offset as u64)
                        .expect("write mock frame to shm");
                    state.shared.copies.fetch_add(1, Ordering::SeqCst);
                    resource.flags(frame::Flags::empty());
                    resource.ready(0, 0, 0);
                }
                _ => {}
            }
        }
    }

    impl
        GlobalDispatch<
            virtual_keyboard::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
            (),
        > for Mock
    {
        fn bind(
            _state: &mut Self,
            _handle: &DisplayHandle,
            _client: &wayland_server::Client,
            resource: New<
                virtual_keyboard::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
            >,
            _global_data: &(),
            data_init: &mut DataInit<'_, Self>,
        ) {
            data_init.init(resource, ());
        }
    }

    impl
        Dispatch<virtual_keyboard::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, ()>
        for Mock
    {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &virtual_keyboard::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
            request: virtual_keyboard::zwp_virtual_keyboard_manager_v1::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                virtual_keyboard::zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard {
                    seat: _,
                    id,
                } => {
                    data_init.init(id, ());
                }
            }
        }
    }

    impl Dispatch<virtual_keyboard::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1, ()> for Mock {
        fn request(
            state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &virtual_keyboard::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
            request: virtual_keyboard::zwp_virtual_keyboard_v1::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                virtual_keyboard::zwp_virtual_keyboard_v1::Request::Keymap {
                    format: _,
                    fd,
                    size,
                } => {
                    let mut bytes = vec![0; size as usize];
                    std::fs::File::from(fd)
                        .read_exact_at(&mut bytes, 0)
                        .unwrap();
                    state
                        .shared
                        .keymaps
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&bytes).into_owned());
                }
                virtual_keyboard::zwp_virtual_keyboard_v1::Request::Key {
                    time,
                    key,
                    state: key_state,
                } => {
                    state.shared.keys.lock().unwrap().push(KeyEvent {
                        time,
                        key,
                        state: key_state,
                    });
                }
                virtual_keyboard::zwp_virtual_keyboard_v1::Request::Modifiers {
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    group,
                } => {
                    state.shared.modifiers.lock().unwrap().push(ModifiersEvent {
                        depressed: mods_depressed,
                        latched: mods_latched,
                        locked: mods_locked,
                        group,
                    });
                }
                _ => {}
            }
        }
    }

    impl GlobalDispatch<pointer_manager::ZwlrVirtualPointerManagerV1, ()> for Mock {
        fn bind(
            _state: &mut Self,
            _handle: &DisplayHandle,
            _client: &wayland_server::Client,
            resource: New<pointer_manager::ZwlrVirtualPointerManagerV1>,
            _global_data: &(),
            data_init: &mut DataInit<'_, Self>,
        ) {
            data_init.init(resource, ());
        }
    }

    impl Dispatch<pointer_manager::ZwlrVirtualPointerManagerV1, ()> for Mock {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &pointer_manager::ZwlrVirtualPointerManagerV1,
            request: pointer_manager::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                pointer_manager::Request::CreateVirtualPointer { seat: _, id } => {
                    data_init.init(id, ());
                }
                _ => {}
            }
        }
    }

    impl Dispatch<virtual_pointer::ZwlrVirtualPointerV1, ()> for Mock {
        fn request(
            state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &virtual_pointer::ZwlrVirtualPointerV1,
            request: virtual_pointer::Request,
            _data: &(),
            _dhandle: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
            match request {
                virtual_pointer::Request::Button {
                    time: _,
                    button,
                    state: button_state,
                } => {
                    state
                        .shared
                        .buttons
                        .lock()
                        .unwrap()
                        .push((button, u32::from(button_state)));
                }
                virtual_pointer::Request::Axis {
                    time: _,
                    axis: _,
                    value,
                } => {
                    state.shared.axes.lock().unwrap().push((0, value));
                }
                virtual_pointer::Request::Frame {} => {
                    state.shared.pointer_frames.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
        }
    }

    pub struct MockServer {
        dir: tempfile::TempDir,
        pub shared: ServerShared,
        stop: Arc<AtomicBool>,
        join: Option<thread::JoinHandle<()>>,
    }

    impl MockServer {
        pub fn new(width: u32, height: u32) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let socket_path = dir.path().join("wayland-test");
            let socket =
                wayland_server::ListeningSocket::bind_absolute(socket_path).expect("bind socket");
            let display = Display::<Mock>::new().unwrap();
            let handle = display.handle();
            handle.create_global::<Mock, wl_shm::WlShm, _>(1, ());
            handle.create_global::<Mock, wl_seat::WlSeat, _>(1, ());
            handle.create_global::<Mock, export::HyprlandToplevelExportManagerV1, _>(2, ());
            handle.create_global::<Mock, virtual_keyboard::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, _>(1, ());
            handle.create_global::<Mock, pointer_manager::ZwlrVirtualPointerManagerV1, _>(2, ());
            let shared = ServerShared::new(width, height);
            let state_shared = shared.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let join = thread::spawn(move || {
                let mut display = display;
                let mut state = Mock {
                    shared: state_shared,
                };
                while !stop_thread.load(Ordering::SeqCst) {
                    if let Ok(Some(stream)) = socket.accept() {
                        let mut handle = display.handle();
                        handle.insert_client(stream, Arc::new(())).unwrap();
                    }
                    let _ = display.dispatch_clients(&mut state);
                    let _ = display.flush_clients();
                    thread::sleep(Duration::from_millis(2));
                }
            });
            Self {
                dir,
                shared,
                stop,
                join: Some(join),
            }
        }

        pub fn wayland_display(&self) -> std::path::PathBuf {
            self.dir.path().join("wayland-test")
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    pub fn wait_until(mut check: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if check() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    }
}

fn wait_event(
    rx: &mpsc::Receiver<Result<wayland_bridge_protocol::client::Event, String>>,
    mut matches: impl FnMut(&wayland_bridge_protocol::client::Event) -> bool,
) -> wayland_bridge_protocol::client::Event {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline
            .checked_duration_since(std::time::Instant::now())
            .expect("timed out waiting for event");
        match rx.recv_timeout(remaining) {
            Ok(Ok(event)) if matches(&event) => return event,
            Ok(Ok(_)) => continue,
            Ok(Err(error)) => panic!("client error: {error}"),
            Err(error) => panic!("event wait failed: {error}"),
        }
    }
}

#[test]
fn streaming_capture_input_and_lifecycle() {
    use wayland_bridge_protocol::{
        client::{self, Event},
        messages::{CAP_CAPTURE, CAP_INPUT, CAP_RESIZE, Input},
    };
    let runtime = Runtime::new();
    let mock = server::MockServer::new(96, 64);
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_wayland-bridge-agent"))
            .args([
                "--wayland-display",
                mock.wayland_display().to_str().unwrap(),
                "--instance",
                "test",
                "--window",
                "0x12345678",
                "--allow-input",
            ])
            .env("XDG_RUNTIME_DIR", runtime.runtime_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let stdin = child.0.stdin.take().unwrap();
    let (mut events, mut controls) =
        client::connect(stdout, stdin, CAP_CAPTURE | CAP_INPUT | CAP_RESIZE).unwrap();
    assert_eq!(
        events.info().capabilities,
        CAP_CAPTURE | CAP_INPUT | CAP_RESIZE
    );
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        loop {
            match events.next_event() {
                Ok(Some(event)) => {
                    if tx.send(Ok(event)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = tx.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });

    // Initial metadata and full frame.
    let Event::Window(info) = wait_event(&rx, |event| matches!(event, Event::Window(_))) else {
        unreachable!()
    };
    assert_eq!(info.id, 1);
    assert_eq!((info.width, info.height), (96, 64));
    assert_eq!(info.title, "Fixture Window");
    let Event::Frame {
        width,
        height,
        rgba,
    } = wait_event(&rx, |event| matches!(event, Event::Frame { .. }))
    else {
        unreachable!()
    };
    assert_eq!((width, height), (96, 64));
    assert_eq!(rgba.len(), 96 * 64 * 4);
    for (x, y) in [(0usize, 0usize), (1, 0), (0, 1), (95, 63)] {
        let offset = (y * 96 + x) * 4;
        assert_eq!(
            &rgba[offset..offset + 4],
            &[(x % 256) as u8, (y % 256) as u8, 0x80, 255]
        );
    }
    assert!(server::wait_until(|| {
        !mock.shared.keys.lock().unwrap().is_empty()
            || !mock.shared.keymaps.lock().unwrap().is_empty()
    }));
    let keymap = mock.shared.keymaps.lock().unwrap().clone();
    assert!(keymap.iter().any(|map| map.contains("xkb_keymap")));

    // Motion on an unfocused window does not move the desktop pointer.
    controls.input(Input::Motion { x: 5, y: 6 }).unwrap();
    thread::sleep(Duration::from_millis(80));
    assert!(
        !runtime
            .hypr
            .log()
            .iter()
            .any(|line| line.starts_with("movecursor"))
    );

    // Pressing a button focuses the selected window, warps the pointer, and clicks.
    controls
        .input(Input::Button {
            button: 1,
            pressed: true,
        })
        .unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .buttons
        .lock()
        .unwrap()
        .contains(&(0x110, 1))));
    let log = runtime.hypr.log();
    assert!(
        log.contains(&"focuswindow address:0x12345678".to_owned()),
        "{log:?}"
    );
    assert!(log.contains(&"movecursor 105 206".to_owned()), "{log:?}");
    controls
        .input(Input::Button {
            button: 1,
            pressed: false,
        })
        .unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .buttons
        .lock()
        .unwrap()
        .contains(&(0x110, 0))));

    // Keys use level-zero keysyms, explicit modifiers, and evdev+8 keycodes.
    controls
        .input(Input::Key {
            keysym: 0x61,
            pressed: true,
        })
        .unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .keys
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.key == 38 && event.state == 1)));
    controls
        .input(Input::Key {
            keysym: 0xffe1,
            pressed: true,
        })
        .unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .keys
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.key == 50 && event.state == 1)));
    assert!(server::wait_until(|| mock
        .shared
        .modifiers
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.depressed == 1)));
    controls
        .input(Input::Key {
            keysym: 0x61,
            pressed: false,
        })
        .unwrap();
    controls
        .input(Input::Key {
            keysym: 0xffe1,
            pressed: false,
        })
        .unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .keys
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.key == 38 && event.state == 0)));
    assert!(server::wait_until(|| mock
        .shared
        .modifiers
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.depressed == 0)));

    // Pausing releases held input and reports the window hidden.
    controls
        .input(Input::Key {
            keysym: 0x62,
            pressed: true,
        })
        .unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .keys
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.key == 56 && event.state == 1)));
    controls.pause().unwrap();
    assert!(server::wait_until(|| mock
        .shared
        .keys
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.key == 56 && event.state == 0)));
    controls.resume().unwrap();
    let _ = wait_event(&rx, |event| matches!(event, Event::Frame { .. }));

    // Resize is delegated to Hyprland's resize dispatcher.
    controls.resize(120, 80).unwrap();
    assert!(server::wait_until(|| runtime.hypr.log().contains(
        &"resizewindowpixel exact 120 80,address:0x12345678".to_owned()
    )));

    // Closing the window terminates the subscription and the process.
    mock.shared
        .fail_capture
        .store(true, std::sync::atomic::Ordering::SeqCst);
    runtime.hypr.set_client(None);
    let _ = wait_event(&rx, |event| matches!(event, Event::Destroyed));
    controls.disconnect();
    let _ = reader.join();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success(), "agent exited with {status}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "agent did not exit");
        thread::sleep(Duration::from_millis(10));
    }
}
