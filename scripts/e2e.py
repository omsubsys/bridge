#!/usr/bin/env python3
"""End-to-end checks of the agent against the mock compositor and Hyprland.

Usage: e2e.py AGENT [NAME-SUBSTRING...]
"""

import os
import re
import shutil
import signal
import struct
import subprocess
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor

from mock import *

# Keysyms.
A, B, SHIFT, CAPS = 0x61, 0x62, 0xFFE1, 0xFFE5
LEFT_BUTTON, RIGHT_BUTTON, MIDDLE_BUTTON = 0x110, 0x111, 0x112
SOURCE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "blood", "agent")
KEY_A, KEY_B, KEY_SHIFT, KEY_CAPS = 30, 48, 42, 58  # evdev codes
USAGE = "usage: wayland-bridge-agent --wayland-display DISPLAY --instance SIGNATURE [--window ID [--allow-input]]"
TESTS = []


def test(function):
    TESTS.append(function)
    return function


def window_payload(width, height, title):
    return struct.pack("<II", width, height) + title.encode()


def holding(fixture, stream):
    """Hold a key, a modifier and a button on the focused window."""
    stream.expect(FRAME)
    stream.motion(5, 6)
    stream.button(1, True)
    stream.key(SHIFT, True)
    stream.key(A, True)
    until(lambda: (KEY_A, 1) in fixture.wayland.keys(), "held key")


def released(fixture):
    until(lambda: (KEY_A, 0) in fixture.wayland.keys(), "key release")
    until(lambda: (KEY_SHIFT, 0) in fixture.wayland.keys(), "modifier release")
    until(lambda: (LEFT_BUTTON, 0) in fixture.wayland.buttons(), "button release")
    until(lambda: fixture.wayland.modifiers()[-1] == (0, 0, 0, 0), "cleared modifier mask")


@test
def catalogue_lists_mapped_hyprland_windows(fixture):
    hello, window = fixture.catalogue()
    assert hello[0] == HELLO and hello[2] == 0 and hello[1] != 0 and hello[3] == bytes(4)
    assert window == (WINDOW, hello[1], 0x12345678, window_payload(96, 64, "Fixture Window"))
    assert fixture.hypr.log == ["j/clients"]


@test
def catalogue_filters_orders_and_bounds_clients(fixture):
    long = "窓" * 2000
    fixture.hypr.clients = [
        client(address="0x900000002", title="second", size=[16384, 1]),
        client(address="0x3", hidden=True),
        client(address="0x4", mapped=False),
        client(address="0x5", size=[0, 10]),
        client(address="0x6", size=[10, 16385]),
        client(address="0x7", size=[-1, 10]),
        client(address="0x800000000", title="zero identity"),
        client(address="nonsense", title="unparsable"),
        client(address="0x800000002", title=long),
        client(address="1", title="first", extra={"nested": [1, 2]}),
    ]
    got = fixture.catalogue()[1:]
    assert [(p[2], p[3][8:].decode()) for p in got] == [(1, "first"), (2, "窓" * 1365)], got
    fixture.hypr.clients = []
    assert len(fixture.catalogue()) == 1


@test
def catalogue_rejects_malformed_client_lists(fixture):
    for reply in (b"{}", b"nonsense", b'[{"mapped":true}]', b'[{"address":1}]', b'[{"address":"1","size":[1]}]',
                  b'[{"address":"1","mapped":null}]', b'[{"address":"1","at":[1.5,2]}]', b'[{"address":"1","address":"2"}]'):
        fixture.hypr.replies["j/clients"] = reply
        status, out, err = fixture.run("--wayland-display", "wayland-test", "--instance", "test")
        assert (status, out, err) == (1, b"", "wayland-bridge-agent: malformed Hyprland client list\n"), (reply, err)


