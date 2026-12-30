# bridge

Two Blood agents that stream one window of a Linux desktop to a consumer over
stdin and stdout, speaking the same SEAM v1 protocol.

| Folder | What it is |
| --- | --- |
| [`x11/`](x11/README.md) | The X11 agent: lists windows, streams one with opt-in input, resize and clipboard, and launches applications. Also holds the protocol package, `x11/src/protocol`. |
| [`wayland/`](wayland/README.md) | The Hyprland agent for native Wayland windows. |

## Build and test

Both need Docker on Linux x86-64 or ARM64. Run from the repository root:

```sh
sh x11/scripts/test-blood-e2e.sh
sh wayland/scripts/test-blood-e2e.sh
```

The checks against a real Hyprland need an x86-64 Linux host:

```sh
sudo modprobe -a vkms uinput
sh x11/scripts/test-hyprland.sh
sh wayland/scripts/test-hyprland.sh
```

Each folder's README has the details.

## Using the protocol package

```
Dep { name: "protocol", source: .Git { url: "https://github.com/omsubsys/bridge", rev: "<commit>", path: "x11/src/protocol" } }
```

## Releases

The agents are versioned separately. A tag `x11-vVERSION` or
`wayland-vVERSION`, matching that agent's `package.blood`, publishes a release.

## The old repositories

This repository holds the history of
[omsubsys/x11-bridge](https://github.com/omsubsys/x11-bridge) and
[omsubsys/wayland-bridge](https://github.com/omsubsys/wayland-bridge). They are
still there, and some consumers still build from them. Development is moving
here, and they are due to be archived once the consumers have moved.

## License

[MIT](LICENSE).
