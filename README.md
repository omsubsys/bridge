# wayland-bridge

Rust protocol library and Hyprland agent for streaming a native Wayland window
over stdin/stdout. No xpra dependency or wire compatibility. Native rendering
and SSH profile management belong to the consumer.

`wayland-bridge-protocol` provides catalogue reading, capability negotiation,
validated frame/lifecycle events and separate read/control handles. Its v1
framing and message set are wire-compatible with `x11-bridge` protocol v1. See
[protocol.md](docs/protocol.md).

`wayland-bridge-agent` targets **Hyprland** (the Wayland compositor used by
Omarchy). It is the native-Wayland counterpart to `x11-bridge`:

- Catalogue and window metadata come from Hyprland's IPC socket
  (`$XDG_RUNTIME_DIR/hypr/<HYPRLAND_INSTANCE_SIGNATURE>/.socket.sock`).
- Selected-window capture uses `hyprland_toplevel_export_v1` with `wl_shm`
  buffers, converting XRGB8888/ARGB8888 pixels to opaque RGBA8 instead of the
  X11 Composite path. Window identities are the low 32 bits of the Hyprland
  window address, the same `handle` taken by `capture_toplevel`.
- With `--allow-input`, input uses Hyprland's virtual keyboard and virtual
  pointer protocols, with an embedded US `pc105` XKB keymap (parsed by the
  pure-Rust `wayland-keyboard` crate) and Hyprland IPC for focus, cursor warp and
  `resizewindowpixel`.
- Titles follow Hyprland's event socket while running; initial metadata comes
  from the client list.

This is a raw-pixel, per-window correctness milestone: full frames are requested
at roughly 30 Hz and stale queued frames are replaced when the consumer is slow.
It is not a compressed remote-desktop implementation and does not use portals,
PipeWire, screen capture of the whole output, or a generic Wayland compositor
backend.

## Build and run

Rust 1.88 or newer is required. The workspace has no `unsafe` code
(`unsafe_code = "forbid"`) and the agent and its mock tests build on Linux and
macOS with pure-Rust Wayland client/server backends. The agent still requires a
real Hyprland session to capture and inject input.

```sh
cargo build --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The CLI requires the Wayland display socket and the Hyprland instance signature
explicitly. `WAYLAND_DISPLAY` may be a socket name resolved under an absolute
`XDG_RUNTIME_DIR`, or an absolute socket path. `HYPRLAND_INSTANCE_SIGNATURE`
selects `$XDG_RUNTIME_DIR/hypr/<signature>/.{socket,socket2}.sock`.

```sh
# One-shot binary catalogue. Window ids are low 32-bit Hyprland addresses.
target/debug/wayland-bridge-agent \
  --wayland-display "$WAYLAND_DISPLAY" \
  --instance "$HYPRLAND_INSTANCE_SIGNATURE" > catalogue.bin

# Streaming consumer ... the consumer selects the window id (decimal or 0x hex).
target/debug/wayland-bridge-agent \
  --wayland-display "$WAYLAND_DISPLAY" \
  --instance "$HYPRLAND_INSTANCE_SIGNATURE" \
  --window "$WAYLAND_BRIDGE_WINDOW"
