//! Selected-window streaming over stdin/stdout using Hyprland's toplevel
//! export protocol and virtual input protocols.
use crate::{
    Result,
    hypr::{Client as HyprClient, HyprEvent, Hyprland},
    input::InputState,
    pixels::{self, FORMAT_ARGB8888, FORMAT_XRGB8888},
    shm,
    virtual_keyboard::virtual_keyboard::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    virtual_keyboard::virtual_keyboard::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use std::{
    env,
    fs::File,
    io::{self, Write},
    os::fd::AsFd,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use wayland_bridge_protocol::{
    messages::{CAP_CAPTURE, CAP_INPUT, CAP_RESIZE, MAX_CLIPBOARD, MAX_TEXT, Message},
    protocol::{Kind, MAX_PAYLOAD, Packet},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_buffer, wl_registry, wl_seat, wl_shm, wl_shm_pool},
};
use wayland_protocols_hyprland::toplevel_export::v1::client::{
    hyprland_toplevel_export_frame_v1::{self as frame_v1, HyprlandToplevelExportFrameV1},
    hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);

type Mailbox = Arc<(Mutex<Option<Vec<Packet>>>, Condvar)>;

fn publish(mailbox: &Mailbox, messages: Vec<Packet>) {
    let mut queued = mailbox.0.lock().unwrap();
    *queued = Some(messages);
    mailbox.1.notify_one();
}

// Deliver terminal state when possible, but never hang on a stalled consumer.
fn finish(writer: thread::JoinHandle<()>, failed: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !writer.is_finished() {
        if Instant::now() >= deadline {
            return Err("output transport stalled during shutdown".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    writer.join().map_err(|_| "output thread panicked")?;
    if failed.load(Ordering::Acquire) {
        Err("output transport closed".into())
    } else {
        Ok(())
    }
}

struct ShmBuffer {
    file: File,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
}

impl ShmBuffer {
    fn destroy(self) {
        self.buffer.destroy();
        self.pool.destroy();
    }

    fn read_and_convert(&self, y_invert: bool) -> io::Result<Vec<u8>> {
        let len = usize::try_from(u64::from(self.stride) * u64::from(self.height))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?;
        let bytes = shm::read_file(&self.file, len)?;
        pixels::convert(
            self.format,
            self.width,
            self.height,
            self.stride,
            y_invert,
            &bytes,
        )
    }
}

struct Pending {
    frame: HyprlandToplevelExportFrameV1,
    format: Option<u32>,
    width: u32,
    height: u32,
    stride: u32,
    buffer: Option<ShmBuffer>,
    y_invert: bool,
}

pub struct State {
    shm: wl_shm::WlShm,
    export: HyprlandToplevelExportManagerV1,
    pending: Option<Pending>,
    completed: Option<(u32, u32, Vec<u8>)>,
    failed: bool,
    error: Option<String>,
    input: Option<InputState>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore HyprlandToplevelExportManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerManagerV1);

impl Dispatch<HyprlandToplevelExportFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &HyprlandToplevelExportFrameV1,
        event: frame_v1::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if state
            .pending
            .as_ref()
            .is_none_or(|pending| pending.frame.id() != proxy.id())
        {
            return;
        }
        match event {
            frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let Some(pending) = state.pending.as_mut() {
                    pending.format = Some(format.into());
                    pending.width = width;
                    pending.height = height;
                    pending.stride = stride;
                }
            }
            frame_v1::Event::BufferDone => {
                let Some(pending) = state.pending.as_mut() else {
                    return;
                };
                if pending.buffer.is_some() {
                    return;
                }
                let Some(format) = pending.format else {
                    state.error = Some("missing wl_shm buffer information".into());
                    return;
                };
                let result = create_shm_buffer(
                    &state.shm,
                    qh,
                    format,
                    pending.width,
                    pending.height,
                    pending.stride,
                );
                match result {
                    Ok(buffer) => {
                        pending.frame.copy(&buffer.buffer, 1);
                        pending.buffer = Some(buffer);
                    }
                    Err(error) => state.error = Some(error.to_string()),
                }
            }
            frame_v1::Event::Flags { flags } => {
                if let Some(pending) = state.pending.as_mut() {
                    let flags: u32 = flags.into();
                    pending.y_invert = flags & 1 != 0;
                }
            }
            frame_v1::Event::Ready { .. } => {
                let Some(pending) = state.pending.take() else {
                    return;
                };
                let Some(buffer) = pending.buffer else {
                    state.error = Some("captured frame without a buffer".into());
                    return;
                };
                match buffer.read_and_convert(pending.y_invert) {
                    Ok(rgba) => {
                        state.completed = Some((pending.width, pending.height, rgba));
                    }
                    Err(error) => state.error = Some(error.to_string()),
                }
                buffer.destroy();
                pending.frame.destroy();
            }
            frame_v1::Event::Failed => {
                let Some(pending) = state.pending.take() else {
                    return;
                };
                if let Some(buffer) = pending.buffer {
                    buffer.destroy();
                }
                pending.frame.destroy();
                state.failed = true;
            }
            frame_v1::Event::Damage { .. } | frame_v1::Event::LinuxDmabuf { .. } => {}
            _ => {}
        }
    }
}

fn create_shm_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<State>,
    format: u32,
    width: u32,
    height: u32,
    stride: u32,
) -> io::Result<ShmBuffer> {
    let invalid = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
    if !matches!(format, FORMAT_ARGB8888 | FORMAT_XRGB8888) {
        return Err(invalid("unsupported wl_shm pixel format"));
    }
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(invalid("invalid frame dimensions"));
    }
    let row = u64::from(width)
        .checked_mul(4)
        .ok_or_else(|| invalid("frame dimensions overflow"))?;
    let size = row
        .checked_mul(u64::from(height))
        .ok_or_else(|| invalid("frame dimensions overflow"))?;
    if size > (MAX_PAYLOAD - 8) as u64 {
        return Err(invalid("frame exceeds payload limit"));
    }
    if u64::from(stride) < row {
        return Err(invalid("frame stride is too small"));
    }
    let stride = i32::try_from(stride).map_err(|_| invalid("frame stride too large"))?;
    let length = i32::try_from(size).map_err(|_| invalid("frame too large"))?;
    let file = shm::anonymous_file(size as usize)?;
    let pool = shm.create_pool(file.as_fd(), length, qh, ());
    let wl_format = if format == FORMAT_ARGB8888 {
        wl_shm::Format::Argb8888
    } else {
        wl_shm::Format::Xrgb8888
    };
    let buffer = pool.create_buffer(0, width as i32, height as i32, stride, wl_format, qh, ());
    Ok(ShmBuffer {
        file,
        pool,
        buffer,
        width,
        height,
        stride: stride as u32,
        format,
    })
}

