//! The phone's own Photos search index (`PhotoData/Caches/search/leo.sqlite`,
//! seen on iOS 27): the words the phone's on-device analysis gave each item
//! (scenes and objects it recognised, text in the photo, people and pet
//! names, places, dates, captions). Searching these finds what a search in
//! the Photos app on the phone finds, word for word; the phone's sentence
//! understanding isn't available.
//!
//! Apple doesn't document this file, so everything here is optional: if the
//! file, a table or a column is missing, or a row looks different, the
//! library loads without labels.
//!
//! Layout (verified 2026-12-06): `items(identifier, lexeme_ids, …)`, where
//! `identifier` is `ZASSET.ZUUID` and `lexeme_ids` is a list of
//! little-endian u32 ids; `lexicon(lexeme_id, category, content, …)` holds
//! the words. Hidden and Recently Deleted items aren't in it.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::asset::Asset;
use crate::photos_db::{DbError, columns};

/// Folder of the index on the phone.
pub const INDEX_DIR: &str = "/PhotoData/Caches/search";
/// Files fetched from [`INDEX_DIR`]; like the Photos database, the `-shm`
/// is never copied.
pub const INDEX_FILES: [&str; 2] = ["leo.sqlite", "leo.sqlite-wal"];

/// Reads the index copy: item id (`ZASSET.ZUUID`) → its words, lowercase,
/// each once, joined by single spaces. Rows that don't fit the expected
/// layout are skipped.
pub fn read_labels(db_path: &Path) -> Result<HashMap<String, String>, DbError> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let items = columns(&conn, "items")?;
    let lexicon = columns(&conn, "lexicon")?;
    if !(items.contains("identifier") && items.contains("lexeme_ids"))
        || !(lexicon.contains("lexeme_id") && lexicon.contains("content"))
    {
        return Err(DbError::Schema("search index has an unknown layout".into()));
    }

    let mut words: HashMap<u32, Vec<String>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT lexeme_id, content FROM lexicon
         WHERE lexeme_id IS NOT NULL AND content IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for (id, content) in rows.filter_map(Result::ok) {
        let Ok(id) = u32::try_from(id) else {
            continue;
        };
        let entry = words.entry(id).or_default();
        entry.extend(content.split_whitespace().map(str::to_lowercase));
    }

    let mut out = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT identifier, lexeme_ids FROM items
         WHERE identifier IS NOT NULL AND lexeme_ids IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    for (id, blob) in rows.filter_map(Result::ok) {
        if blob.len() % 4 != 0 {
            continue;
        }
        let mut item: BTreeSet<&str> = BTreeSet::new();
        for chunk in blob.as_chunks::<4>().0 {
            let lexeme = u32::from_le_bytes(*chunk);
            if let Some(w) = words.get(&lexeme) {
                item.extend(w.iter().map(String::as_str));
            }
        }
        if !item.is_empty() {
            out.insert(id, item.into_iter().collect::<Vec<_>>().join(" "));
        }
    }
    Ok(out)
}

/// Gives each asset its words from [`read_labels`], by `ZUUID`. Returns how
/// many assets got some.
pub fn attach_labels(assets: &mut [Asset], labels: &HashMap<String, String>) -> usize {
    let mut n = 0;
    for a in assets {
        if let Some(words) = a.uuid.as_ref().and_then(|u| labels.get(u)) {
            a.phone_labels = words.clone();
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::MediaKind;

    fn ids(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|i| i.to_le_bytes()).collect()
    }

    fn index(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("leo.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE items (pk INTEGER PRIMARY KEY, identifier TEXT UNIQUE, type INTEGER,
                 lexeme_ids BLOB, lexeme_scores BLOB);
             CREATE TABLE lexicon (pk INTEGER PRIMARY KEY, lexeme_id INTEGER, type INTEGER,
                 category INTEGER, content TEXT, identifier TEXT, score REAL);
             INSERT INTO lexicon (lexeme_id, category, content) VALUES
                 (1, 4000, 'Dog'), (1, 4000, 'Animal'), (2, 4000, 'Beach'),
                 (3, 4120, 'OPEN 24 hours'), (4, 1000, ''), (5, 1010, 'December');",
        )
        .unwrap();
        let mut ins = conn
            .prepare("INSERT INTO items (identifier, type, lexeme_ids) VALUES (?1, 1, ?2)")
            .unwrap();
        ins.execute(rusqlite::params!["AAAA-1", ids(&[2, 1, 4, 99])])
            .unwrap();
        ins.execute(rusqlite::params!["AAAA-2", ids(&[3, 5])])
            .unwrap();
        // A blob that isn't a list of u32s is skipped, not fatal.
        ins.execute(rusqlite::params!["AAAA-3", vec![1u8, 2, 3]])
            .unwrap();
        path
    }

    #[test]
    fn reads_words_per_item() {
        let tmp = tempfile::tempdir().unwrap();
        let labels = read_labels(&index(tmp.path())).unwrap();
        assert_eq!(labels["AAAA-1"], "animal beach dog");
        assert_eq!(labels["AAAA-2"], "24 december hours open");
        assert!(!labels.contains_key("AAAA-3"));

        let mut assets = vec![
            Asset::new("DCIM/100APPLE", "IMG_0001.HEIC", MediaKind::Photo),
            Asset::new("DCIM/100APPLE", "IMG_0002.HEIC", MediaKind::Photo),
        ];
        assets[0].uuid = Some("AAAA-1".into());
        assert_eq!(attach_labels(&mut assets, &labels), 1);
        assert_eq!(assets[0].phone_labels, "animal beach dog");
        assert!(assets[1].phone_labels.is_empty());
    }

    #[test]
    fn unknown_layouts_are_errors_not_panics() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("leo.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE items (pk INTEGER PRIMARY KEY, uuid TEXT);")
            .unwrap();
        drop(conn);
        assert!(read_labels(&path).is_err());
        assert!(read_labels(&tmp.path().join("missing.sqlite")).is_err());
        let junk = tmp.path().join("junk.sqlite");
        std::fs::write(&junk, b"not a database").unwrap();
        assert!(read_labels(&junk).is_err());
    }
}
