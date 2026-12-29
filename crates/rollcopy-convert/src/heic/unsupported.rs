//! No HEIC decoder on this platform yet (Windows): HEIC items fail with a
//! clear message instead of the build needing libheif (GitHub issue #2).

use std::borrow::Cow;
use std::path::Path;

use crate::ConvertError;

/// Never made here; the same shape as the libheif one.
#[expect(dead_code, reason = "no HEIC decoder on this platform yet")]
pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    pub icc: Option<Vec<u8>>,
    pub exif: Option<Vec<u8>>,
}

impl Decoded {
    pub(crate) fn rgb(&self) -> Result<Cow<'_, [u8]>, ConvertError> {
        Err(not_available())
    }
}

pub(crate) fn decode_heic(_src: &Path) -> Result<Decoded, ConvertError> {
    Err(not_available())
}

fn not_available() -> ConvertError {
    ConvertError::Decode("HEIC conversion isn't available on Windows yet".into())
}
