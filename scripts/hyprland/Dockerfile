# Arch Linux's Hyprland, the compositor Omarchy ships, rendering in software.
# The image and package snapshot are pinned; move both together.
FROM archlinux:base-20261220.0.641360
RUN echo 'Server = https://archive.archlinux.org/repos/2026/12/20/$repo/os/$arch' > /etc/pacman.d/mirrorlist \
    && pacman -Syu --noconfirm --needed hyprland foot wev mesa seatd python ttf-dejavu libxkbcommon \
       gtk3 gtk-layer-shell python-gobject python-cairo sdl3
