//! Generated client bindings for virtual-keyboard-unstable-v1, vendored from
//! Hyprland's protocols directory (MIT).
#![allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    clippy::all
)]

pub mod virtual_keyboard {
    pub mod client {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/virtual-keyboard-unstable-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("./protocols/virtual-keyboard-unstable-v1.xml");
    }
}
