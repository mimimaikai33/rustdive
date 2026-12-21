//! The recording dot as PNG bytes, rendered and encoded here.
//!
//! The menu bar shows the capture session as a red point in a second status
//! item — the same shape macOS itself uses for its own screen-recording
//! indicator. Three ways were weighed and this one won:
//!
//! * An SF Symbol (`circle.fill`) is tinted by the system when it is a
//!   template image, and the menu bar's first item deliberately stays a
//!   template so it reads right in light and dark mode. A recording dot must
//!   stay red in both, so a template symbol is the wrong tool.
//! * A symbol configuration with palette colours exists only since macOS 12
//!   and needs a chain of `objc_msgSend` calls whose signatures can only be
//!   verified on a running system.
//! * A PNG drawn here is deterministic, testable without a window, and needs
//!   no foreign crate — the same route `rustdive-icon` takes for the app icon.
//!
//! The image is rendered at twice its point size and handed to AppKit with
//! `setSize:`, so it stays crisp on a Retina display and scales down cleanly
//! on a 1x one.

/// The dot's edge length in points, as the status item shows it.
pub const SIZE_PT: f64 = 18.0;
/// The dot's edge length in pixels — twice the points, for Retina.
pub const SIZE_PX: usize = 36;
/// The red of the dot, straight (non-premultiplied) RGBA.
const ROT: [u8; 4] = [232, 43, 43, 255];

/// The red dot as a PNG: `SIZE_PX` square, RGBA, transparent outside the
/// circle, antialiased edge. Rebuilt on every call; the caller caches the
/// resulting image, so the cost is paid once per process.
pub fn rot_punkt_png() -> Vec<u8> {
    encode_png(SIZE_PX, SIZE_PX, &render(SIZE_PX))
}

/// The circle as straight RGBA, row-major, top-down.
///
/// Coverage against the pixel centre gives the antialiased edge: a pixel
/// whose centre lies exactly on the radius is half covered. The radius leaves
/// a two-pixel margin so the dot never touches the image edge.
fn render(pixels: usize) -> Vec<u8> {
    let mitte = (pixels as f64 - 1.0) / 2.0;
    let radius = pixels as f64 / 2.0 - 2.0;
    let mut out = vec![0u8; pixels * pixels * 4];
    for y in 0..pixels {
        for x in 0..pixels {
            let dx = x as f64 - mitte;
            let dy = y as f64 - mitte;
            let distanz = (dx * dx + dy * dy).sqrt();
            // 1.0 inside, 0.0 outside, the fraction in between on the edge.
            let deckung = (radius + 0.5 - distanz).clamp(0.0, 1.0);
            if deckung <= 0.0 {
                continue;
            }
            let i = (y * pixels + x) * 4;
            out[i] = ROT[0];
            out[i + 1] = ROT[1];
            out[i + 2] = ROT[2];
            out[i + 3] = (ROT[3] as f64 * deckung).round() as u8;
        }
    }
    out
}

/// PNG with one IDAT: 8-bit RGBA (colour type 6), every row filter 0.
///
/// Filter 0 rather than the adaptive choice `rustdive-icon` makes: the dot is
/// a few hundred bytes either way, and one filter keeps the encoder — and the
/// test that reads it back — small.
fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // colour type RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    chunk(&mut out, b"IHDR", &ihdr);

    let mut roh = Vec::with_capacity((width * 4 + 1) * height);
    for row in rgba.chunks(width * 4) {
        roh.push(0); // filter type 0: None
        roh.extend_from_slice(row);
    }
    chunk(&mut out, b"IDAT", &zlib(&roh));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// zlib wrapper around deflate *stored* blocks: no compression, just the
