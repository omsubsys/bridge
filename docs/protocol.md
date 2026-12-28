# wayland-bridge protocol v1

A bounded, versioned protocol for a selected Hyprland Wayland window streamed
over stdin/stdout. The Blood package `src/protocol` in `x11-bridge`
implements it. The framing and
message set are wire-compatible with `x11-bridge` protocol v1, so an existing
v1 consumer can read a Wayland catalogue and stream frames. Native rendering,
SSH profiles and launch policy stay in the consumer.

## Framing

All integers are little endian. Pixels are tightly packed RGBA8 with a
top-left origin.

Each packet has a 32-byte header followed by its payload:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Magic `SEAM` |
| 4 | 2 | Protocol version (`1`) |
| 6 | 2 | Message kind |
| 8 | 4 | Payload length in bytes |
| 12 | 4 | Reserved (`0`) |
| 16 | 8 | Transport generation (nonzero) |
| 24 | 8 | Window identity (nonzero except `Hello` and `Error`) |
| 32 | payload length | Payload |

Packets are limited to 32 MiB (`MAX_PAYLOAD`), headers to 32 bytes, UTF-8 text
to 4096 bytes, and clipboard text to 1 MiB. Lengths are checked before
allocation. Text is never truncated silently by the protocol. EOF is valid
only between packets; a partial header or body is an error.

Message kinds:

| Kind | Value | Payload |
| --- | --- | --- |
| `Hello` | 1 | `capabilities: u32` |
| `Window` | 2 | `width: u32`, `height: u32`, UTF-8 title |
| `Destroy` | 3 | empty |
| `Frame` | 4 | `width: u32`, `height: u32`, RGBA8 pixels |
| `Input` | 5 | see below |
| `Pause` | 6 | empty |
| `Resume` | 7 | empty |
| `Error` | 8 | UTF-8 text |
| `Resize` | 9 | `width: u32`, `height: u32` |
| `Clipboard` | 10 | UTF-8 text |

Capabilities are bit flags: `CAP_CAPTURE = 1`, `CAP_INPUT = 2`,
`CAP_RESIZE = 4`, `CAP_CLIPBOARD = 8`. `wayland-bridge-agent` offers capture
always, and input plus resize only with `--allow-input`. Clipboard is never
offered.

`Input` payloads:

| Tag | Bytes | Meaning |
| --- | --- | --- |
| 0 | `0`, `x: u32`, `y: u32` | Motion to window-local coordinates |
| 1 | `1`, `button: u8`, `pressed: u8` | Core button 1..=5 press or release |
| 2 | `2`, `pressed: u8`, `keysym: u32` | Level-zero keysym press or release |
| 3 | `3` | Release all input held by this transport |

## Catalogue

The agent advertises `Hello { capabilities: 0 }` with a fresh random nonzero
generation and window identity `0`. Each mapped, non-hidden Hyprland client is
sent as `Window` with the same generation and its identity in the window field.

Wayland window identities are the low 32 bits of the Hyprland window address
(the same `handle` taken by `hyprland_toplevel_export_v1.capture_toplevel`).
They are nonzero, unique in a catalogue, and fit in `u32`. The selected window
id passed to `--window` uses the same value, in decimal or `0x`-prefixed hex.
The catalogue ends at EOF. An empty catalogue is valid.

## Streaming session

The agent sends `Hello` with capabilities and a fresh generation, window
identity `0`. The consumer replies with `Hello` using the same generation,
window identity `0`, and a capability subset that includes `CAP_CAPTURE` and
uses only offered capabilities. The selected window then has transport
identity `1` for the rest of the session.

Each captured update is a `Window` metadata packet immediately followed by a
full `Frame` packet of the same dimensions. The agent uses a raw-pixel
correctness milestone: full frames are requested at roughly 30 Hz, and at most
one queued update is retained, so stale full frames are replaced when the
consumer is slow. There is no incremental damage or codec on the wire.

Pause and resume are end-to-end:

