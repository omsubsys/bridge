//! Minimal synchronous client for the Hyprland IPC sockets.
use serde::Deserialize;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Deserialize)]
pub struct Client {
    pub address: String,
    #[serde(default)]
    pub mapped: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub at: [i64; 2],
    #[serde(default)]
    pub size: [i64; 2],
    #[serde(default)]
    pub title: String,
}

impl Client {
    pub fn address(&self) -> io::Result<u64> {
        parse_address(&self.address)
    }

    /// Protocol catalogue and `--window` identities use the low 32 bits,
    /// matching the handle taken by `hyprland_toplevel_export_v1.capture_toplevel`.
    pub fn id(&self) -> io::Result<u32> {
        let full = self.address()?;
        let id = u32::try_from(full & u64::from(u32::MAX)).map_err(|_| invalid("window id"))?;
        if id == 0 {
            return Err(invalid("zero window id"));
        }
        Ok(id)
    }

    pub fn capture_handle(&self) -> io::Result<u32> {
        self.id()
    }

    pub fn width(&self) -> io::Result<u32> {
        u32::try_from(self.size[0])
            .ok()
            .filter(|w| *w > 0 && *w <= 16384)
            .ok_or_else(|| invalid("window width"))
    }

    pub fn height(&self) -> io::Result<u32> {
        u32::try_from(self.size[1])
            .ok()
            .filter(|h| *h > 0 && *h <= 16384)
            .ok_or_else(|| invalid("window height"))
    }

    pub fn is_listed(&self) -> bool {
        self.mapped && !self.hidden && self.width().is_ok() && self.height().is_ok()
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn parse_address(text: &str) -> io::Result<u64> {
    let trimmed = text.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("invalid Hyprland window address"));
    }
    let address = u64::from_str_radix(hex, 16).map_err(|_| invalid("invalid Hyprland address"))?;
    if address == 0 {
        return Err(invalid("zero Hyprland window address"));
    }
    Ok(address)
}

pub fn canonical_address(address: u64) -> String {
    format!("0x{address:x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HyprEvent {
    Closed(u64),
    Title { address: u64, title: String },
}

pub struct Hyprland {
    socket: PathBuf,
    event_socket: PathBuf,
}

impl Hyprland {
    pub fn new(instance: &str, runtime_dir: &Path) -> io::Result<Self> {
        if instance.is_empty()
            || instance.contains('/')
            || instance == "."
            || instance == ".."
            || instance.contains('\0')
        {
            return Err(invalid("invalid Hyprland instance signature"));
        }
        if !runtime_dir.is_absolute() {
            return Err(invalid("runtime directory must be absolute"));
        }
        let base = runtime_dir.join("hypr").join(instance);
        Ok(Self {
            socket: base.join(".socket.sock"),
            event_socket: base.join(".socket2.sock"),
        })
    }

    fn request(&self, command: &str) -> io::Result<String> {
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.write_all(command.as_bytes())?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut response = String::new();
        stream.take(4 * 1024 * 1024).read_to_string(&mut response)?;
        Ok(response)
    }

    pub fn clients(&self) -> io::Result<Vec<Client>> {
        let response = self.request("j/clients")?;
        serde_json::from_str(&response).map_err(|_| invalid("malformed Hyprland client list"))
    }

    pub fn window(&self, id: u32) -> io::Result<Option<Client>> {
        let mut matches = self
            .clients()?
            .into_iter()
            .filter(|client| client.address().is_ok_and(|address| address as u32 == id));
        let first = matches.next();
        if matches.next().is_some() {
            return Err(invalid("ambiguous Hyprland window id"));
        }
        Ok(first)
    }

    pub fn active_address(&self) -> io::Result<Option<u64>> {
        let response = self.request("j/activewindow")?;
        let value: serde_json::Value =
            serde_json::from_str(&response).map_err(|_| invalid("malformed active window"))?;
        let Some(address) = value.get("address").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        if address.trim().is_empty() {
            return Ok(None);
        }
        parse_address(address).map(Some)
    }

    pub fn dispatch(&self, argument: &str) -> io::Result<()> {
        let response = self.request(&format!("dispatch {argument}"))?;
        if response.trim() == "ok" {
            Ok(())
        } else {
            let message = response.trim();
            Err(io::Error::other(if message.is_empty() {
                "Hyprland rejected dispatch".to_owned()
            } else {
                format!("Hyprland dispatch failed: {message}")
            }))
        }
    }

    pub fn focus_window(&self, address: u64) -> io::Result<()> {
        self.dispatch(&format!(
            "focuswindow address:{}",
            canonical_address(address)
        ))
    }

    pub fn move_cursor(&self, x: i64, y: i64) -> io::Result<()> {
        self.dispatch(&format!("movecursor {x} {y}"))
    }

    pub fn resize_window(&self, address: u64, width: u32, height: u32) -> io::Result<()> {
        self.dispatch(&format!(
            "resizewindowpixel exact {width} {height},address:{}",
            canonical_address(address)
        ))
    }

    pub fn listen_events(&self) -> io::Result<std::sync::mpsc::Receiver<HyprEvent>> {
        let stream = UnixStream::connect(&self.event_socket)?;
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(event) = parse_event(&line)
                    && tx.send(event).is_err()
                {
                    return;
                }
            }
        });
        Ok(rx)
    }
}

fn parse_event(line: &str) -> Option<HyprEvent> {
    let (kind, data) = line.split_once(">>")?;
    match kind {
        "closewindow" => parse_address(data).ok().map(HyprEvent::Closed),
        "windowtitle" => {
            let (address, title) = data.split_once(',')?;
            Some(HyprEvent::Title {
                address: parse_address(address).ok()?,
                title: title.to_owned(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses_and_ids() {
        assert_eq!(parse_address("0x1234abcd").unwrap(), 0x1234abcd);
        assert_eq!(parse_address("1234abcd").unwrap(), 0x1234abcd);
        assert!(parse_address("0x0").is_err());
        assert!(parse_address("nope").is_err());
        let client: Client = serde_json::from_str(
            r#"{"address":"0x123456789abcdef0","mapped":true,"hidden":false,"at":[1,2],"size":[96,64],"title":"test","class":"kitty"}"#,
        )
        .unwrap();
        assert_eq!(client.address().unwrap(), 0x123456789abcdef0);
        assert_eq!(client.id().unwrap(), 0x9abcdef0);
        assert_eq!(client.capture_handle().unwrap(), 0x9abcdef0);
        assert!(client.is_listed());
    }

    #[test]
    fn parses_events() {
        assert_eq!(
            parse_event("closewindow>>55aabbcc"),
            Some(HyprEvent::Closed(0x55aabbcc))
        );
        assert_eq!(
            parse_event("windowtitle>>55aabbcc,hello, world"),
            Some(HyprEvent::Title {
                address: 0x55aabbcc,
                title: "hello, world".into()
            })
        );
        assert_eq!(parse_event("workspace>>1"), None);
    }
}
