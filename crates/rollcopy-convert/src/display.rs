//! Screen-sized copies of photos for the full-window viewer.
//!
//! gpui draws image pixels as stored and ignores the EXIF orientation, so an
//! iPhone JPG shot in portrait would show sideways. The copy made here has
//! the rotation applied, is scaled to fit `max_side`, and keeps the colour
//! profile. These copies are only for viewing; copies saved to the
//! destination are made in `heic.rs` / byte for byte.

use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageReader, imageops::FilterType};

use crate::ConvertError;
use crate::heic::{decode_heic, write_jpeg};

const QUALITY: u8 = 88;

/// Writes a heavily blurred, tiny copy of an image (a thumbnail) to `dst`,
/// for Hidden-album items shown before the user chooses to see them. Only
/// colours survive: at 48 px wide and blurred, nothing is recognisable.
pub fn veil_jpeg(src: &Path, dst: &Path) -> Result<(), ConvertError> {
    let img = image::open(src).map_err(|e| ConvertError::Decode(e.to_string()))?;
    let small = img.resize(48, 48, FilterType::Triangle).blur(4.0).to_rgb8();
    let size = small.dimensions();
    write_jpeg(dst, small.as_raw(), size, 70, None, None)
}

/// Pixel size of an image file, read from its header only.
pub fn image_size(path: &Path) -> Option<(u32, u32)> {
    image::image_dimensions(path).ok()
}

/// Writes a viewer JPEG of the photo at `src` to `dst`. HEIC/HEIF, JPEG and
/// PNG are read; other formats return `Decode`, and the caller can show the
/// file as it is.
pub fn display_jpeg(src: &Path, dst: &Path, max_side: u32) -> Result<(u32, u32), ConvertError> {
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let (img, icc) = if matches!(ext.as_str(), "heic" | "heif") {
        let d = decode_heic(src)?;
        let pixels = d.rgb()?;
        let view =
            image::ImageBuffer::<image::Rgb<u8>, &[u8]>::from_raw(d.width, d.height, &pixels)
                .ok_or_else(|| ConvertError::Decode("bad pixel buffer".into()))?;
        // Shrink straight from the decoder's pixels; a full-size copy of a
        // 48 MP photo is ~146 MB (review P3). Area averaging: as good as a
        // filter for shrinking, and ~6× faster than Triangle (1.4 s → 0.24 s
        // for 24 MP), which kept the viewer waiting.
        let img = if d.width.max(d.height) > max_side {
            let (w, h) = fit(d.width, d.height, max_side);
            image::imageops::thumbnail(&view, w, h)
        } else {
            image::RgbImage::from_raw(d.width, d.height, pixels.to_vec())
                .ok_or_else(|| ConvertError::Decode("bad pixel buffer".into()))?
        };
        (DynamicImage::ImageRgb8(img), d.icc.clone())
    } else {
        let mut decoder = ImageReader::open(src)?
            .with_guessed_format()?
            .into_decoder()
            .map_err(|e| ConvertError::Decode(e.to_string()))?;
        // A bad orientation value already reads as "none"; an unreadable
        // EXIF block shouldn't stop the photo from showing either.
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let icc = decoder.icc_profile().ok().flatten();
        let mut img =
            DynamicImage::from_decoder(decoder).map_err(|e| ConvertError::Decode(e.to_string()))?;
        img.apply_orientation(orientation);
        (img, icc)
    };
    let img = if img.width().max(img.height()) > max_side {
        img.thumbnail(max_side, max_side)
    } else {
        img
    };
    let rgb = img.to_rgb8();
    let size = rgb.dimensions();
    write_jpeg(dst, rgb.as_raw(), size, QUALITY, icc, None)?;
    Ok(size)
}