@test
def rejects_bad_options_and_environment(fixture):
    base = ["--wayland-display", "wayland-test", "--instance", "test"]
    cases = [
        (["--nonsense"], USAGE),
        (base + ["--window"], USAGE),
        (base + ["--instance", "test"], USAGE),
        (base + ["--window", "1", "--window", "2"], USAGE),
        (base + ["--window", "1", "--allow-input", "--allow-input"], USAGE),
        ([], "explicit --wayland-display required"),
        (["--instance", "test"], "explicit --wayland-display required"),
        (["--wayland-display", "wayland-test"], "explicit --instance (HYPRLAND_INSTANCE_SIGNATURE) required"),
        (["--wayland-display", "", "--instance", "test"], "invalid agent options"),
        (base + ["--allow-input"], "invalid agent options"),
        (base + ["--window", "0"], "invalid window id"),
        (base + ["--window", "0x0"], "invalid window id"),
        (base + ["--window", ""], "cannot parse integer from empty string"),
        (base + ["--window", "0x"], "cannot parse integer from empty string"),
        (base + ["--window", "12x"], "invalid digit found in string"),
        (base + ["--window", "-1"], "invalid digit found in string"),
        (base + ["--window", "+"], "invalid digit found in string"),
        (base + ["--window", "4294967296"], "number too large to fit in target type"),
        (base + ["--window", "0x100000000"], "number too large to fit in target type"),
        (["--wayland-display", "wayland-test", "--instance", "a/b"], "invalid Hyprland instance signature"),
        (["--wayland-display", "wayland-test", "--instance", ".."], "invalid Hyprland instance signature"),
        (["--wayland-display", "wayland-test", "--instance", "absent"], "No such file or directory (os error 2)"),
        (base + ["--window", "+305419896", "--instance"], USAGE),
        (base + ["--window", "7"], "selected Hyprland window was not found"),
    ]
    for args, reason in cases:
        status, out, err = fixture.run(*args)
        assert (status, out, err) == (1, b"", f"wayland-bridge-agent: {reason}\n"), (args, status, err)
    for env in ({}, {"XDG_RUNTIME_DIR": "relative"}):
        status, out, err = fixture.run(*base, env=env)
        assert (status, err) == (1, "wayland-bridge-agent: absolute XDG_RUNTIME_DIR required\n"), err


@test
def reports_unusable_selected_windows_and_compositors(fixture):
    def fails(reason, window=ADDRESS, display="wayland-test", allow_input=False):
        stream = fixture.stream(window=window, display=display, allow_input=allow_input, read=False)
        status, err = stream.wait()
        assert (status, err) == (1, f"wayland-bridge-agent: {reason}\n"), (reason, status, err)
        assert stream.process.stdout.read() == b""

    fixture.hypr.clients = [client(hidden=True)]
    fails("selected Hyprland window is not mapped")
    fixture.hypr.clients = [client(), client(address="0x112345678")]
    fails("ambiguous Hyprland window id")
    fixture.hypr.clients = [client()]
    fails("No such file or directory (os error 2)", display="absent")
    for missing, allow_input in (("wl_shm", False), ("hyprland_toplevel_export_manager_v1", False),
                                 ("wl_seat", True), ("zwp_virtual_keyboard_manager_v1", True),
                                 ("zwlr_virtual_pointer_manager_v1", True)):
        with Fixture(fixture.agent) as other:
            other.wayland.globals = [g for g in other.wayland.globals if g[0] != missing]
            stream = other.stream(allow_input=allow_input, read=False)
            status, err = stream.wait()
            assert (status, err) == (1, f"wayland-bridge-agent: Wayland compositor does not offer {missing}\n"), err


@test
def capture_only_stream_sends_pixels(fixture):
    stream = fixture.stream()
    assert stream.capabilities == CAPTURE
    window = stream.expect(WINDOW)
    assert window == (WINDOW, stream.generation, 1, window_payload(96, 64, "Fixture Window"))
    frame = stream.next()
    assert frame == (FRAME, stream.generation, 1, struct.pack("<II", 96, 64) + expected_rgba(96, 64))
    assert not fixture.wayland.requests("zwp_virtual_keyboard_manager_v1")
    assert fixture.wayland.requests(name="capture_toplevel")[0][2][1:] == [0, 0x12345678]
    assert all(a[1] == 1 for _, _, a in fixture.wayland.requests(name="copy"))
    stream.eof()
    assert stream.wait() == (0, "")


@test
def converts_inverted_argb_and_padded_frames(fixture):
    fixture.wayland.auto = False
    fixture.wayland.y_invert = True
    fixture.wayland.format = 0
    stream = fixture.stream(window="305419896")
    fixture.wayland.allow()
    assert stream.expect(FRAME)[3][8:] == expected_rgba(96, 64, y_invert=True)
    fixture.wayland.y_invert = False
    fixture.wayland.stride_padding = 16
    fixture.wayland.allow()
    assert stream.expect(FRAME)[3][8:] == expected_rgba(96, 64)


