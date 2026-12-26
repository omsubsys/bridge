#!/usr/bin/env python3
"""Check the agent against a running Hyprland with real client windows.

Usage: guest.py AGENT
"""

import json
import os
import re
import signal
import struct
import subprocess
import sys
import threading
import time
import traceback

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
from mock import CAN_INPUT, CAN_RESIZE, CAPTURE, DESTROY, FRAME, HELLO, INPUT, PAUSE, RESIZE, WINDOW, packet, until

AGENT = os.path.abspath(sys.argv[1])
RUNTIME = os.environ["XDG_RUNTIME_DIR"]
INSTANCE = os.environ["HYPRLAND_INSTANCE_SIGNATURE"]
BACKGROUND = (0x33, 0x66, 0x99)
CHECKS = []


def check(function):
    CHECKS.append(function)
    return function


def hyprctl(*args):
    return subprocess.run(["hyprctl", *args], capture_output=True, text=True, timeout=10).stdout.strip()


def clients():
    return json.loads(hyprctl("-j", "clients"))


def active():
    return json.loads(hyprctl("-j", "activewindow")).get("address")


def focus(window):
    assert hyprctl("dispatch", f"hl.dsp.focus({{window = 'address:{window['address']}'}})") == "ok"
    until(lambda: active() == window["address"], "focus")


def find(address):
    return next(c for c in clients() if c["address"] == address)


