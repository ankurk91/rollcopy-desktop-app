//! The reader against real `Photos.sqlite` layouts, one fixture per iOS
//! version (`tests/fixtures/photos-ios*.sql`: Apple's CREATE TABLE
//! statements only, no data). Rows here are made up. When a new iOS ships,
//! add its layout to `LAYOUTS`; if it renamed something, the first test
//! names it (PLAN §11, risk 3).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rollcopy_library::photos_db::read_library;
use rusqlite::Connection;

const LAYOUTS: &[(&str, &str)] = &[("iOS 27.3", include_str!("fixtures/photos-ios27.sql"))];

/// A few made-up items filling every field the reader looks at.
const ROWS: &str = "
    INSERT INTO ZASSET (Z_PK, ZDIRECTORY, ZFILENAME, ZKIND, ZKINDSUBTYPE, ZDATECREATED,
        ZWIDTH, ZHEIGHT, ZDURATION, ZFAVORITE, ZHIDDEN, ZTRASHEDSTATE, ZLATITUDE, ZLONGITUDE,
        ZADJUSTMENTTIMESTAMP, ZUUID) VALUES
        (1, 'DCIM/100APPLE', 'IMG_0001.HEIC', 0, 2, 700000000.0, 4032, 3024, 0, 1, 0, 0,
            10.0, 20.0, 700000100.0, 'UUID-1'),
        (2, 'DCIM/100APPLE', 'IMG_0002.MOV', 1, 0, 700000200.0, 1920, 1080, 12.5, 0, 1, 0,
            -180, -180, NULL, 'UUID-2');
    INSERT INTO ZADDITIONALASSETATTRIBUTES (Z_PK, ZASSET, ZTIMEZONEOFFSET, ZORIGINALFILESIZE,
        ZIMPORTEDBYDISPLAYNAME) VALUES
        (11, 1, 3600, 2000000, 'Camera'),
        (12, 2, 0, 30000000, 'Camera');
    INSERT INTO ZEXTENDEDATTRIBUTES (Z_PK, ZASSET, ZCAMERAMAKE, ZCAMERAMODEL, ZLENSMODEL, ZISO,
        ZAPERTURE, ZSHUTTERSPEED, ZFOCALLENGTH) VALUES
        (21, 1, 'Apple', 'iPhone 15', 'Main camera', 100, 1.6, 0.01, 6.0);
    INSERT INTO ZASSETDESCRIPTION (Z_PK, ZASSETATTRIBUTES, ZLONGDESCRIPTION) VALUES
        (31, 11, 'A caption');
    INSERT INTO ZGENERICALBUM (Z_PK, ZKIND, ZTITLE, ZTRASHEDSTATE) VALUES (41, 2, 'My Album', 0);
    INSERT INTO Z_35ASSETS (Z_35ALBUMS, Z_3ASSETS) VALUES (41, 1);
    INSERT INTO ZKEYWORD (Z_PK, ZTITLE) VALUES (51, 'example');
    INSERT INTO Z_1KEYWORDS (Z_1ASSETATTRIBUTES, Z_54KEYWORDS) VALUES (11, 51);";

fn build(schema: &str, rows: &str, change: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(dir.path().join("Photos.sqlite")).unwrap();
    conn.execute_batch(schema).unwrap();
    conn.execute_batch(rows).unwrap();
    conn.execute_batch(change).unwrap();
    dir
}

#[test]
fn every_known_layout_is_read_in_full() {
    for (name, schema) in LAYOUTS {
        let d = build(schema, ROWS, "");
        let (assets, missing) = read_library(&d.path().join("Photos.sqlite")).unwrap();
        assert!(missing.is_empty(), "{name}: not found: {missing:?}");
        assert_eq!(assets.len(), 2, "{name}");
        let a = assets
            .iter()
            .find(|a| a.filename == "IMG_0001.HEIC")
            .unwrap();
        assert!(a.captured.is_some() && a.live_photo && a.favorite, "{name}");
        assert_eq!(a.tz_offset_secs, Some(3600), "{name}");
        assert_eq!((a.width, a.height), (Some(4032), Some(3024)), "{name}");
        assert_eq!(a.location, Some((10.0, 20.0)), "{name}");
        assert_eq!(a.original_size, Some(2_000_000), "{name}");
        assert!(a.edited_at.is_some(), "{name}");
        assert_eq!(a.source_app.as_deref(), Some("Camera"), "{name}");
        assert_eq!(a.camera.as_deref(), Some("Apple iPhone 15"), "{name}");
        assert_eq!(a.lens.as_deref(), Some("Main camera"), "{name}");
        assert!(a.exposure.is_some(), "{name}");
        assert_eq!(a.caption.as_deref(), Some("A caption"), "{name}");
        assert_eq!(a.albums, vec!["My Album".to_owned()], "{name}");
        assert_eq!(a.keywords, vec!["example".to_owned()], "{name}");
        assert_eq!(a.uuid.as_deref(), Some("UUID-1"), "{name}");
        let v = assets
            .iter()
            .find(|a| a.filename == "IMG_0002.MOV")
            .unwrap();
        assert!(v.hidden && v.location.is_none(), "{name}");
        assert_eq!(v.duration_secs, Some(12.5), "{name}");
    }
}

/// What a future iOS could do: rename a column, drop a table, renumber a
/// join table. The items still load, and the report names each part.
#[test]
fn renamed_or_removed_parts_are_named() {
    let (_, schema) = LAYOUTS[LAYOUTS.len() - 1];
    let d = build(
        schema,
        ROWS,
        "ALTER TABLE ZASSET RENAME COLUMN ZHIDDEN TO ZISHIDDEN;
         ALTER TABLE ZEXTENDEDATTRIBUTES RENAME COLUMN ZLENSMODEL TO ZLENS;
         DROP TABLE ZASSETDESCRIPTION;
         ALTER TABLE Z_35ASSETS RENAME COLUMN Z_35ALBUMS TO ALBUMS;",
    );
    let (assets, missing) = read_library(&d.path().join("Photos.sqlite")).unwrap();
    assert_eq!(assets.len(), 2);
    assert_eq!(
        missing,
        vec![
            "ZASSETDESCRIPTION (captions)".to_owned(),
            "ZASSET.ZHIDDEN".to_owned(),
            "ZEXTENDEDATTRIBUTES.ZLENSMODEL".to_owned(),
            "album tables (ZGENERICALBUM, Z_<n>ASSETS)".to_owned(),
        ]
    );
    // What's still there is still read.
    let a = assets
        .iter()
        .find(|a| a.filename == "IMG_0001.HEIC")
        .unwrap();
    assert_eq!(a.camera.as_deref(), Some("Apple iPhone 15"));
    assert_eq!(a.keywords, vec!["example".to_owned()]);
}