```

Add `--allow-input` to offer `CAP_INPUT` and `CAP_RESIZE`; capture is read-only
by default. Diagnostics go to stderr, protocol data to stdout. The catalogue
lists only mapped, non-hidden clients with valid dimensions and nonzero unique
low-32-bit identities.

Hyprland must expose `hyprland_toplevel_export_manager_v1` (protocol versions
1-2) for capture; `--allow-input` additionally requires `zwp_virtual_keyboard_manager_v1`
and `zwlr_virtual_pointer_manager_v1`. If `ecosystem:enforce_permissions` is
enabled in a Hyprland build that gates screenshare protocols, allow the agent
binary for screencopy. The README cannot replace checking your compositor's
protocol/permission configuration; real Omarchy desktop acceptance remains
separate from the mock fixture.

## Transport contract

See [protocol.md](docs/protocol.md) for framing and session rules. In streaming
mode the agent sends `Hello` with a fresh random generation and window identity
0. The consumer replies with `Hello` using that generation and a supported
capability subset that includes capture. The selected window then has identity
1 for that transport.

Each update is `Window` metadata followed by a complete `Frame`. Consumer
`Pause` stops capture, releases held input and discards locally queued frames;
`Resume` requests fresh frames. When the window is unmapped or hidden the agent
releases held input and emits `Pause`; a later visible capture resumes with a
new `Window`/`Frame` pair. Destroy terminates the subscription. EOF ends the
transport. Applications survive disconnect.

Malformed messages, stale identities, unsupported directions and rejected
input terminate the transport and release held input. Text is limited to 4096
bytes; packets are limited to 32 MiB, consumer payloads to 1 MiB. Clipboard is
not offered by this agent (the v1 protocol retains the wire message for
compatibility with `x11-bridge`).

## Input

Pointer coordinates are window-local pixels. Pointer motion is warped to the
desktop position through Hyprland only while the selected window is focused or
a button is held; an unfocused click focuses the selected window first. Core
buttons 1 through 5 are accepted (1 left, 2 middle, 3 right; 4/5 emit wheel
axis events).

Keyboard input accepts level-zero keysyms with explicit modifier key presses,
matching `x11-bridge`. Keys are translated through the embedded US `pc105`
keymap to `evdev + 8` XKB keycodes; modifier keys update the virtual keyboard
modifier mask, and lock keys toggle their locked bit. Unsupported keysyms are
rejected. Keyboard events are injected only while the selected window has
Hyprland keyboard focus: pressing a key while unfocused releases held input.
Focus loss, pause, hide/unmap, transport errors and transport EOF release keys
and buttons held by this transport. `Input::ReleaseAll` releases them
explicitly.

Input is global desktop input from virtual devices. Physical input, compositor
shortcuts, grabs by other applications, keyboard layout changes made after
startup and compositor policies still affect delivery; the agent cannot detect
or adopt physical keys already held outside the transport. Abrupt process
termination or compositor failure cannot guarantee input cleanup.

`Resize { width, height }` is available when `CAP_RESIZE` is negotiated and the
consumer is not paused; it dispatches Hyprland's
`resizewindowpixel exact <width> <height>,address:0x...`.

## Verification

`cargo test --workspace --locked` runs protocol unit/client tests, agent unit
tests, and mock end-to-end tests. The mock fixture starts a real pure-Rust
Wayland server implementing `wl_shm`, `hyprland_toplevel_export_v1`, virtual
keyboard and virtual pointer, plus mock Hyprland request/event sockets. It
checks:

- catalogue filtering and window metadata;
- initial full-frame pixels, XRGB8888 -> RGBA8 conversion and payload limits;
- handshake capability negotiation;
- pointer click focus/warp/button delivery;
- level-zero keysym mapping, explicit modifiers and modifier masks;
- pause releasing held input, resume frames, resize dispatch and window close
  terminating with `Destroy` and clean process exit.

These fixture tests validate the bridge protocol implementation, not real
compositor behavior. Live acceptance against an authenticated Hyprland/Omarchy
session (GPU capture formats, real focus/input policy and latency) has not been
recorded yet. Run the Docker-free test suite anywhere Rust and Unix sockets are
available; no host desktop or remote machine is used.

## Private session configuration

Keep connection settings in your shell or a file outside the repository. `.env`,
`.env.*`, `*.local` and `private/` are ignored as an additional guard; the repo
does not read them automatically. The agent only takes explicit CLI arguments
and `XDG_RUNTIME_DIR` from the environment.

Audio and codecs are outside the bridge protocol. The consumer handles native
macOS rendering.
