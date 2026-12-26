#!/usr/bin/env python3
"""Run identical scripted sessions against two agents and compare every byte.

Usage: compare.py RUST_AGENT BLOOD_AGENT

The mock serves one frame only when asked, so both agents see the same order of
events. Only the random transport generation and input timestamps are masked.
"""

import sys
import time

from mock import *

SETTLE = 0.08


def masked(stream_packets):
    return [(kind, "generation" if generation else 0, window, payload) for kind, generation, window, payload in stream_packets]


def requests(compositor):
    out = []
    for interface, name, args in compositor.log:
        args = list(args)
        if name in ("key", "button", "axis"):
            args[0] = "time"
        out.append((interface, name, args))
    return out


def transcript(fixture, stream):
    return {
        "stdout": masked(packets(bytes(stream.raw))),
        "wayland": requests(fixture.wayland),
        "keymaps": list(fixture.wayland.keymaps),
        "dispatches": fixture.hypr.dispatches(),
        "queries": sorted(set(fixture.hypr.log)),
    }


def step(action=None):
    if action:
        action()
    time.sleep(SETTLE)


def frame(fixture, stream):
    fixture.wayland.allow()
    stream.expect(FRAME)
    time.sleep(SETTLE)


def finish(stream):
    status = stream.wait()
    time.sleep(SETTLE)
    return status


def session(agent, script, allow_input=True, **options):
    with Fixture(agent) as fixture:
        fixture.wayland.auto = False
        stream = fixture.stream(allow_input=allow_input, **options)
        step()
        status = script(fixture, stream)
        result = transcript(fixture, stream)
        result["status"] = status
        return result


def input_script(fixture, stream):
    frame(fixture, stream)
    step(lambda: stream.motion(5, 6))
    for button in (1, 2, 3):
        step(lambda: stream.button(button, True))
        step(lambda: stream.motion(9, 10))
        step(lambda: stream.button(button, False))
    step(lambda: stream.button(1, False))
    for button in (4, 5):
        step(lambda: stream.button(button, True))
        step(lambda: stream.button(button, False))
    keysyms = [0x61, 0x31, 0x20, 0x3C, 0xB1, 0xFF0D, 0xFF08, 0xFFFF, 0xFF1B, 0xFF09, 0xFF51, 0xFF57, 0xFFBE, 0xFFC9,
               0xFFE1, 0xFFE2, 0xFFE3, 0xFFE4, 0xFFE9, 0xFFEA, 0xFFEB, 0xFFEC, 0xFFE5, 0xFF7F, 0xFF14]
    for keysym in keysyms:
        stream.key(keysym, True)
        stream.key(keysym, True)
        stream.key(keysym, False)
    step()
    # Several held at once, released out of order, then all at once.
    for keysym in (0x62, 0xFFE3, 0x61, 0xFFE1):
        stream.key(keysym, True)
    stream.button(3, True)
    stream.button(1, True)
    step()
    step(stream.release_all)
    step(stream.release_all)
    step(lambda: stream.key(0x61, True))
    step(stream.pause)
    step(stream.release_all)
    step(stream.resume)
    frame(fixture, stream)
    step(lambda: stream.resize(120, 80))
    fixture.wayland.width, fixture.wayland.height = 120, 80
    # The capture already waiting was not yet answered, so it takes the new size.
    frame(fixture, stream)
    step(lambda: stream.key(0xFFE1, True))
    step(stream.eof)
    return finish(stream)


def lifecycle_script(fixture, stream):
    frame(fixture, stream)
    step(lambda: fixture.hypr.emit("windowtitle>>12345678,renamed, again"))
    frame(fixture, stream)
    step(lambda: setattr(fixture.hypr, "clients", [client(hidden=True)]))
    step(lambda: setattr(fixture.wayland, "fail_capture", True))
    stream.expect(PAUSE)
    step()
    step(lambda: setattr(fixture.wayland, "fail_capture", False))
    step(lambda: setattr(fixture.hypr, "clients", [client()]))
    frame(fixture, stream)
    step(lambda: setattr(fixture.hypr, "clients", []))
    step(lambda: setattr(fixture.wayland, "fail_capture", True))
    stream.expect(DESTROY)
    return finish(stream)


def closed_script(fixture, stream):
    frame(fixture, stream)
    step(lambda: stream.motion(1, 1))
    step(lambda: stream.button(1, True))
    step(lambda: stream.key(0x61, True))
    step(lambda: fixture.hypr.emit("closewindow>>12345678"))
    stream.expect(DESTROY)
    return finish(stream)


def failed_capture_script(fixture, stream):
    step(lambda: setattr(fixture.wayland, "fail_capture", True))
    return finish(stream)


def bad_packet_script(fixture, stream):
    fixture.hypr.active = ADDRESS
    frame(fixture, stream)
    step(lambda: stream.key(0x61, True))
    stream.write(b"junk" * 8)
    return finish(stream)


def rejected_key_script(fixture, stream):
    fixture.hypr.active = ADDRESS
    frame(fixture, stream)
    step(lambda: stream.key(0xFFE1, True))
    stream.key(0x41, True)
    return finish(stream)


def view_script(fixture, stream):
    frame(fixture, stream)
    step(stream.pause)
    fixture.wayland.allow()
    time.sleep(SETTLE)
    step(stream.resume)
    frame(fixture, stream)
    step(stream.eof)
    return finish(stream)


def catalogues(agent):
    lists = [
        [],
        [client()],
        [client(address="0x55d0aa2b1c0", title="tab\there \"quoted\" é 窓 🎉", size=[1, 16384]),
         client(address="0X10", title="x" * 5000), client(address=" 0x20 ", title="é" * 3000),
         client(address="0xfffffffff", title="")],
    ]
    out = []
    for clients in lists:
        with Fixture(agent) as fixture:
            fixture.hypr.clients = clients
            out.append(masked(fixture.catalogue()))
    return out


def main():
    rust, blood = sys.argv[1], sys.argv[2]
    scenarios = {
        "catalogues": catalogues,
        "input": lambda a: session(a, input_script),
        "lifecycle": lambda a: session(a, lifecycle_script),
        "close event": lambda a: session(a, closed_script),
        "capture failure": lambda a: session(a, failed_capture_script),
        "bad packet": lambda a: session(a, bad_packet_script),
        "rejected key": lambda a: session(a, rejected_key_script),
        "view only": lambda a: session(a, view_script, allow_input=False),
    }
    different = 0
    for name, scenario in scenarios.items():
        old, new = scenario(rust), scenario(blood)
        if old == new:
            size = "" if name == "catalogues" else (
                f": {len(old['stdout'])} packets, {len(old['wayland'])} Wayland requests, "
                f"{len(old['dispatches'])} dispatches, status {old['status'][0]}")
            print(f"same {name}{size}")
            continue
        different += 1
        print(f"DIFF {name}")
        for key in (old if isinstance(old, dict) else {"all": 0}):
            a, b = (old[key], new[key]) if isinstance(old, dict) else (old, new)
            if a == b:
                continue
            if isinstance(a, list):
                at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
                print(f"  {key}: lengths {len(a)}/{len(b)}, first at {at}:")
                print(f"    rust  {str(a[at:at + 3])[:400]}")
                print(f"    blood {str(b[at:at + 3])[:400]}")
            else:
                print(f"  {key}: rust {a!r}\n         blood {b!r}")
    sys.exit(1 if different else 0)


if __name__ == "__main__":
    main()
