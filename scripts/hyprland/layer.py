#!/usr/bin/env python3
"""A layer surface for the guest checks, printing the presses and scrolls it gets."""

import argparse

import cairo
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GtkLayerShell", "0.1")
from gi.repository import Gdk, Gtk, GtkLayerShell  # noqa: E402

parser = argparse.ArgumentParser()
parser.add_argument("--layer", choices=("top", "overlay"), default="top")
parser.add_argument("--anchor", default="", help="edges, comma separated")
parser.add_argument("--size", default="0x0", help="WIDTHxHEIGHT, 0 to stretch between anchors")
parser.add_argument("--exclusive", type=int, default=0)
parser.add_argument("--input", default="all", help="all, none or X,Y,WIDTH,HEIGHT")
options = parser.parse_args()

window = Gtk.Window()
GtkLayerShell.init_for_window(window)
GtkLayerShell.set_layer(window, getattr(GtkLayerShell.Layer, options.layer.upper()))
for edge in filter(None, options.anchor.split(",")):
    GtkLayerShell.set_anchor(window, getattr(GtkLayerShell.Edge, edge.upper()), True)
GtkLayerShell.set_exclusive_zone(window, options.exclusive)
width, height = (int(v) or -1 for v in options.size.split("x"))
window.set_size_request(width, height)
window.add_events(Gdk.EventMask.BUTTON_PRESS_MASK | Gdk.EventMask.SCROLL_MASK)
window.connect("button-press-event", lambda *_: print("press", flush=True))
window.connect("scroll-event", lambda *_: print("scroll", flush=True))
window.show_all()
if options.input != "all":
    region = cairo.Region()
    if options.input != "none":
        region = cairo.Region(cairo.RectangleInt(*(int(v) for v in options.input.split(","))))
    window.input_shape_combine_region(region)
Gtk.main()