@test
def rejects_unusable_frame_layouts(fixture):
    for change, reason in (({"format": 2}, "unsupported wl_shm pixel format"),
                           ({"width": 0}, "invalid frame dimensions"),
                           ({"height": 16385}, "invalid frame dimensions"),
                           ({"width": 4096, "height": 4096}, "frame exceeds payload limit"),
                           ({"stride_padding": -4}, "frame stride is too small")):
        with Fixture(fixture.agent) as other:
            for name, value in change.items():
                setattr(other.wayland, name, value)
            stream = other.stream()
            assert stream.wait() == (1, f"wayland-bridge-agent: {reason}\n"), reason
            assert [p[0] for p in stream.seen] == [HELLO]


@test
def streams_input_and_lifecycle(fixture):
    stream = fixture.stream(allow_input=True)
    assert stream.capabilities == CAPTURE | CAN_INPUT | CAN_RESIZE
    stream.expect(FRAME)
    until(lambda: fixture.wayland.keymaps, "keymap")
    keymap = fixture.wayland.keymaps[0]
    # A C string holding xkbcommon's own compilation of the layout.
    assert keymap == open(os.path.join(SOURCE, "us-pc105.xkb"), "rb").read() + b"\0"

    # Hyprland loads it with xkbcommon, so xkbcommon must accept it.
    if xkbcli := shutil.which("xkbcli"):
        done = subprocess.run([xkbcli, "compile-keymap", "--from-xkb"], input=keymap.rstrip(b"\0"), capture_output=True)
        # Version 1.5 exits 1 here even on success, so judge by what it printed.
        assert b"modifier_map Shift" in done.stdout and b"ERROR" not in done.stderr, done.stderr.decode()

    # Motion on an unfocused window does not move the desktop pointer.
    stream.motion(5, 6)
    time.sleep(0.08)
    assert not fixture.hypr.dispatches()

    # A button press focuses the window, warps the pointer and clicks.
    stream.button(1, True)
    until(lambda: (LEFT_BUTTON, 1) in fixture.wayland.buttons(), "press")
    assert fixture.hypr.dispatches() == ["focuswindow address:0x12345678", "movecursor 105 206"]
    stream.motion(7, 8)
    until(lambda: "movecursor 107 208" in fixture.hypr.dispatches(), "drag")
    stream.button(1, False)
    until(lambda: (LEFT_BUTTON, 0) in fixture.wayland.buttons(), "release")
    for button, code in ((2, MIDDLE_BUTTON), (3, RIGHT_BUTTON)):
        stream.button(button, True)
        stream.button(button, False)
        until(lambda: (code, 0) in fixture.wayland.buttons(), "button")
    stream.button(4, True)
    stream.button(4, False)
    stream.button(5, True)
    until(lambda: len(fixture.wayland.requests(name="axis")) == 2, "scroll")
    assert [a[1:] for _, _, a in fixture.wayland.requests(name="axis")] == [[0, -15.0], [0, 15.0]]

    # Level-zero keysyms with explicit modifiers.
    stream.key(A, True)
    stream.key(SHIFT, True)
    until(lambda: fixture.wayland.modifiers()[-1:] == [(1, 0, 0, 0)], "shift mask")
    stream.key(A, False)
    stream.key(SHIFT, False)
    stream.key(B, False)  # not held, so ignored
    until(lambda: fixture.wayland.modifiers()[-1:] == [(0, 0, 0, 0)], "no modifiers")
    until(lambda: (KEY_SHIFT, 0) in fixture.wayland.keys(), "shift release")
    assert fixture.wayland.keys() == [(KEY_A, 1), (KEY_SHIFT, 1), (KEY_A, 0), (KEY_SHIFT, 0)]

    # Lock keys toggle their locked bit.
    for expected in (2, 0):
        stream.key(CAPS, True)
        stream.key(CAPS, False)
        until(lambda: fixture.wayland.keys().count((KEY_CAPS, 0)) == (1 if expected else 2), "caps")
        until(lambda: fixture.wayland.modifiers()[-1] == (0, 0, expected, 0), "locked mask")

    # Explicit release.
    stream.key(B, True)
    until(lambda: (KEY_B, 1) in fixture.wayland.keys(), "b")
    stream.release_all()
    until(lambda: (KEY_B, 0) in fixture.wayland.keys(), "release all")

    # Pausing releases held input and stops capture; resuming restarts it.
    stream.key(B, True)
    until(lambda: fixture.wayland.keys().count((KEY_B, 1)) == 2, "b again")
    stream.pause()
    until(lambda: fixture.wayland.keys().count((KEY_B, 0)) == 2, "pause release")
    time.sleep(0.1)
    captures = len(fixture.wayland.requests(name="capture_toplevel"))
    time.sleep(0.15)
    assert len(fixture.wayland.requests(name="capture_toplevel")) == captures
    while not stream.events.empty():
        stream.next()
    stream.release_all()  # allowed while paused
    stream.resume()
    assert stream.expect(WINDOW)
    assert stream.next()[0] == FRAME

    stream.resize(120, 80)
    until(lambda: "resizewindowpixel exact 120 80,address:0x12345678" in fixture.hypr.dispatches(), "resize")

    fixture.wayland.fail_capture = True
    fixture.hypr.clients = []
    assert stream.expect(DESTROY) == (DESTROY, stream.generation, 1, b"")
    assert stream.next() is None
    assert stream.wait() == (0, "")


