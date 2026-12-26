#!/bin/sh
# Inside the guest container: start Hyprland on the vkms display, then run the checks.
set -eu
export XDG_RUNTIME_DIR=/run/user/0 LIBGL_ALWAYS_SOFTWARE=1 LIBSEAT_BACKEND=seatd SEATD_VTBOUND=0
mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
for card in /sys/class/drm/card?; do
    case "$(readlink -f "$card/device")" in *vkms*) export AQ_DRM_DEVICES="/dev/dri/${card##*/}" ;; esac
done
: "${AQ_DRM_DEVICES:?no vkms card; run sudo modprobe vkms on the host}"
/usr/lib/systemd/systemd-udevd --daemon
udevadm trigger && udevadm settle
seatd -g root > /tmp/seatd.log 2>&1 &
sleep 1
cat > /tmp/hyprland.lua <<'LUA'
hl.monitor({output = "", mode = "1280x720@60", position = "0x0", scale = 1})
hl.config({misc = {disable_hyprland_logo = true}, animations = {enabled = false}})
LUA
Hyprland --i-am-really-stupid -c /tmp/hyprland.lua > /tmp/hyprland.log 2>&1 &
for _ in $(seq 100); do
    [ -S "$XDG_RUNTIME_DIR/wayland-1" ] && break
    sleep 0.2
done
sleep 2
HYPRLAND_INSTANCE_SIGNATURE=$(ls "$XDG_RUNTIME_DIR/hypr")
export HYPRLAND_INSTANCE_SIGNATURE WAYLAND_DISPLAY=wayland-1
pacman -Q hyprland aquamarine
exec python3 /scripts/hyprland/guest.py "$@"
