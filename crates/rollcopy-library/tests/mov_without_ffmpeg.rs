//! Without ffmpeg (any platform), videos keep their `.MOV`. Its own test binary:
//! the switch is process-wide.

use rollcopy_library::{Asset, MediaKind, set_mov_to_mp4};

#[test]
fn mov_is_kept_when_conversion_is_off() {
    let a = Asset::new("DCIM/100APPLE", "IMG_0001.MOV", MediaKind::Video);
    assert_eq!(a.save_plan().to_ext, "MP4");
    set_mov_to_mp4(false);
    let plan = a.save_plan();
    assert_eq!(
        (plan.from_ext.as_str(), plan.to_ext.as_str()),
        ("MOV", "MOV")
    );
    assert!(!plan.converts());
    // Photos still convert.
    let p = Asset::new("DCIM/100APPLE", "IMG_0002.HEIC", MediaKind::Photo);
    assert_eq!(p.save_plan().to_ext, "JPG");
    set_mov_to_mp4(true);
    assert_eq!(a.save_plan().to_ext, "MP4");
}
