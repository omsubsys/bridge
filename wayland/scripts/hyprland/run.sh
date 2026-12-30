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
# Poll a command for up to 30 seconds.
wait_for() {
    for _ in $(seq 300); do
        if "$@" > /dev/null 2>&1; then return 0; fi
        sleep 0.1
    done
    echo "timed out waiting for: $*" >&2
    return 1
}
show_logs() {
    status=$?
    [ "$status" -eq 0 ] && return
    for log in /tmp/seatd.log /tmp/hyprland.log "$XDG_RUNTIME_DIR"/hypr/*/hyprland.log; do
        [ -f "$log" ] && { echo "--- $log"; tail -n 400 "$log"; }
    done
}
trap show_logs EXIT
seatd -g root > /tmp/seatd.log 2>&1 &
wait_for test -S /run/seatd.sock
cat > /tmp/hyprland.lua <<'LUA'
hl.monitor({output = "", mode = "1280x720@60", position = "0x0", scale = 1})
hl.config({misc = {disable_hyprland_logo = true}, animations = {enabled = false}})
LUA
Hyprland --i-am-really-stupid -c /tmp/hyprland.lua > /tmp/hyprland.log 2>&1 &
wait_for test -S "$XDG_RUNTIME_DIR/wayland-1"
wait_for sh -c 'test -S "$XDG_RUNTIME_DIR"/hypr/*/.socket.sock'
HYPRLAND_INSTANCE_SIGNATURE=$(ls "$XDG_RUNTIME_DIR/hypr")
export HYPRLAND_INSTANCE_SIGNATURE WAYLAND_DISPLAY=wayland-1
# Ready once it answers and has its output.
wait_for sh -c 'hyprctl -j monitors | grep -q "\"width\": 1280"'
pacman -Q hyprland aquamarine
python3 /scripts/hyprland/guest.py "$@"