@test
def keycodes_agree_with_the_keymap(fixture):
    """The agent sends evdev codes; the compositor adds 8 to reach the XKB keycode."""
    keymap = open(os.path.join(SOURCE, "us-pc105.xkb")).read()
    data = open(os.path.join(SOURCE, "keymap_data.blood")).read()
    keysyms, codes = ([int(v) for v in re.search(name + r".*?= \[([\d, ]+)\]", data).group(1).split(",")]
                      for name in ("KEYSYMS", "CODES"))
    keycodes = {name: int(code) for name, code in re.findall(r"<(\w+)>\s*= (\d+);", keymap)}
    first = {keycodes[name]: symbol for name, symbol in
             re.findall(r"key <(\w+)>\s*\{[^}]*?\[\s*(\w+)", keymap)}
    names = {"BackSpace": 0xFF08, "Tab": 0xFF09, "Return": 0xFF0D, "Escape": 0xFF1B, "space": 32,
             "a": 0x61, "1": 0x31, "minus": 0x2D, "Shift_L": 0xFFE1, "Control_L": 0xFFE3}
    for name, keysym in names.items():
        code = codes[keysyms.index(keysym)]
        assert first[code + 8] == name, (name, code, first.get(code + 8))
    assert all(code + 8 in first for code in codes)


@test
def lua_configured_hyprland_gets_lua_dispatchers(fixture):
    fixture.hypr.lua = True
    stream = fixture.stream(allow_input=True)
    stream.expect(FRAME)
    stream.motion(5, 6)
    stream.button(1, True)
    until(lambda: (LEFT_BUTTON, 1) in fixture.wayland.buttons(), "press")
    stream.resize(120, 80)
    until(lambda: fixture.hypr.clients[0]["size"] == [120, 80], "resize")
    # The plain form is tried once; after its refusal only Lua is sent.
    assert fixture.hypr.dispatches() == [
        "focuswindow address:0x12345678",
        "hl.dsp.focus({window = 'address:0x12345678'})",
        "hl.dsp.cursor.move({x = 105, y = 206})",
        "hl.dsp.window.resize({x = 120, y = 80, relative = false, window = 'address:0x12345678'})",
    ]


@test
def scaled_monitor_maps_frame_pixels(fixture):
    fixture.hypr.scale = 2.0
    fixture.hypr.clients = [client(size=[48, 32])]
    stream = fixture.stream(allow_input=True)
    stream.expect(FRAME)  # 96x64: twice the logical size
    stream.motion(91, 61)
    stream.button(1, True)
    until(lambda: (LEFT_BUTTON, 1) in fixture.wayland.buttons(), "press")
    assert fixture.hypr.dispatches()[-1] == "movecursor 145 230"
    stream.resize(120, 80)
    until(lambda: "resizewindowpixel exact 60 40,address:0x12345678" in fixture.hypr.dispatches(), "resize")