pub struct WaylandSession {
    conn: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    pub state: State,
}

impl WaylandSession {
    pub fn connect(display: &str, allow_input: bool, address: u64, window_id: u32) -> Result<Self> {
        let stream = connect_stream(display)?;
        let conn = Connection::from_socket(stream)
            .map_err(|_| io::Error::other("could not connect Wayland socket"))?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let qh = queue.handle();
        let shm: wl_shm::WlShm = bind(&globals, &qh, 1..=1, "wl_shm")?;
        let export: HyprlandToplevelExportManagerV1 =
            bind(&globals, &qh, 1..=2, "hyprland_toplevel_export_manager_v1")?;
        let mut state = State {
            shm,
            export,
            pending: None,
            completed: None,
            failed: false,
            error: None,
            input: None,
        };
        if allow_input {
            let seat: wl_seat::WlSeat = bind(&globals, &qh, 1..=1, "wl_seat")?;
            let keyboard_manager: ZwpVirtualKeyboardManagerV1 =
                bind(&globals, &qh, 1..=1, "zwp_virtual_keyboard_manager_v1")?;
            let pointer_manager: ZwlrVirtualPointerManagerV1 =
                bind(&globals, &qh, 1..=2, "zwlr_virtual_pointer_manager_v1")?;
            let keyboard = keyboard_manager.create_virtual_keyboard(&seat, &qh, ());
            let pointer = pointer_manager.create_virtual_pointer(None, &qh, ());
            state.input = Some(InputState::new(
                keyboard, pointer, address, window_id, &conn,
            )?);
        }
        queue
            .roundtrip(&mut state)
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self {
            conn,
            queue,
            qh,
            state,
        })
    }

    pub fn has_pending(&self) -> bool {
        self.state.pending.is_some()
    }

    pub fn start_capture(&mut self, handle: u32) {
        if self.state.pending.is_some() {
            return;
        }
        let frame = self.state.export.capture_toplevel(0, handle, &self.qh, ());
        self.state.pending = Some(Pending {
            frame,
            format: None,
            width: 0,
            height: 0,
            stride: 0,
            buffer: None,
            y_invert: false,
        });
    }

    pub fn flush(&self) -> Result<()> {
        self.conn.flush()?;
        Ok(())
    }

    pub fn pump(&mut self, timeout: Duration) -> Result<()> {
        self.queue.flush()?;
        self.queue.dispatch_pending(&mut self.state)?;
        if let Some(guard) = self.queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [rustix::event::PollFd::new(
                &fd,
                rustix::event::PollFlags::IN,
            )];
            let timeout = rustix::event::Timespec {
                tv_sec: timeout.as_secs() as _,
                tv_nsec: timeout.subsec_nanos() as _,
            };
            let ready = match rustix::event::poll(&mut fds, Some(&timeout)) {
                Ok(ready) => ready,
                Err(rustix::io::Errno::INTR) => 0,
                Err(error) => return Err(error.into()),
            };
            if ready > 0 && fds[0].revents().contains(rustix::event::PollFlags::IN) {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(error))
                        if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        self.queue.dispatch_pending(&mut self.state)?;
        self.queue.flush()?;
        Ok(())
    }

    pub fn take_frame(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.state.completed.take()
    }

    pub fn take_failed(&mut self) -> bool {
        std::mem::take(&mut self.state.failed)
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.state.error.take()
    }
}

