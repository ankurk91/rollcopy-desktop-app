//! HEIC → JPG on every platform, with each platform's decoder (libheif on
//! Linux, heifer on Windows), from a tiny synthetic image in the repo.

use std::path::Path;

use rollcopy_convert::{DEFAULT_JPEG_QUALITY, heic_to_jpeg};

#[test]
fn fixture_converts_to_jpeg_with_its_colours() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/red-blue.heic");
    let dir = tempfile::tempdir().unwrap();
    let dst = dir.path().join("red-blue.jpg");
    let info = heic_to_jpeg(&src, &dst, DEFAULT_JPEG_QUALITY).unwrap();
    assert_eq!((info.width, info.height), (64, 48));
    let out = image::open(&dst).unwrap().to_rgb8();
    assert_eq!(out.dimensions(), (64, 48));
    let (left, right) = (out.get_pixel(2, 24), out.get_pixel(61, 24));
    assert!(left[0] > 150 && left[2] < 100, "left {left:?}");
    assert!(right[2] > 150 && right[0] < 100, "right {right:?}");
}