@test
def title_events_update_window_metadata(fixture):
    stream = fixture.stream()
    stream.expect(FRAME)
    fixture.hypr.emit(b"windowtitle>>999,other\nworkspace>>1\n\xff\xfe\n")
    fixture.hypr.emit("windowtitle>>12345678,renamed, with a comma")
    wanted = window_payload(96, 64, "renamed, with a comma")
    until(lambda: stream.expect(WINDOW)[3] == wanted, "new title")
    # What Hyprland itself sends: a bare `windowtitle`, then the title in `v2`.
    fixture.hypr.emit("windowtitle>>12345678\nwindowtitlev2>>12345678,again, renamed")
    wanted = window_payload(96, 64, "again, renamed")
    until(lambda: stream.expect(WINDOW)[3] == wanted, "v2 title")


@test
def close_event_delivers_destroy_and_releases(fixture):
    stream = fixture.stream(allow_input=True)
    holding(fixture, stream)
    fixture.hypr.emit("closewindow>>12345678")
    stream.expect(DESTROY)
    released(fixture)
    assert stream.wait() == (0, "")


@test
def hidden_windows_pause_and_return(fixture):
    stream = fixture.stream(allow_input=True)
    holding(fixture, stream)
    fixture.hypr.clients = [client(hidden=True)]
    fixture.wayland.fail_capture = True
    assert stream.expect(PAUSE) == (PAUSE, stream.generation, 1, b"")
    released(fixture)
    time.sleep(0.1)
    assert stream.events.empty()
    fixture.wayland.fail_capture = False
    fixture.hypr.clients = [client()]
    stream.expect(WINDOW)
    assert stream.next()[0] == FRAME
    stream.eof()
    assert stream.wait() == (0, "")


@test
def hidden_window_that_closes_is_destroyed(fixture):
    stream = fixture.stream()
    stream.expect(FRAME)
    fixture.hypr.clients = [client(mapped=False)]
    fixture.wayland.fail_capture = True
    stream.expect(PAUSE)
    fixture.hypr.clients = []
    stream.expect(DESTROY)
    assert stream.wait() == (0, "")


@test
def repeated_capture_failure_is_fatal(fixture):
    stream = fixture.stream(allow_input=True)
    holding(fixture, stream)
    before = len(fixture.wayland.requests(name="capture_toplevel"))
    fixture.wayland.fail_capture = True
    assert stream.wait() == (1, "wayland-bridge-agent: Hyprland failed to capture selected window\n")
    assert len(fixture.wayland.requests(name="capture_toplevel")) - before in (3, 4)
    released(fixture)


@test
def focus_loss_releases_held_input(fixture):
    stream = fixture.stream(allow_input=True)
    holding(fixture, stream)
    fixture.hypr.active = "0x999"
    released(fixture)
    # Keys are dropped while unfocused, and motion no longer moves the pointer.
    keys, moves = len(fixture.wayland.keys()), len(fixture.hypr.dispatches())
    stream.key(B, True)
    stream.motion(1, 1)
    time.sleep(0.15)
    assert len(fixture.wayland.keys()) == keys and len(fixture.hypr.dispatches()) == moves


@test
def consumer_eof_releases_held_input(fixture):
    stream = fixture.stream(allow_input=True)
    holding(fixture, stream)
    stream.eof()
    released(fixture)
    assert stream.wait() == (0, "")


