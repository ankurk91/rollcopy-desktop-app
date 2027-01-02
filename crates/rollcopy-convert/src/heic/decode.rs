//! HEIC decoding with heifer, a pure-Rust decoder. It applies the stored
//! rotation and mirroring; the colour profile and EXIF are kept. A file
//! with colour tags (`nclx`) but no profile is converted to sRGB. On real
//! iPhone photos it matched libheif in size, ICC, EXIF and brightness;
//! colour differs slightly at sharp edges, where each fills in the
//! half-resolution colour planes its own way (docs/NOTES.md).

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
    let meta = heifer::read_metadata(&bytes).map_err(heifer_err)?;
    // With an ICC profile (iPhone photos: Display P3), the pixels stay as
    // coded and the profile goes into the JPG, so wide colours are kept.
    // Without one, the file may name its colours only in `nclx` (Display
    // P3, HDR): those are converted to sRGB, which is how a JPG without a
    // profile is read. What heifer can't convert stays as coded.
    let image = if meta.icc_profile.is_some() {
        heifer::decode_rgba8(&bytes, &heifer::Options::new())
    } else {
        let options = heifer::Options::new().with_fallback_to_coded_color(true);
        heifer::decode_srgb_rgba8(&bytes, &options)
    }
    .map_err(heifer_err)?;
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

    /// A lossless HEIC of one colour, tagged with `nclx` and no ICC profile.
    fn nclx_heic(rgb: [u8; 3], primaries: u16, transfer: u16) -> Vec<u8> {
        let px: Vec<u8> = rgb.repeat(16 * 16);
        let opts = heifer::EncodeOptions::new()
            .with_format(heifer::EncodeFormat::Lossless)
            .with_nclx(primaries, transfer, 0);
        heifer::encode_rgb8(16, 16, &px, &opts).unwrap()
    }

    fn centre(bytes: &[u8]) -> (Vec<u8>, bool) {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("IMG_0001.HEIC");
        std::fs::write(&src, bytes).unwrap();
        let d = decode_heic(&src).unwrap();
        let rgb = d.rgb().unwrap();
        (rgb[(8 * 16 + 8) * 3..][..3].to_vec(), d.icc.is_some())
    }

    /// The sRGB pixel heifer makes of `bytes`.
    fn srgb_centre(bytes: &[u8]) -> Vec<u8> {
        let image = heifer::decode_srgb_rgba8(bytes, &heifer::Options::new()).unwrap();
        image.data[(8 * 16 + 8) * 4..][..3].to_vec()
    }

    /// Colours named only in `nclx` come out as sRGB, not as coded: a JPG
    /// without a profile is read as sRGB (review: up to 60 levels off for
    /// Display P3 here, far more for HDR).
    #[test]
    fn nclx_colours_become_srgb() {
        for (primaries, transfer) in [(12, 13), (9, 16)] {
            let coded = [60, 180, 90];
            let heic = nclx_heic(coded, primaries, transfer);
            let (got, icc) = centre(&heic);
            assert!(!icc);
            assert_ne!(got, coded, "nclx ({primaries}, {transfer}) kept as coded");
            assert_eq!(got, srgb_centre(&heic), "nclx ({primaries}, {transfer})");
        }
    }

    #[test]
    fn srgb_tags_change_nothing() {
        let coded = [200, 100, 50];
        assert_eq!(centre(&nclx_heic(coded, 1, 13)).0, coded);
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