- Consumer `Pause` stops capture, releases input, and discards locally queued
  frames. Consumer `Resume` resumes capture and the next update begins with a
  fresh `Window` plus `Frame` pair.
- When Hyprland reports the window unmapped or hidden, the agent releases held
  input and sends `Pause`; a later visible capture sends `Window` plus `Frame`.
  The consumer's client API reports that state as `Hidden` and then a new
  `Window` event.
- Window destruction or close ends the subscription with `Destroy`. The
  consumer client API reports `Destroyed`; EOF also ends a session.
- Malformed messages, stale generations or identities, unsupported
  directions, unavailable capabilities and rejected input terminate the
  transport. The selected application is never killed by disconnect.

Consumer `Resize { width, height }` is available only when `CAP_RESIZE` was
negotiated and the consumer has not paused. It asks Hyprland to resize the
selected window to the logical size matching those frame pixels; the next
capture reports the actual dimensions, so a consumer must accept frames of
another size than it asked for. A tiled window is floated first, stays
floating, and is tagged `wayland-bridge-floated`, because the layout would
otherwise decide its size. Nothing is resized or floated while the window, or
another on its workspace, is fullscreen or maximized, and a tiled window in a
group is left alone.

A button press on a covered part of a window that this stream has resized, or
that carries the tag, raises it first only if the window has the focus and every
window above it that overlaps it anywhere is a floating, unpinned one with the tag, since raising lifts it over
all of them. It is never raised over a dialog or other window that floated by
itself, over a fullscreen or pinned window, or where a layer surface or the
monitor edge is in the way. A tiled window covered in this way, which need not
have been resized, is floated at its own position and size, tagged and raised,
under the same conditions and unless it is in a group; the press is delivered
only if the position is still the same place in the window, and if any of this
fails the window is tiled and untagged again. Motion and scrolling
never float it. Otherwise the press is dropped, as is any press while
Hyprland refuses the window focus. Any program of the same user can set the tag.
It is not removed when the stream ends: another stream may hold the same window,
and a reconnected one would not set it again.

## Input contract

With `--allow-input` the agent offers `CAP_INPUT` and `CAP_RESIZE`. Keyboard
events use Hyprland's virtual keyboard protocol with an embedded US `pc105`
XKB keymap. Keysyms follow the X11-compatible level-zero rule: modifiers are
explicit key presses (`Shift_L`, `Control_L`, `Alt_L`, `Super_L`, and their
right-side variants), not levels folded into the main key's keysym. Key events
are sent as evdev codes (the compositor adds 8 to reach the XKB keycode);
modifier masks are sent through `modifiers`. Lock keys toggle their locked mask. A press of a keysym with no
level-zero keycode is dropped, with a line on standard error; it holds and toggles nothing, and the transport
continues. Keysym zero terminates the transport.

Pointer events use Hyprland's virtual pointer protocol. Motion is in
window-local frame pixels; button 1 is left, 2 middle, 3 right, and 4/5 emit
vertical-axis wheel events. A frame pixel is the window point
`window.at + pixel * window size / frame size`; a pixel outside the frame is
rejected. Before a button press on an unfocused window, the agent focuses the
selected window through Hyprland, warps the pointer there, and checks that the
window is focused before sending the press. A scroll warps the pointer without
focusing. A press or scroll that something else would receive, such as a window
covering this one, is dropped, as is a scroll with no pointer position yet, and
the agent says why on standard error at most once a second. A layer surface
counts as covering only inside the strips its monitor reserves, so a click on a
popup elsewhere reaches the popup.
Wheel presses that have queued with no other input between them are checked once
and then sent one event each, in order. A
compositor that accepts nothing for two seconds ends the transport. Keyboard events are injected only while the selected window has
keyboard focus; pressing a key without focus releases all held input. Focus
loss, `Pause`, hide/unmap, transport errors and EOF release keys and buttons
held by this transport. `Input::ReleaseAll` explicitly releases them.

State held by this transport uses virtual devices visible to the compositor:
other applications and compositor keybindings still observe global input, and
the agent cannot detect or adopt physical keys already held outside the
transport.
