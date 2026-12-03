//! The pictures of 3D textures: a PNG or JPEG file (told by its first
//! bytes) decoded to RGBA8, rows from the top, as the file has them. PNG
//! through the `png` crate, JPEG through `zune-jpeg` (grey and CMYK
//! pictures turned to RGB by it).

/// Most pixels a picture may have (128 MB as RGBA).
const MAX_PIXELS: usize = 1 << 25;

#[derive(Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// RGBA a pixel, the top row first.
    pub rgba: Vec<u8>,
    /// What the file holds: grey (red, green and blue alike), alpha.
    pub grey: bool,
    pub alpha: bool,
}

pub fn decode(data: &[u8]) -> Result<Picture, String> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else if data.starts_with(&[0xFF, 0xD8]) {
        jpeg(data)
    } else {
        Err("a picture neither PNG nor JPEG".into())
    }
}

fn check(width: usize, height: usize) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("a picture without pixels".into());
    }
    if width.saturating_mul(height) > MAX_PIXELS {
        return Err(format!("a picture of {width} x {height} pixels, more than the limit allows"));
    }
    Ok(())
}

fn png(data: &[u8]) -> Result<Picture, String> {
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(data), png::Limits { bytes: MAX_PIXELS * 4 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| format!("a PNG that cannot be read: {e}"))?;
    let (w, h) = (reader.info().width as usize, reader.info().height as usize);
    check(w, h)?;
    let mut buf = vec![0u8; reader.output_buffer_size().ok_or("a PNG too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("a PNG that cannot be decoded: {e}"))?;
    let (w, h) = (info.width as usize, info.height as usize);
    check(w, h)?;
    let n = w * h;
    let mut rgba = Vec::with_capacity(n * 4);
    let (grey, alpha) = match info.color_type {
        png::ColorType::Rgba => {
            rgba.extend_from_slice(buf.get(..n * 4).ok_or("a PNG shorter than its size")?);
            (false, true)
        }
        png::ColorType::Rgb => {
            for p in buf.get(..n * 3).ok_or("a PNG shorter than its size")?.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
            (false, false)
        }
        png::ColorType::Grayscale => {
            for &g in buf.get(..n).ok_or("a PNG shorter than its size")? {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
            (true, false)
        }
        png::ColorType::GrayscaleAlpha => {
            for p in buf.get(..n * 2).ok_or("a PNG shorter than its size")?.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
            (true, true)
        }
        other => return Err(format!("a PNG of colour type {other:?} after expansion")),
    };
    Ok(Picture { width: w as u32, height: h as u32, rgba, grey, alpha })
}

fn jpeg(data: &[u8]) -> Result<Picture, String> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB).set_max_width(1 << 16).set_max_height(1 << 16);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().map_err(|e| format!("a JPEG that cannot be read: {e:?}"))?;
    let (w, h) = decoder.dimensions().ok_or("a JPEG without a size")?;
    check(w, h)?;
    let grey = decoder.input_colorspace().is_some_and(|c| c == ColorSpace::Luma);
    let rgb = decoder.decode().map_err(|e| format!("a JPEG that cannot be decoded: {e:?}"))?;
    let rgb = rgb.get(..w * h * 3).ok_or("a JPEG shorter than its size")?;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for p in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    Ok(Picture { width: w as u32, height: h as u32, rgba, grey, alpha: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_is_decoded_to_rgba() {
        let mut file = Vec::new();
        {
            let mut e = png::Encoder::new(&mut file, 2, 1);
            e.set_color(png::ColorType::GrayscaleAlpha);
            let mut w = e.write_header().unwrap();
            w.write_image_data(&[10, 20, 30, 40]).unwrap();
        }
        let p = decode(&file).unwrap();
        assert_eq!((p.width, p.height, p.grey, p.alpha), (2, 1, true, true));
        assert_eq!(p.rgba, vec![10, 10, 10, 20, 30, 30, 30, 40]);
        assert!(decode(b"GIF89a").is_err());
    }
}
