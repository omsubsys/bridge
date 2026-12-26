#!/usr/bin/env python3
"""A window that locks the pointer, as a game does, printing what it gets.

SDL's relative mouse mode takes a zwp_pointer_constraints lock."""

import ctypes
import time

SDL_INIT_VIDEO = 0x20
EVENTS = {0x401: "press", 0x402: "release", 0x403: "scroll"}

sdl = ctypes.CDLL("libSDL3.so.0")
sdl.SDL_Init.argtypes, sdl.SDL_Init.restype = [ctypes.c_uint32], ctypes.c_bool
sdl.SDL_CreateWindow.argtypes = [ctypes.c_char_p, ctypes.c_int, ctypes.c_int, ctypes.c_uint64]
sdl.SDL_CreateWindow.restype = ctypes.c_void_p
sdl.SDL_CreateRenderer.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
sdl.SDL_CreateRenderer.restype = ctypes.c_void_p
sdl.SDL_RenderClear.argtypes = sdl.SDL_RenderPresent.argtypes = [ctypes.c_void_p]
sdl.SDL_SetWindowRelativeMouseMode.argtypes = [ctypes.c_void_p, ctypes.c_bool]
sdl.SDL_SetWindowRelativeMouseMode.restype = ctypes.c_bool
sdl.SDL_PollEvent.argtypes, sdl.SDL_PollEvent.restype = [ctypes.c_void_p], ctypes.c_bool

assert sdl.SDL_Init(SDL_INIT_VIDEO), "no video"
window = sdl.SDL_CreateWindow(b"lock", 640, 480, 0)
renderer = sdl.SDL_CreateRenderer(window, None)
assert window and renderer, "no window"
assert sdl.SDL_SetWindowRelativeMouseMode(window, True), "no relative mouse mode"
event = ctypes.create_string_buffer(128)
print("ready", flush=True)
while True:
    while sdl.SDL_PollEvent(event):
        name = EVENTS.get(ctypes.c_uint32.from_buffer(event).value)
        if name:
            print(name, flush=True)
    sdl.SDL_RenderClear(renderer)
    sdl.SDL_RenderPresent(renderer)
    time.sleep(0.02)