/// A photo scaled to the exact pixel size it's drawn at, in the BGRA byte
/// order gpui draws.
pub struct ScreenImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Scales the image at `src` (a viewer copy from [`display_jpeg`]) to fit
/// `max_w` × `max_h` screen pixels with a Lanczos filter.
///
/// gpui shrinks images on the GPU with plain bilinear sampling and no
/// mipmaps, which drops most of the detail of a 3000 px photo shown at
/// 1000 px and makes it look soft and grainy. Drawn at the size made here,
/// one image pixel lands on one screen pixel. `None` when the image already
/// fits: it's drawn as it is.
pub fn screen_image(
    src: &Path,
    max_w: u32,
    max_h: u32,
) -> Result<Option<ScreenImage>, ConvertError> {
    let mut decoder = ImageReader::open(src)?
        .with_guessed_format()?
        .into_decoder()
        .map_err(|e| ConvertError::Decode(e.to_string()))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img =
        DynamicImage::from_decoder(decoder).map_err(|e| ConvertError::Decode(e.to_string()))?;
    img.apply_orientation(orientation);
    let (iw, ih) = (img.width().max(1), img.height().max(1));
    let scale =
        (f64::from(max_w.max(1)) / f64::from(iw)).min(f64::from(max_h.max(1)) / f64::from(ih));
    if scale >= 1. {
        return Ok(None);
    }
    let size = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    let (w, h) = (size(iw), size(ih));
    let mut out = image::imageops::resize(&img.into_rgba8(), w, h, FilterType::Lanczos3);
    for px in out.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(Some(ScreenImage {
        width: w,
        height: h,
        bgra: out.into_raw(),
    }))
}

/// `(w, h)` scaled to fit in a `max_side` square, keeping the shape.
fn fit(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let scale = f64::from(max_side) / f64::from(w.max(h));
    let size = |v: u32| ((f64::from(v) * scale).round() as u32).clamp(1, max_side);
    (size(w), size(h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder as _;
    use image::codecs::jpeg::JpegEncoder;

    /// Big-endian EXIF (TIFF) with Orientation = 6 ("rotate 90° clockwise").
    fn exif_rotate_90() -> Vec<u8> {
        let mut t = b"MM\0\x2a\0\0\0\x08".to_vec();
        t.extend_from_slice(&[0, 1]); // one entry
        t.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
        t.extend_from_slice(&[0, 0, 0, 0]);
        t
    }

    #[test]
    fn applies_orientation_and_fits_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("IMG_0001.JPG");
        // Stored 400×200 (landscape) with "rotate 90° clockwise".
        let mut f = std::fs::File::create(&src).unwrap();
        let mut enc = JpegEncoder::new_with_quality(&mut f, 90);
        enc.set_exif_metadata(exif_rotate_90()).unwrap();
        let px = vec![128u8; 400 * 200 * 3];
        image::ImageEncoder::write_image(enc, &px, 400, 200, image::ExtendedColorType::Rgb8)
            .unwrap();
        drop(f);

        let dst = dir.path().join("view.jpg");
        // Shown upright (portrait), scaled to fit 100 px.
        assert_eq!(display_jpeg(&src, &dst, 100).unwrap(), (50, 100));
        let back = image::open(&dst).unwrap();
        assert_eq!((back.width(), back.height()), (50, 100));
        // Small photos aren't enlarged.
        assert_eq!(display_jpeg(&src, &dst, 4000).unwrap(), (200, 400));
    }

    #[test]
    fn screen_image_fits_the_box_in_bgra() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("view.png");
        image::RgbImage::from_pixel(400, 200, image::Rgb([255, 0, 0]))
            .save(&src)
            .unwrap();
        let s = screen_image(&src, 100, 100).unwrap().unwrap();
        assert_eq!((s.width, s.height), (100, 50));
        assert_eq!(s.bgra.len(), 100 * 50 * 4);
        // Red comes out as B, G, R, A.
        assert_eq!(&s.bgra[..4], &[0, 0, 255, 255]);
        // Limited by height in a wide box.
        let s = screen_image(&src, 1000, 20).unwrap().unwrap();
        assert_eq!((s.width, s.height), (40, 20));
        // Already fits: drawn as it is.
        assert!(screen_image(&src, 400, 200).unwrap().is_none());
        assert!(screen_image(&dir.path().join("missing.jpg"), 10, 10).is_err());
    }

    #[test]
    fn veil_is_tiny() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("5005.JPG");
        image::RgbImage::from_fn(480, 360, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 0])
        })
        .save(&src)
        .unwrap();
        let dst = dir.path().join("veil.jpg");
        veil_jpeg(&src, &dst).unwrap();
        let back = image::open(&dst).unwrap();
        assert_eq!((back.width(), back.height()), (48, 36));
    }

    #[test]
    fn unknown_formats_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("x.gif");
        std::fs::write(&src, b"GIF89a....").unwrap();
        assert!(display_jpeg(&src, &dir.path().join("o.jpg"), 100).is_err());
    }
}
