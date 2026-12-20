//! Safe anonymous shared-memory files for wl_shm and keymap file descriptors.
use std::{
    fs::File,
    io::{self, Write},
    os::unix::fs::FileExt,
};

pub fn anonymous_file(size: usize) -> io::Result<File> {
    if size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty shared memory file",
        ));
    }
    #[cfg(target_os = "linux")]
    let file: File = {
        let fd = rustix::fs::memfd_create(c"wayland-bridge", rustix::fs::MemfdFlags::CLOEXEC)?;
        fd.into()
    };
    #[cfg(not(target_os = "linux"))]
    let file: File = tempfile::tempfile()?;
    file.set_len(size as u64)?;
    Ok(file)
}

pub fn write_file(bytes: &[u8]) -> io::Result<File> {
    let mut file = anonymous_file(bytes.len())?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(file)
}

pub fn read_file(file: &File, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; len];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}