/// framing (header, block headers, adler32). An 18-point dot does not need
/// smaller, and stored blocks are the ones a test can read back by hand.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01]; // CMF/FLG: deflate, no dictionary, fastest
    let mut rest = data;
    loop {
        let n = rest.len().min(65_535);
        let letzte = n == rest.len();
        out.push(if letzte { 1 } else { 0 }); // BFINAL, BTYPE=00
        out.extend_from_slice(&(n as u16).to_le_bytes());
        out.extend_from_slice(&(!(n as u16)).to_le_bytes());
        out.extend_from_slice(&rest[..n]);
        rest = &rest[n..];
        if letzte {
            break;
        }
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the PNG back without any decoder crate: walks the chunks,
    /// inflates the stored blocks by hand and checks the adler32. If the
    /// encoder and this reader drift apart, the dot would not draw — and no
    /// test would say so.
    fn decode(png: &[u8]) -> (usize, usize, Vec<u8>) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
        let mut pos = 8usize;
        let mut width = 0usize;
        let mut height = 0usize;
        let mut idat = Vec::new();
        while pos + 12 <= png.len() {
            let len = u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            let crc_gero = u32::from_be_bytes([
                png[pos + 8 + len],
                png[pos + 9 + len],
                png[pos + 10 + len],
                png[pos + 11 + len],
            ]);
            let mut crc_input = Vec::with_capacity(4 + len);
            crc_input.extend_from_slice(kind);
            crc_input.extend_from_slice(data);
            assert_eq!(crc32(&crc_input), crc_gero, "chunk {:?} crc", kind);
            match kind {
                b"IHDR" => {
                    width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
                    height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    assert_eq!(data[8], 8, "bit depth");
                    assert_eq!(data[9], 6, "colour type RGBA");
                }
                b"IDAT" => idat.extend_from_slice(data),
                b"IEND" => break,
                _ => {}
            }
            pos += 12 + len;
        }
        // Inflate the stored blocks.
        assert_eq!(&idat[..2], &[0x78, 0x01], "zlib header");
        let mut roh = Vec::new();
        let mut p = 2usize;
        loop {
            let header = idat[p];
            p += 1;
            let n = u16::from_le_bytes([idat[p], idat[p + 1]]) as usize;
            let ncfg = u16::from_le_bytes([idat[p + 2], idat[p + 3]]);
            assert_eq!(n as u16, !ncfg, "stored block length check");
            p += 4;
            roh.extend_from_slice(&idat[p..p + n]);
            p += n;
            if header & 1 == 1 {
                break;
            }
        }
        let adler_gero = u32::from_be_bytes([idat[p], idat[p + 1], idat[p + 2], idat[p + 3]]);
        assert_eq!(adler32(&roh), adler_gero, "zlib adler32");
        // Unfilter: every row carries filter 0.
        let stride = width * 4 + 1;
        assert_eq!(roh.len(), stride * height, "raw size");
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in roh.chunks(stride) {
            assert_eq!(row[0], 0, "filter type");
            rgba.extend_from_slice(&row[1..]);
        }
        (width, height, rgba)
    }

    #[test]
    fn the_dot_is_a_readable_png_of_the_right_size() {
        let png = rot_punkt_png();
        let (w, h, rgba) = decode(&png);
        assert_eq!((w, h), (SIZE_PX, SIZE_PX));
        assert_eq!(rgba.len(), SIZE_PX * SIZE_PX * 4);
    }

    #[test]
    fn the_centre_is_red_and_the_corner_is_transparent() {
        let (_, _, rgba) = decode(&rot_punkt_png());
        let px = |x: usize, y: usize| &rgba[(y * SIZE_PX + x) * 4..(y * SIZE_PX + x) * 4 + 4];
        let mitte = SIZE_PX / 2;
        assert_eq!(px(mitte, mitte), &[ROT[0], ROT[1], ROT[2], 255], "centre");
        assert_eq!(px(0, 0)[3], 0, "corner alpha");
        assert_eq!(px(SIZE_PX - 1, SIZE_PX - 1)[3], 0, "far corner alpha");
    }

    #[test]
    fn the_edge_is_antialiased() {
        let (_, _, rgba) = decode(&rot_punkt_png());
        let alpha: Vec<u8> = rgba.chunks(4).map(|px| px[3]).collect();
        assert!(
            alpha.iter().any(|&a| a > 0 && a < 255),
            "no partially covered pixel: the edge would staircase"
        );
        assert!(alpha.iter().any(|&a| a == 255), "no solid pixel");
    }

    #[test]
    fn checksums_match_their_known_vectors() {
        // The standard check values, so a reformulated loop cannot drift.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"123456789"), 0x091E_01DE);
        assert_eq!(adler32(b""), 1);
    }
}
