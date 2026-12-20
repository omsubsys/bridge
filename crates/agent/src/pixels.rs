//! Wayland wl_shm ARGB8888/XRGB8888 to opaque RGBA8 conversion.
use std::io;
use wayland_bridge_protocol::protocol::MAX_PAYLOAD;

pub const FORMAT_ARGB8888: u32 = 0;
pub const FORMAT_XRGB8888: u32 = 1;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn convert(
    format: u32,
    width: u32,
    height: u32,
    stride: u32,
    y_invert: bool,
    data: &[u8],
) -> io::Result<Vec<u8>> {
    if !matches!(format, FORMAT_ARGB8888 | FORMAT_XRGB8888) {
        return Err(invalid("unsupported wl_shm pixel format"));
    }
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(invalid("invalid frame dimensions"));
    }
    let row_bytes = u64::from(width)
        .checked_mul(4)
        .ok_or_else(|| invalid("frame dimensions overflow"))?;
    let size = row_bytes
        .checked_mul(u64::from(height))
        .ok_or_else(|| invalid("frame dimensions overflow"))?;
    if size > (MAX_PAYLOAD - 8) as u64 {
        return Err(invalid("frame exceeds payload limit"));
    }
    let stride = u64::from(stride);
    if stride < row_bytes {
        return Err(invalid("frame stride is too small"));
    }
    let required = stride
        .checked_mul(u64::from(height))
        .ok_or_else(|| invalid("frame dimensions overflow"))?;
    if required > data.len() as u64 {
        return Err(invalid("frame buffer is truncated"));
    }
    let width = width as usize;
    let height = height as usize;
    let stride = stride as usize;
    let mut rgba = Vec::with_capacity(size as usize);
    for row in 0..height {
        let source_row = if y_invert { height - 1 - row } else { row };
        let start = source_row * stride;
        let row_data = &data[start..start + width * 4];
        for pixel in row_data.as_chunks::<4>().0 {
            // Little-endian compositor pixels are B, G, R, unused/alpha.
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_packed_and_padded_argb_and_xrgb() {
        for format in [FORMAT_ARGB8888, FORMAT_XRGB8888] {
            let mut data = vec![
                1, 2, 3, 4, // pixel (0,0): b=1 g=2 r=3
                5, 6, 7, 8, // pixel (1,0): b=5 g=6 r=7
                9, 9, 9, 9, // padding
                10, 11, 12, 13, // pixel (0,1): b=10 g=11 r=12
                14, 15, 16, 17, // pixel (1,1): b=14 g=15 r=16
                9, 9, 9, 9, // padding
            ];
            let rgba = convert(format, 2, 2, 12, false, &data).unwrap();
            assert_eq!(
                rgba,
                [3, 2, 1, 255, 7, 6, 5, 255, 12, 11, 10, 255, 16, 15, 14, 255]
            );
            // The unused byte is never interpreted as alpha.
            data[3] = 0;
            data[7] = 0;
            assert_eq!(convert(format, 2, 2, 12, false, &data).unwrap(), rgba);
        }
    }

    #[test]
    fn flips_inverted_rows() {
        let data = [
            1, 2, 3, 4, // bottom row in memory when y_invert is set
            5, 0, 0, 0, // padding row (stride 8)
            6, 7, 8, 9, // top row
            0, 0, 0, 0,
        ];
        let rgba = convert(FORMAT_XRGB8888, 1, 2, 8, true, &data).unwrap();
        assert_eq!(rgba, [8, 7, 6, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn rejects_bad_geometry_formats_and_buffers() {
        assert!(matches!(
            convert(2, 1, 1, 4, false, &[0; 4]),
            Err(ref e) if e.kind() == io::ErrorKind::InvalidData
        ));
        assert!(convert(0, 0, 1, 4, false, &[]).is_err());
        assert!(convert(0, 16385, 1, 65540, false, &[]).is_err());
        assert!(convert(0, 2, 1, 7, false, &[0; 16]).is_err());
        assert!(convert(0, 2, 1, 8, false, &[0; 7]).is_err());
        assert!(convert(1, 1, 2, 4, false, &[0; 7]).is_err());
    }
}