@test
def rejected_consumer_packets_end_the_stream_and_release_input(fixture):
    generation_error = "stale transport generation"
    unavailable = "invalid consumer message or unavailable capability"
    header = packet(PAUSE, 1, 1)
    cases = [
        (lambda s: s.send(PAUSE, generation=s.generation ^ 1), generation_error),
        (lambda s: s.send(PAUSE, window=2), "stale window identity"),
        (lambda s: s.send(HELLO, struct.pack("<I", 1), window=0), "stale window identity"),
        (lambda s: s.send(HELLO, struct.pack("<I", 1)), unavailable),
        (lambda s: s.send(DESTROY), unavailable),
        (lambda s: (s.pause(), s.key(A, True)), unavailable),
        (lambda s: (s.pause(), s.resize(10, 10)), unavailable),
        (lambda s: s.resize(0, 10), "invalid message payload"),
        (lambda s: s.send(INPUT, b"\x09"), "invalid message payload"),
        (lambda s: s.write(b"X" + header[1:]), "unsupported protocol header"),
        (lambda s: s.write(header[:6] + b"\x0b\x00" + header[8:]), "unknown message kind"),
        (lambda s: s.write(header[:8] + struct.pack("<I", 1048577) + header[12:]), "oversized payload"),
        (lambda s: s.write(packet(PAUSE, 0, 1)), "invalid generation or oversized payload"),
        (lambda s: s.write(packet(PAUSE, 1, 0)), "window identity must be nonzero"),
        (lambda s: s.write(packet(PAUSE, 1, 1, b"x")), "control packet must be empty"),
        (lambda s: (s.write(header[:20]), s.eof()), "failed to fill whole buffer"),
        (lambda s: s.key(0x41, True), "keysym has no level-zero keycode"),
        (lambda s: s.key(0, True), "invalid keysym"),
        (lambda s: s.button(6, True), "only core buttons 1 through 5 are supported"),
        (lambda s: s.motion(96, 0), "pointer outside window"),
        (lambda s: s.motion(0, 64), "pointer outside window"),
    ]
    for send, reason in cases:
        with Fixture(fixture.agent) as other:
            stream = other.stream(allow_input=True)
            holding(other, stream)
            send(stream)
            assert stream.wait() == (1, f"wayland-bridge-agent: {reason}\n"), reason
            released(other)


@test
def rejects_bad_handshakes(fixture):
    reason = "wayland-bridge-agent: expected compatible consumer handshake\n"
    for payload, window in ((struct.pack("<I", 0), 0), (struct.pack("<I", 3), 0), (struct.pack("<I", 9), 0),
                            (struct.pack("<I", 1), 1)):
        stream = fixture.stream(handshake=False)
        stream.send(HELLO, payload, window=window)
        assert stream.wait() == (1, reason), (payload, window)
        assert [p[0] for p in stream.seen] == [HELLO]
    stream = fixture.stream(handshake=False)
    stream.resume()
    assert stream.wait() == (1, reason)


@test
def nothing_is_captured_before_the_handshake(fixture):
    stream = fixture.stream(handshake=False)
    time.sleep(0.15)
    assert not fixture.wayland.requests(name="capture_toplevel") and stream.events.empty()
    stream.eof()
    assert stream.wait() == (0, "")


@test
def narrower_handshake_refuses_input(fixture):
    stream = fixture.stream(allow_input=True, handshake=False)
    stream.handshake(CAPTURE)
    stream.expect(FRAME)
    stream.release_all()
    assert stream.wait() == (1, "wayland-bridge-agent: invalid consumer message or unavailable capability\n")


@test
def input_is_refused_without_the_option(fixture):
    stream = fixture.stream(handshake=False)
    stream.handshake(CAPTURE | CAN_INPUT)
    assert stream.wait() == (1, "wayland-bridge-agent: expected compatible consumer handshake\n")


@test
def button_needs_a_position_and_focus(fixture):
    stream = fixture.stream(allow_input=True)
    stream.expect(FRAME)
    stream.button(1, True)
    assert stream.wait() == (1, "wayland-bridge-agent: pointer position unknown before button press\n")
    fixture.hypr.dispatch_reply = "nope"
    stream = fixture.stream(allow_input=True)
    stream.expect(FRAME)
    stream.motion(1, 1)
    fixture.hypr.active = None
    stream.button(1, True)
    assert stream.wait() == (1, "wayland-bridge-agent: Hyprland dispatch failed: nope\n")
    assert not fixture.wayland.buttons()


@test
def compositor_errors_release_input(fixture):
    stream = fixture.stream(allow_input=True)
    holding(fixture, stream)
    fixture.wayland.protocol_error(3, "fixture failure")
    status, err = stream.wait()
    assert status == 1 and err.startswith("wayland-bridge-agent: ") and "fixture failure" in err, err


@test
def compositor_disconnect_ends_the_stream(fixture):
    stream = fixture.stream()
    stream.expect(FRAME)
    fixture.wayland.disconnect()
    status, err = stream.wait()
    assert status == 1 and err.startswith("wayland-bridge-agent: "), (status, err)


