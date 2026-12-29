//! HEIC decoding with libheif (Linux): applies the stored rotation and
//! mirroring, and keeps the colour profile and EXIF.

use std::path::Path;

use libheif_rs::{ColorSpace, HeifContext, ItemId, LibHeif, RgbChroma};

use crate::ConvertError;
use crate::exif;

fn heif_err(e: libheif_rs::HeifError) -> ConvertError {
    ConvertError::Decode(e.to_string())
}

/// A decoded HEIC: rotated RGB pixels plus the metadata worth keeping.
pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    /// libheif's decoded image; [`Decoded::rgb`] lends its pixels.
    image: libheif_rs::Image,
    pub icc: Option<Vec<u8>>,
    /// EXIF as raw TIFF, orientation reset to 1.
    pub exif: Option<Vec<u8>>,
}

impl Decoded {
    /// The pixels as packed RGB rows. Borrowed from libheif when its rows
    /// are already packed (the usual case), so a 48 MP photo isn't copied
    /// (~146 MB) just to be encoded (review P3; audit PERF-06).
    pub(crate) fn rgb(&self) -> Result<std::borrow::Cow<'_, [u8]>, ConvertError> {
        let plane = self
            .image
            .planes()
            .interleaved
            .ok_or_else(|| ConvertError::Decode("no interleaved RGB plane".into()))?;
        let row = self.width as usize * 3;
        let h = self.height as usize;
        if plane.stride == row {
            let data = plane
                .data
                .get(..row * h)
                .ok_or_else(|| ConvertError::Decode("short pixel data".into()))?;
            return Ok(std::borrow::Cow::Borrowed(data));
        }
        let mut rgb = Vec::with_capacity(row * h);
        for y in 0..h {
            let start = y * plane.stride;
            rgb.extend_from_slice(
                plane
                    .data
                    .get(start..start + row)
                    .ok_or_else(|| ConvertError::Decode("short pixel row".into()))?,
            );
        }
        Ok(std::borrow::Cow::Owned(rgb))
    }
}

/// Decodes the primary image of a HEIC/HEIF file. libheif applies the
/// stored rotation and mirroring.
pub(crate) fn decode_heic(src: &Path) -> Result<Decoded, ConvertError> {
    let src_str = src
        .to_str()
        .ok_or_else(|| ConvertError::Decode("source path is not UTF-8".into()))?;
    let ctx = HeifContext::read_from_file(src_str).map_err(heif_err)?;
    let handle = ctx.primary_image_handle().map_err(heif_err)?;

    let lib = LibHeif::new();
    let image = lib
        .decode(&handle, ColorSpace::Rgb(RgbChroma::Rgb), None)
        .map_err(heif_err)?;
    let (width, height) = {
        let plane = image
            .planes()
            .interleaved
            .ok_or_else(|| ConvertError::Decode("no interleaved RGB plane".into()))?;
        (plane.width, plane.height)
    };
    Ok(Decoded {
        width,
        height,
        image,
        icc: handle.color_profile_raw().map(|p| p.data),
        exif: read_exif(&handle),
    })
}

/// The image's EXIF as raw TIFF with orientation reset to 1, if any.
fn read_exif(handle: &libheif_rs::ImageHandle) -> Option<Vec<u8>> {
    let mut ids: [ItemId; 4] = [0; 4];
    let n = handle.metadata_block_ids(&mut ids, b"Exif");
    let block = handle.metadata(*ids[..n].first()?).ok()?;
    let mut tiff = exif::tiff_from_heif_exif(&block)?.to_vec();
    exif::reset_orientation(&mut tiff);
    Some(tiff)
}
