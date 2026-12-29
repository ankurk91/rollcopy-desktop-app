//! HEIC decoding with heifer, a pure-Rust decoder (Windows, where there's no
//! libheif). Like the libheif path it applies the stored rotation and
//! mirroring, and keeps the colour profile and EXIF. On real iPhone photos
//! it matched libheif in size, ICC and EXIF; pixels differ only as much as
//! libheif's own chroma upsampling settings differ from each other
//! (docs/NOTES.md).

use std::borrow::Cow;
use std::path::Path;

use crate::ConvertError;
use crate::exif;

fn heifer_err(e: heifer::Error) -> ConvertError {
    ConvertError::Decode(e.to_string())
}

/// A decoded HEIC: rotated RGB pixels plus the metadata worth keeping.
pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    /// Packed RGB rows.
    rgb: Vec<u8>,
    pub icc: Option<Vec<u8>>,
    /// EXIF as raw TIFF, orientation reset to 1.
    pub exif: Option<Vec<u8>>,
}

impl Decoded {
    /// The pixels as packed RGB rows.
    pub(crate) fn rgb(&self) -> Result<Cow<'_, [u8]>, ConvertError> {
        Ok(Cow::Borrowed(&self.rgb))
    }
}

/// Decodes the primary image of a HEIC/HEIF file, upright.
pub(crate) fn decode_heic(src: &Path) -> Result<Decoded, ConvertError> {
    let bytes = std::fs::read(src)?;
    let image = heifer::decode_rgba8(&bytes, &heifer::Options::new()).map_err(heifer_err)?;
    let meta = heifer::read_metadata(&bytes).map_err(heifer_err)?;
    let rgb = rgba_to_rgb(image.data);
    let exif = meta.exif.map(|mut tiff| {
        exif::reset_orientation(&mut tiff);
        tiff
    });
    Ok(Decoded {
        width: image.width,
        height: image.height,
        rgb,
        icc: meta.icc_profile,
        exif,
    })
}

/// Drops the alpha byte of every pixel, in place: a 48 MP photo isn't
/// copied into a second buffer.
fn rgba_to_rgb(mut px: Vec<u8>) -> Vec<u8> {
    let n = px.len() / 4;
    for i in 0..n {
        px.copy_within(i * 4..i * 4 + 3, i * 3);
    }
    px.truncate(n * 3);
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_is_dropped_in_place() {
        let rgba = vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 0];
        assert_eq!(rgba_to_rgb(rgba), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn decodes_the_fixture_upright_with_its_colours() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/red-blue.heic");
        let d = decode_heic(&src).unwrap();
        assert_eq!((d.width, d.height), (64, 48));
        let rgb = d.rgb().unwrap();
        assert_eq!(rgb.len(), 64 * 48 * 3);
        let px = |x: usize, y: usize| &rgb[(y * 64 + x) * 3..][..3];
        let (left, right) = (px(2, 24), px(61, 24));
        assert!(left[0] > 150 && left[2] < 100, "left {left:?}");
        assert!(right[2] > 150 && right[0] < 100, "right {right:?}");
    }
}
