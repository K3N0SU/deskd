
#[derive(Debug, Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        assert_eq!(rgba.len(), width as usize * height as usize * 4, "buffer size mismatch");
        Self { width, height, rgba }
    }
}

pub fn fit_size(w: u32, h: u32, max_w: Option<u32>, max_h: Option<u32>) -> (u32, u32, f64) {
    let mut scale: f64 = 1.0;
    if let Some(mw) = max_w.filter(|&m| m > 0 && m < w) {
        scale = scale.min(mw as f64 / w as f64);
    }
    if let Some(mh) = max_h.filter(|&m| m > 0 && m < h) {
        scale = scale.min(mh as f64 / h as f64);
    }
    if scale >= 1.0 {
        return (w, h, 1.0);
    }
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    (nw, nh, nw as f64 / w as f64)
}

pub fn downscale(img: &Image, nw: u32, nh: u32) -> Image {
    if nw == img.width && nh == img.height {
        return img.clone();
    }
    let (sw, sh) = (img.width as usize, img.height as usize);
    let (dw, dh) = (nw as usize, nh as usize);
    let mut out = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let y0 = dy * sh / dh;
        let y1 = ((dy + 1) * sh / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = dx * sw / dw;
            let x1 = ((dx + 1) * sw / dw).max(x0 + 1).min(sw);
            let mut acc = [0u64; 4];
            for y in y0..y1 {
                let row = &img.rgba[(y * sw + x0) * 4..(y * sw + x1) * 4];
                for px in row.chunks_exact(4) {
                    for c in 0..4 {
                        acc[c] += px[c] as u64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (dy * dw + dx) * 4;
            for c in 0..4 {
                out[o + c] = ((acc[c] + n / 2) / n) as u8;
            }
        }
    }
    Image::new(nw, nh, out)
}

pub fn encode_png(img: &Image) -> Result<Vec<u8>, String> {
    let mut rgb = Vec::with_capacity(img.width as usize * img.height as usize * 3);
    for px in img.rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, img.width, img.height);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| format!("png header: {e}"))?;
        w.write_image_data(&rgb).map_err(|e| format!("png data: {e}"))?;
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_and_never_upscales() {
        assert_eq!(fit_size(1920, 1080, Some(960), None), (960, 540, 0.5));
        assert_eq!(fit_size(1920, 1080, None, Some(270)).0, 480);
        assert_eq!(fit_size(800, 600, Some(1600), Some(1200)), (800, 600, 1.0));
        let (w, h, _) = fit_size(1000, 1000, Some(500), Some(100));
        assert_eq!((w, h), (100, 100));
    }

    #[test]
    fn downscale_averages_blocks() {
        let px = [0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255];
        let img = Image::new(2, 2, px.to_vec());
        let d = downscale(&img, 1, 1);
        assert_eq!(&d.rgba, &[128, 128, 128, 255]);
    }

    #[test]
    fn png_has_signature_and_dimensions() {
        let img = Image::new(3, 2, vec![10; 24]);
        let png = encode_png(&img).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 3);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 2);
    }
}
