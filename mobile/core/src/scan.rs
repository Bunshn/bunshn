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
}
