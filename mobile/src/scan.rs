//! Reading the pairing QR code from camera frames. Frames are greyscale: one byte per pixel,
//! `w` wide and `h` high.

/// The text of the first QR code in the frame.
pub fn decode(luma: &[u8], w: usize, h: usize) -> Option<String> {
    if w == 0 || luma.len() < w * h {
        return None;
    }
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * w + x]);
    img.detect_grids()
        .into_iter()
        .find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

/// A small picture of the frame to aim with: BGRA pixels, width, height. Turned a quarter
/// clockwise, because a phone's back camera is mounted sideways.
pub fn preview(luma: &[u8], w: usize, h: usize) -> (Vec<u32>, usize, usize) {
    if w == 0 || luma.len() < w * h {
        return (Vec::new(), 0, 0);
    }
    let step = (w / 320).max(1);
    let (pw, ph) = (h / step, w / step);
    let mut out = Vec::with_capacity(pw * ph);
    for py in 0..ph {
        for px in 0..pw {
            let g = u32::from(luma[(pw - 1 - px) * step * w + py * step]);
            out.push(0xff00_0000 | g << 16 | g << 8 | g);
        }
    }
    (out, pw, ph)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QR code as a camera would see it: 6 pixels a module, with a white border.
    fn frame(text: &str) -> (Vec<u8>, usize) {
        let code = qrcode::QrCode::new(text).unwrap();
        let (n, scale, border) = (code.width(), 6, 4);
        let side = (n + 2 * border) * scale;
        let mut luma = vec![255u8; side * side];
        for (i, c) in code.to_colors().into_iter().enumerate() {
            if c == qrcode::Color::Dark {
                let (x, y) = ((i % n + border) * scale, (i / n + border) * scale);
                for row in y..y + scale {
                    luma[row * side + x..row * side + x + scale].fill(0);
                }
            }
        }
        (luma, side)
    }

    #[test]
    fn a_pair_link_survives_the_camera() {
        let link = "bunshn://pair?addr=192.168.1.20:7878&fp=6c50416e082b35931d87150d3eb95afdf640b0f69471f6c17cdc13c3498095ba&token=0123456789abcdef0123456789abcdef";
        let (luma, side) = frame(link);
        assert_eq!(decode(&luma, side, side).as_deref(), Some(link));
        assert!(bunshn_client::parse_pair_link(link).is_some());
        assert_eq!(decode(&vec![255; side * side], side, side), None);
        assert_eq!(decode(&luma, side, side + 1), None); // a short buffer is refused
    }

    #[test]
    fn the_preview_is_turned_a_quarter_clockwise() {
        // 640 x 2: the top-left pixel is bright, so it lands top-right.
        let mut luma = vec![0u8; 640 * 2];
        luma[0] = 255;
        let (px, w, h) = preview(&luma, 640, 2);
        assert_eq!((w, h), (1, 320));
        assert_eq!(px[0], 0xffff_ffff);
        let (px, w, h) = preview(&[0, 255, 0, 0], 2, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(px, [0xff00_0000, 0xff00_0000, 0xff00_0000, 0xffff_ffff]);
    }
}
