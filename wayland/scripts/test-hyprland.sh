#!/bin/sh
# Check the agent against a real Hyprland in a container. It needs an x86-64
# Linux host with the virtual display driver loaded: sudo modprobe vkms
# The container is privileged, so that it can drive that display.
set -eu
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
docker build -f "$repo/scripts/Dockerfile.blood" -t wayland-bridge-blood-test "$repo"
docker build -t wayland-bridge-hyprland-test "$repo/scripts/hyprland"
bin=$(mktemp -d)
id=$(docker create wayland-bridge-blood-test)
trap 'docker rm "$id" >/dev/null; rm -rf "$bin"' EXIT
docker cp "$id:/usr/local/bin/wayland-bridge-agent" "$bin/agent"
docker run --rm --privileged --network none -v "$bin:/agent:ro" -v "$repo/scripts:/scripts:ro" \
    wayland-bridge-hyprland-test sh /scripts/hyprland/run.sh /agent/agent