fn bind<I, U>(
    globals: &GlobalList,
    qh: &QueueHandle<State>,
    versions: std::ops::RangeInclusive<u32>,
    name: &str,
) -> Result<I>
where
    I: Proxy + 'static,
    State: Dispatch<I, U> + 'static,
    U: Send + Sync + 'static + Default,
{
    globals
        .bind::<I, State, U>(qh, versions, U::default())
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("Wayland compositor does not offer {name}"),
            )
            .into()
        })
}

fn connect_stream(display: &str) -> io::Result<UnixStream> {
    if display.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "explicit --wayland-display required",
        ));
    }
    let path = Path::new(display);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "absolute XDG_RUNTIME_DIR required for relative --wayland-display",
                )
            })?;
        runtime.join(path)
    };
    UnixStream::connect(path)
}

pub fn truncate_title(mut title: String) -> String {
    while title.len() > MAX_TEXT {
        title.pop();
    }
    title
}

pub fn run(
    wayland_display: &str,
    hypr: Hyprland,
    target: HyprClient,
    generation: u64,
    allow_input: bool,
) -> Result<()> {
    if !target.is_listed() {
        return Err("selected Hyprland window is not mapped".into());
    }
    let address = target.address()?;
    let window_id = target.id()?;
    let handle = target.capture_handle()?;
    let mut title = truncate_title(target.title.clone());
    let mut session = WaylandSession::connect(wayland_display, allow_input, address, window_id)?;
    let capabilities = CAP_CAPTURE
        | if allow_input {
            CAP_INPUT | CAP_RESIZE
        } else {
            0
        };
    let mailbox: Mailbox = Arc::new((Mutex::new(None), Condvar::new()));
    let output_failed = Arc::new(AtomicBool::new(false));
    let writer = {
        let mailbox = Arc::clone(&mailbox);
        let failed = Arc::clone(&output_failed);
        thread::spawn(move || {
            let result = (|| -> io::Result<()> {
                let mut output = io::BufWriter::new(io::stdout().lock());
                Message::Hello { capabilities }
                    .packet(generation, 0)?
                    .write(&mut output)?;
                output.flush()?;
                loop {
                    let mut guard = mailbox.0.lock().unwrap();
                    while guard.is_none() {
                        guard = mailbox.1.wait(guard).unwrap();
                    }
                    let packets = guard.take().unwrap();
                    drop(guard);
                    let mut destroyed = false;
                    for packet in packets {
                        destroyed |= packet.kind == Kind::Destroy;
                        packet.write(&mut output)?;
                    }
                    output.flush()?;
                    if destroyed {
                        return Ok(());
                    }
                }
            })();
            if result.is_err() {
                failed.store(true, Ordering::Release);
            }
        })
    };
    let (tx, rx) = mpsc::sync_channel(16);
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            let packet = Packet::read_limited(&mut stdin, MAX_CLIPBOARD);
            let done = !matches!(packet, Ok(Some(_)));
            if tx.send(packet).is_err() || done {
                break;
            }
        }
    });
    let events = hypr.listen_events().ok();
    let mut negotiated = false;
    let mut negotiated_resize = false;
    let mut negotiated_input = false;
    let mut paused = false;
    let mut hidden = false;
    let mut capture_failures = 0u8;
    let mut last_capture_start = Instant::now() - Duration::from_secs(1);
    let mut writer = Some(writer);
    let result = (|| -> Result<()> {
        loop {
            if output_failed.load(Ordering::Acquire) {
                return Err("output transport closed".into());
            }
            let mut release_input = false;
            for _ in 0..32 {
                match rx.try_recv() {
                    Ok(Ok(Some(packet))) => {
                        if packet.generation != generation {
                            return Err("stale transport generation".into());
                        }
                        let message = Message::decode(&packet)?;
                        if !negotiated {
                            if packet.window != 0
                                || !matches!(message, Message::Hello {capabilities: flags} if flags & CAP_CAPTURE != 0 && flags & !capabilities == 0)
                            {
                                return Err("expected compatible consumer handshake".into());
                            }
                            negotiated_resize = matches!(
                                message,
                                Message::Hello { capabilities: flags } if flags & CAP_RESIZE != 0
                            );
                            negotiated_input = matches!(
                                message,
                                Message::Hello { capabilities: flags } if flags & CAP_INPUT != 0
                            );
                            negotiated = true;
                            continue;
                        }
                        if packet.window != 1 {
                            return Err("stale window identity".into());
                        }
                        match message {
                        Message::Resize { width, height } if negotiated_resize && !paused => {
                            if width == 0 || height == 0 || width > 16384 || height > 16384 {
                                return Err("invalid resize dimensions".into());
                            }
                            hypr.resize_window(address, width, height)?;
                        }
                        Message::Pause => {
                            paused = true;
                            release_input = true;
                        }
                        Message::Resume => {
                            paused = false;
                        }
                        Message::Input(event)
                            if negotiated_input
                                && (!paused
                                    || event == wayland_bridge_protocol::messages::Input::ReleaseAll) =>
                        {
                            if let Some(input) = session.state.input.as_mut()
                                && let Err(error) = input.apply(&hypr, event)
                            {
                                let _ = input.release();
                                let _ = session.flush();
                                return Err(error);
                            }
                        }
                        _ => {
                            return Err(
                                "invalid consumer message or unavailable capability".into()
                            );
                        }
                    }
                    }
                    Ok(Ok(None)) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                    Ok(Err(error)) => return Err(error.into()),
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if let Some(receiver) = events.as_ref() {
                while let Ok(event) = receiver.try_recv() {
                    match event {
                        HyprEvent::Closed(closed) if closed == address => {
                            if let Some(input) = session.state.input.as_mut() {
                                let _ = input.release();
                                let _ = session.flush();
                            }
                            publish(&mailbox, vec![Message::Destroy.packet(generation, 1)?]);
                            return finish(
                                writer.take().ok_or("writer already finished")?,
                                &output_failed,
                            );
                        }
                        HyprEvent::Title {
                            address: changed,
                            title: new_title,
                        } if changed == address => {
                            title = truncate_title(new_title);
                        }
                        _ => {}
                    }
                }
            }
            if release_input && let Some(input) = session.state.input.as_mut() {
                input.release()?;
            }
            if negotiated
                && negotiated_input
                && session
                    .state
                    .input
                    .as_ref()
                    .is_some_and(InputState::needs_focus)
                && hypr.active_address()? != Some(address)
                && let Some(input) = session.state.input.as_mut()
            {
                input.release()?;
            }
            if negotiated
                && !paused
                && !hidden
                && !session.has_pending()
                && last_capture_start.elapsed() >= FRAME_INTERVAL
            {
                last_capture_start = Instant::now();
                session.start_capture(handle);
            }
            session.pump(Duration::from_millis(5))?;
            if let Some(error) = session.take_error() {
                if let Some(input) = session.state.input.as_mut() {
                    let _ = input.release();
                    let _ = session.flush();
                }
                return Err(error.into());
            }
            if session.take_failed() {
                capture_failures = capture_failures.saturating_add(1);
                let window = hypr.window(window_id)?;
                match window {
                    None => {
                        if let Some(input) = session.state.input.as_mut() {
                            input.release()?;
                        }
                        publish(&mailbox, vec![Message::Destroy.packet(generation, 1)?]);
                        return finish(
                            writer.take().ok_or("writer already finished")?,
                            &output_failed,
                        );
                    }
                    Some(client) if !client.is_listed() => {
                        hidden = true;
                        capture_failures = 0;
                        if let Some(input) = session.state.input.as_mut() {
                            input.release()?;
                        }
                        if negotiated {
                            publish(&mailbox, vec![Message::Pause.packet(generation, 1)?]);
                        }
                    }
                    Some(_) => {
                        if capture_failures >= 3 {
                            return Err("Hyprland failed to capture selected window".into());
                        }
                    }
                }
            }
            if hidden {
                match hypr.window(window_id)? {
                    None => {
                        if let Some(input) = session.state.input.as_mut() {
                            input.release()?;
                        }
                        publish(&mailbox, vec![Message::Destroy.packet(generation, 1)?]);
                        return finish(
                            writer.take().ok_or("writer already finished")?,
                            &output_failed,
                        );
                    }
                    Some(client) if client.is_listed() => {
                        hidden = false;
                        last_capture_start = Instant::now() - Duration::from_secs(1);
                    }
                    Some(_) => {}
                }
            }
            if let Some((width, height, rgba)) = session.take_frame()
                && negotiated
                && !paused
                && !hidden
            {
                capture_failures = 0;
                publish(
                    &mailbox,
                    vec![
                        Message::Window {
                            width,
                            height,
                            title: title.clone(),
                        }
                        .packet(generation, 1)?,
                        Message::Frame {
                            width,
                            height,
                            rgba,
                        }
                        .packet(generation, 1)?,
                    ],
                );
            }
        }
    })();
    if let Some(input) = session.state.input.as_mut() {
        let _ = input.release();
    }
    let _ = session.flush();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_truncation_preserves_utf8() {
        let title = "窓".repeat(2000);
        let truncated = truncate_title(title);
        assert!(truncated.len() <= MAX_TEXT);
        assert!(truncated.chars().all(|c| c == '窓'));
    }
}
