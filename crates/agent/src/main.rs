//! Hyprland catalogue and selected-window stdio streaming agent.
mod hypr;
mod input;
mod keymap;
mod pixels;
mod shm;
mod stream;
mod virtual_keyboard;

use hypr::Hyprland;
use std::{
    collections::HashSet,
    env,
    error::Error,
    io::{self, Read, Write},
    path::PathBuf,
};
use wayland_bridge_protocol::messages::Message;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn random_generation() -> Result<u64> {
    let mut nonce = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    Ok(u64::from_ne_bytes(nonce).max(1))
}

fn parse_window(text: &str) -> Result<u32> {
    let window = if let Some(hex) = text.strip_prefix("0x") {
        u32::from_str_radix(hex, 16)?
    } else {
        text.parse()?
    };
    if window == 0 {
        return Err("invalid window id".into());
    }
    Ok(window)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut wayland_display = None;
    let mut instance = None;
    let mut window = None;
    let mut allow_input = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wayland-display" if wayland_display.is_none() && i + 1 < args.len() => {
                i += 1;
                wayland_display = Some(args[i].as_str());
            }
            "--instance" if instance.is_none() && i + 1 < args.len() => {
                i += 1;
                instance = Some(args[i].as_str());
            }
            "--window" if window.is_none() && i + 1 < args.len() => {
                i += 1;
                window = Some(parse_window(&args[i])?);
            }
            "--allow-input" if !allow_input => allow_input = true,
            _ => {
                return Err(
                    "usage: wayland-bridge-agent --wayland-display DISPLAY --instance SIGNATURE [--window ID [--allow-input]]"
                        .into(),
                );
            }
        }
        i += 1;
    }
    let wayland_display = wayland_display.ok_or("explicit --wayland-display required")?;
    let instance = instance.ok_or("explicit --instance (HYPRLAND_INSTANCE_SIGNATURE) required")?;
    if wayland_display.is_empty() || (allow_input && window.is_none()) {
        return Err("invalid agent options".into());
    }
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("absolute XDG_RUNTIME_DIR required")?;
    let hypr = Hyprland::new(instance, &runtime_dir)?;
    let generation = random_generation()?;
    if let Some(window) = window {
        let target = hypr
            .window(window)?
            .ok_or("selected Hyprland window was not found")?;
        return stream::run(wayland_display, hypr, target, generation, allow_input);
    }
    let mut clients = hypr.clients()?;
    clients.sort_by_key(|client| client.address().unwrap_or(u64::MAX));
    let mut output = io::BufWriter::new(io::stdout().lock());
    Message::Hello { capabilities: 0 }
        .packet(generation, 0)?
        .write(&mut output)?;
    let mut seen = HashSet::new();
    for client in clients {
        if !client.is_listed() {
            continue;
        }
        let Ok(id) = client.id() else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        Message::Window {
            width: client.width()?,
            height: client.height()?,
            title: stream::truncate_title(client.title),
        }
        .packet(generation, u64::from(id))?
        .write(&mut output)?;
    }
    output.flush()?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("wayland-bridge-agent: {error}");
        std::process::exit(1);
    }
}
