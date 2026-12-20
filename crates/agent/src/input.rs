//! Targeted Wayland input through Hyprland's virtual keyboard and pointer
//! protocols. Keysyms are level-zero keysyms with explicit modifier keys,
//! matching the X11 agent's input contract.
use crate::{
    Result,
    hypr::Hyprland,
    keymap::{Keymap, Modifier, modifier_for_keysym},
    shm,
    virtual_keyboard::virtual_keyboard::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::AsFd;
use wayland_bridge_protocol::messages::Input;
use wayland_client::{Connection, protocol::wl_pointer};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

const KEY_PRESSED: u32 = 1;
const KEY_RELEASED: u32 = 0;

pub struct InputState {
    keyboard: ZwpVirtualKeyboardV1,
    pointer: ZwlrVirtualPointerV1,
    keymap: Keymap,
    address: u64,
    window_id: u32,
    keys: BTreeMap<u32, u32>,
    buttons: BTreeSet<u8>,
    pointer_position: Option<(u32, u32)>,
    locked: u32,
    started: std::time::Instant,
}

impl InputState {
    pub fn new(
        keyboard: ZwpVirtualKeyboardV1,
        pointer: ZwlrVirtualPointerV1,
        address: u64,
        window_id: u32,
        conn: &Connection,
    ) -> Result<Self> {
        let keymap = Keymap::new()?;
        let file = shm::write_file(keymap.xkb().as_bytes())?;
        keyboard.keymap(1, file.as_fd(), keymap.xkb().len() as u32);
        conn.flush()?;
        drop(file);
        Ok(Self {
            keyboard,
            pointer,
            keymap,
            address,
            window_id,
            keys: BTreeMap::new(),
            buttons: BTreeSet::new(),
            pointer_position: None,
            locked: 0,
            started: std::time::Instant::now(),
        })
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn focused(&self, hypr: &Hyprland) -> Result<bool> {
        Ok(hypr.active_address()? == Some(self.address))
    }

    pub fn needs_focus(&self) -> bool {
        !self.keys.is_empty() || !self.buttons.is_empty()
    }

    fn depressed(&self) -> u32 {
        self.keys
            .keys()
            .filter_map(|keysym| modifier_for_keysym(*keysym))
            .filter_map(|modifier| match modifier {
                Modifier::Depressed(mask) => Some(mask),
                Modifier::Locked(_) => None,
            })
            .fold(0, |mask, bit| mask | bit)
    }

    fn send_modifiers(&self) {
        self.keyboard.modifiers(self.depressed(), 0, self.locked, 0);
    }

    pub fn release(&mut self) -> Result<()> {
        let time = self.time();
        for evdev in self.keys.values().copied() {
            self.keyboard.key(time, evdev + 8, KEY_RELEASED);
        }
        for button in self.buttons.iter().copied() {
            self.pointer.button(
                time,
                linux_button(button).ok_or("unsupported button")?,
                wl_pointer::ButtonState::Released,
            );
        }
        if !self.buttons.is_empty() {
            self.pointer.frame();
        }
        self.keys.clear();
        self.buttons.clear();
        self.pointer_position = None;
        self.send_modifiers();
        Ok(())
    }

    pub fn apply(&mut self, hypr: &Hyprland, input: Input) -> Result<()> {
        if input == Input::ReleaseAll {
            return self.release();
        }
        match input {
            Input::ReleaseAll => unreachable!(),
            Input::Motion { x, y } => {
                self.validate_local(hypr, x, y)?;
                self.pointer_position = Some((x, y));
                let focused = self.focused(hypr)?;
                if !focused && self.buttons.is_empty() {
                    return Ok(());
                }
                self.warp(hypr, x, y)
            }
            Input::Button { button, pressed } => {
                if !(1..=5).contains(&button) {
                    return Err("only core buttons 1 through 5 are supported".into());
                }
                if button > 3 {
                    if pressed {
                        let value = if button == 4 { -15.0 } else { 15.0 };
                        let time = self.time();
                        self.pointer
                            .axis(time, wl_pointer::Axis::VerticalScroll, value);
                        self.pointer.frame();
                    }
                    return Ok(());
                }
                if pressed {
                    let focused = self.focused(hypr)?;
                    if !focused {
                        hypr.focus_window(self.address)?;
                    }
                    let (x, y) = self
                        .pointer_position
                        .ok_or("pointer position unknown before button press")?;
                    self.validate_local(hypr, x, y)?;
                    self.warp(hypr, x, y)?;
                    if hypr.active_address()? != Some(self.address) {
                        return Err("selected window is not focused".into());
                    }
                    let time = self.time();
                    self.pointer.button(
                        time,
                        linux_button(button).ok_or("unsupported button")?,
                        wl_pointer::ButtonState::Pressed,
                    );
                    self.pointer.frame();
                    self.buttons.insert(button);
                } else if self.buttons.remove(&button) {
                    let time = self.time();
                    self.pointer.button(
                        time,
                        linux_button(button).ok_or("unsupported button")?,
                        wl_pointer::ButtonState::Released,
                    );
                    self.pointer.frame();
                }
                Ok(())
            }
            Input::Key { keysym, pressed } => {
                if !self.focused(hypr)? {
                    return self.release();
                }
                if keysym == 0 {
                    return Err("invalid keysym".into());
                }
                let evdev = if let Some(evdev) = self.keys.get(&keysym) {
                    *evdev
                } else {
                    if !pressed {
                        return Ok(());
                    }
                    let evdev = self
                        .keymap
                        .keycode(keysym)
                        .ok_or("keysym has no level-zero keycode")?;
                    if let Some(Modifier::Locked(mask)) = modifier_for_keysym(keysym) {
                        self.locked ^= mask;
                    }
                    self.keys.insert(keysym, evdev);
                    evdev
                };
                self.keyboard.key(
                    self.time(),
                    evdev + 8,
                    if pressed { KEY_PRESSED } else { KEY_RELEASED },
                );
                self.send_modifiers();
                if !pressed {
                    self.keys.remove(&keysym);
                    self.send_modifiers();
                }
                Ok(())
            }
        }
    }

    fn validate_local(&self, hypr: &Hyprland, x: u32, y: u32) -> Result<()> {
        let client = hypr
            .window(self.window_id)?
            .ok_or("selected window vanished")?;
        if x >= client.width()? || y >= client.height()? {
            return Err("pointer outside window".into());
        }
        Ok(())
    }

    fn warp(&self, hypr: &Hyprland, x: u32, y: u32) -> Result<()> {
        let client = hypr
            .window(self.window_id)?
            .ok_or("selected window vanished")?;
        if x >= client.width()? || y >= client.height()? {
            return Err("pointer outside window".into());
        }
        let global_x = client.at[0]
            .checked_add(i64::from(x))
            .ok_or("pointer coordinate overflow")?;
        let global_y = client.at[1]
            .checked_add(i64::from(y))
            .ok_or("pointer coordinate overflow")?;
        Ok(hypr.move_cursor(global_x, global_y)?)
    }
}

fn linux_button(button: u8) -> Option<u32> {
    Some(match button {
        1 => 0x110, // BTN_LEFT
        2 => 0x112, // BTN_MIDDLE
        3 => 0x111, // BTN_RIGHT
        _ => return None,
    })
}
