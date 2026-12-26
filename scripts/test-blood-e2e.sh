#!/bin/sh
# Build-time downloads are allowed; execution has no networking.
set -eu
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
docker build -f "$repo/scripts/Dockerfile.blood" -t wayland-bridge-blood-test "$repo"
docker run --rm --network none wayland-bridge-blood-test