class Windows:
    """Real client windows, closed afterwards."""

    def __init__(self):
        self.processes = []

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for process in self.processes:
            process.kill()
            process.wait()
        until(lambda: not clients(), "windows to close")

    def open(self, command, **env):
        before = {c["address"] for c in clients()}
        process = subprocess.Popen(command, env={**os.environ, **env}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.processes.append(process)
        window = until(lambda: [c for c in clients() if c["address"] not in before and c["mapped"]], "a window", 15)[0]
        time.sleep(1)
        return find(window["address"]), process

    def terminal(self, script="stty -echo; cat > /tmp/typed"):
        return self.open(["foot", "-o", "colors-dark.background=336699", "sh", "-c", script])

    def viewer(self, path="/tmp/wev.log"):
        window, process = self.open(["sh", "-c", f"exec stdbuf -oL wev > {path}"])
        return window, lambda: open(path).read()


class Agent:
    def __init__(self, window, allow_input=True):
        number = str(int(window["address"], 16) & 0xFFFFFFFF)
        args = [AGENT, "--wayland-display", "wayland-1", "--instance", INSTANCE, "--window", number]
        self.process = subprocess.Popen(
            args + (["--allow-input"] if allow_input else []), env={"XDG_RUNTIME_DIR": RUNTIME},
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.titles, self.frame, self.kinds, self.generation = [], None, [], None
        self._thread = threading.Thread(target=self._read, daemon=True)
        self._thread.start()
        until(lambda: self.generation or self.process.poll() is not None, "hello")
        assert self.generation, self.error()
        self.send(HELLO, struct.pack("<I", CAPTURE | (CAN_INPUT | CAN_RESIZE if allow_input else 0)), window=0)

    def _read(self):
        stream = self.process.stdout
        while len(header := stream.read(32)) == 32:
            _, _, kind, size, _, generation, _ = struct.unpack("<4sHHIIQQ", header)
            payload = stream.read(size)
            self.kinds.append(kind)
            if kind == HELLO:
                self.generation = generation
            elif kind == WINDOW:
                self.titles.append(payload[8:].decode())
            elif kind == FRAME:
                self.frame = (*struct.unpack_from("<II", payload), payload[8:])

    def pixel(self, x, y):
        width, _, rgba = self.frame
        return tuple(rgba[(y * width + x) * 4 :][:3])

    def error(self):
        if self.process.poll() is None:
            return "(still running)"
        return f"exit {self.process.returncode}: {self.process.stderr.read().decode().strip()}"

    def send(self, kind, payload=b"", window=1):
        assert self.process.poll() is None, self.error()
        self.process.stdin.write(packet(kind, self.generation, window, payload))
        self.process.stdin.flush()

    def motion(self, x, y):
        self.send(INPUT, struct.pack("<BII", 0, x, y))

    def button(self, button, pressed):
        self.send(INPUT, struct.pack("<BBB", 1, button, pressed))

    def key(self, keysym, pressed):
        self.send(INPUT, struct.pack("<BBI", 2, pressed, keysym))

    def tap(self, *keysyms):
        for keysym in keysyms:
            self.key(keysym, True)
            time.sleep(0.05)
        for keysym in reversed(keysyms):
            self.key(keysym, False)
            time.sleep(0.05)

    def ready(self):
        until(lambda: self.frame or self.process.poll() is not None, "a frame")
        assert self.frame, self.error()
        return self

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()


def alive(agent):
    time.sleep(0.3)
    assert agent.process.poll() is None, agent.error()


@check
def catalogue_lists_the_real_window(windows):
    window, _ = windows.terminal()
    done = subprocess.run([AGENT, "--wayland-display", "wayland-1", "--instance", INSTANCE],
                          env={"XDG_RUNTIME_DIR": RUNTIME}, capture_output=True, timeout=10)
    assert done.returncode == 0, done.stderr
    assert window["title"].encode() in done.stdout and struct.pack("<II", *window["size"]) in done.stdout


@check
def captures_the_window_pixels(windows):
    window, _ = windows.terminal()
    agent = Agent(window, allow_input=False).ready()
    width, height = agent.frame[:2]
    assert [width, height] == window["size"], (width, height, window["size"])
    assert agent.pixel(width // 2, height - 20) == BACKGROUND, agent.pixel(width // 2, height - 20)
    agent.stop()


@check
def types_the_requested_characters(windows):
    window, _ = windows.terminal()
    focus(window)
    agent = Agent(window).ready()
    agent.tap(0x61)
    agent.tap(0xFFE1, 0x61)
    agent.tap(0x31)
    agent.tap(0x20)
    agent.tap(0x2D)
    agent.tap(0xFF0D)
    time.sleep(0.5)
    alive(agent)
    typed = open("/tmp/typed", "rb").read()
    agent.stop()
    assert typed == b"aA1 -\n", typed


@check
def delivers_standard_keysyms_and_keycodes(windows):
    window, log = windows.viewer()
    focus(window)
    agent = Agent(window).ready()
    agent.tap(0x61)
    agent.tap(0xFFE3, 0x63)
    time.sleep(0.5)
    alive(agent)
    agent.stop()
    keys = re.findall(r"key: (\d+); state: 1 \(pressed\)\s+sym: (\S+)\s+\((\d+)\)", log())
    assert [(k[0], k[2]) for k in keys] == [("38", "97"), ("37", "65507"), ("54", "99")], keys


@check
def clicks_and_scrolls_where_asked(windows):
    window, log = windows.viewer()
    other, _ = windows.terminal()
    focus(other)
    window = find(window["address"])
    agent = Agent(window).ready()
    agent.motion(40, 70)
    agent.button(1, True)
    agent.button(1, False)
    time.sleep(0.3)
    assert active() == window["address"], (agent.error(), "the click did not focus the window")
    agent.motion(123, 45)
    for button in (3, 4):
        agent.button(button, True)
        agent.button(button, False)
    time.sleep(0.5)
    alive(agent)
    agent.stop()
    text = log()
    positions = re.findall(r"motion: time: \d+; x, y: ([\d.]+), ([\d.]+)", text)
    assert positions and [float(v) for v in positions[-1]] == [123, 45], positions[-3:]
    assert re.findall(r"button: (\d+) \(\w+\), state: (\d)", text) == [("272", "1"), ("272", "0"), ("273", "1"), ("273", "0")], text[-2000:]
    assert "axis: time" in text and "value: -15" in text, text[-2000:]


@check
def releases_held_keys_on_eof_and_sigterm(windows):
    window, log = windows.viewer()
    for end in ("eof", "sigterm"):
        focus(window)
        agent = Agent(window).ready()
        agent.key(0x62, True)
        time.sleep(0.3)
        before = log().count("state: 0 (released)")
        if end == "eof":
            agent.process.stdin.close()
        else:
            agent.process.send_signal(signal.SIGTERM)
        agent.process.wait(5)
        until(lambda: log().count("state: 0 (released)") > before, f"release after {end}", 3)


@check
def resizes_the_window(windows):
    window, _ = windows.terminal()
    hyprctl("dispatch", f"hl.dsp.window.float({{window = 'address:{window['address']}', action = 'set'}})")
    agent = Agent(window).ready()
    agent.send(RESIZE, struct.pack("<II", 500, 320))
    time.sleep(0.8)
    alive(agent)
    assert find(window["address"])["size"] == [500, 320], find(window["address"])["size"]
    assert agent.frame[:2] == (500, 320), agent.frame[:2]
    agent.stop()


@check
def follows_the_title_and_reports_closing(windows):
    window, process = windows.terminal("sleep 4; printf '\\033]2;renamed, title\\007'; sleep 60")
    agent = Agent(window).ready()
    until(lambda: "renamed, title" in agent.titles, "the new title", 8)
    process.terminate()
    assert agent.process.wait(5) == 0, agent.error()
    agent._thread.join(2)
    assert agent.kinds[-1] == DESTROY, agent.kinds[-3:]


@check
def keeps_streaming_a_window_that_is_not_shown(windows):
    window, _ = windows.terminal()
    agent = Agent(window).ready()
    hyprctl("dispatch", f"hl.dsp.window.move({{window = 'address:{window['address']}', workspace = 3, follow = false}})")
    time.sleep(0.5)
    agent.frame = None
    agent.ready()
    alive(agent)
    print("  on a hidden workspace:", "paused" if PAUSE in agent.kinds else "still capturing")
    agent.stop()


@check
def maps_frame_pixels_on_a_scaled_monitor(windows):
    window, log = windows.viewer()
    reply = hyprctl("eval", "hl.monitor({output = '', mode = '1280x720@60', position = '0x0', scale = 2})")
    try:
        time.sleep(1.5)
        window = find(window["address"])
        focus(window)
        agent = Agent(window).ready()
        width, height = agent.frame[:2]
        assert [width, height] == [2 * v for v in window["size"]], (reply, width, height, window["size"])
        agent.motion(width - 101, height - 61)
        agent.button(1, True)
        agent.button(1, False)
        time.sleep(0.5)
        alive(agent)
        agent.stop()
        positions = re.findall(r"motion: time: \d+; x, y: ([\d.]+), ([\d.]+)", log())
        want = [(width - 101) // 2, (height - 61) // 2]
        assert positions and [int(float(v)) for v in positions[-1]] == want, (positions[-3:], want)
    finally:
        hyprctl("eval", "hl.monitor({output = '', mode = '1280x720@60', position = '0x0', scale = 1})")
        time.sleep(1)


def main():
    failures = 0
    print(hyprctl("version").splitlines()[0])
    for function in CHECKS:
        try:
            with Windows() as windows:
                function(windows)
            print("ok  ", function.__name__, flush=True)
        except Exception:
            failures += 1
            print("FAIL", function.__name__)
            print("  " + traceback.format_exc().strip().replace("\n", "\n  ")[-1500:], flush=True)
    print(f"{len(CHECKS) - failures} passed, {failures} failed")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