@test
def termination_signals_release_input(fixture):
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP, signal.SIGQUIT):
        with Fixture(fixture.agent) as other:
            stream = other.stream(allow_input=True)
            holding(other, stream)
            stream.signal(number)
            # Release first, then die by the same signal, as before.
            assert stream.wait() == (-number, ""), number
            released(other)


@test
def vanished_consumer_releases_input(fixture):
    stream = fixture.stream(allow_input=True, read=False)
    hello = stream.process.stdout.read(36)
    stream.generation = struct.unpack_from("<Q", hello, 16)[0]
    stream.handshake(CAPTURE | CAN_INPUT)
    stream.motion(5, 6)
    stream.button(1, True)
    stream.key(SHIFT, True)
    stream.key(A, True)
    until(lambda: (KEY_A, 1) in fixture.wayland.keys(), "held key")
    stream.process.stdout.close()
    assert stream.wait() == (1, "wayland-bridge-agent: output transport closed\n")
    released(fixture)


@test
def slow_consumers_get_the_newest_frame(fixture):
    # Frames far larger than a pipe buffer.
    fixture.wayland.width, fixture.wayland.height = 512, 384
    fixture.hypr.clients = [client(size=[512, 384])]
    stream = fixture.stream(read=False)
    hello = stream.process.stdout.read(36)
    stream.generation = struct.unpack_from("<Q", hello, 16)[0]
    stream.handshake(CAPTURE)
    time.sleep(0.4)
    fixture.hypr.emit("windowtitle>>12345678,newest")
    captures = len(fixture.wayland.requests(name="capture_toplevel"))
    time.sleep(0.4)
    assert len(fixture.wayland.requests(name="capture_toplevel")) > captures, "capture stalled"
    stream.start_reading()
    titles = []
    deadline = time.monotonic() + 5
    while "newest" not in titles:
        assert time.monotonic() < deadline, "the new title never arrived"
        titles.append(stream.expect(WINDOW)[3][8:].decode())
        assert stream.next()[0] == FRAME
    # One update was being written and one was queued behind it.
    assert len(titles) <= 2, titles


@test
def destroy_to_a_stalled_consumer_times_out(fixture):
    fixture.wayland.width, fixture.wayland.height = 512, 384
    stream = fixture.stream(read=False)
    hello = stream.process.stdout.read(36)
    stream.generation = struct.unpack_from("<Q", hello, 16)[0]
    stream.handshake(CAPTURE)
    time.sleep(0.3)
    fixture.hypr.emit("closewindow>>12345678")
    started = time.monotonic()
    status, err = stream.wait(timeout=8)
    assert (status, err) == (1, "wayland-bridge-agent: output transport stalled during shutdown\n"), err
    assert 1.8 < time.monotonic() - started < 5


@test
def hyprland_that_never_answers_times_out(fixture):
    import socket, tempfile
    base = os.path.join(fixture.runtime, "hypr", "mute")
    os.makedirs(base)
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(os.path.join(base, ".socket.sock"))
    server.listen(1)
    started = time.monotonic()
    status, out, err = fixture.run("--wayland-display", "wayland-test", "--instance", "mute")
    server.close()
    assert status == 1 and out == b"" and err.startswith("wayland-bridge-agent: "), err
    assert 1.8 < time.monotonic() - started < 5




def run_one(agent, function):
    started = time.monotonic()
    try:
        with Fixture(agent) as fixture:
            function(fixture)
        return function.__name__, None, time.monotonic() - started
    except Exception:
        return function.__name__, traceback.format_exc(), time.monotonic() - started


def main():
    agent = os.path.abspath(sys.argv[1])
    wanted = sys.argv[2:]
    chosen = [t for t in TESTS if not wanted or any(w in t.__name__ for w in wanted)]
    assert chosen, "no test matches"
    failures = 0
    started = time.monotonic()
    with ThreadPoolExecutor(3) as pool:
        for name, error, seconds in pool.map(lambda t: run_one(agent, t), chosen):
            print(f"{'FAIL' if error else 'ok  '} {name} ({seconds:.1f}s)", flush=True)
            if error:
                failures += 1
                print(error, flush=True)
    print(f"{len(chosen) - failures} passed, {failures} failed in {time.monotonic() - started:.1f}s")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
