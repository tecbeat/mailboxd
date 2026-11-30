use std::path::Path;

use mailboxd_blob::bucket::{IndexRecord, IndexStore};
use tempfile::TempDir;

fn copy_fixture(name: &str) -> TempDir {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .join("index.redb");
    let dir = TempDir::new().unwrap();
    std::fs::copy(src, dir.path().join("index.redb")).unwrap();
    dir
}

#[test]
fn test_opens_index_written_by_redb_4_2() {
    let dir = copy_fixture("redb4_index");
    let store = IndexStore::open(dir.path()).unwrap();

    assert_eq!(
        store.get(&[0x11; 32]).unwrap(),
        Some(IndexRecord::new([0x11; 32], 1, 0, 100, 0))
    );
    assert_eq!(
        store.get(&[0x22; 32]).unwrap(),
        Some(IndexRecord::new([0x22; 32], 2, 4096, 2048, 0))
    );
    assert_eq!(store.get(&[0x33; 32]).unwrap(), None);
    assert_eq!(store.get(&[0x44; 32]).unwrap(), None);
    assert_eq!(store.total_keys().unwrap(), 2);
}

#[test]
fn test_writes_to_index_written_by_redb_4_2() {
    let dir = copy_fixture("redb4_index");
    {
        let store = IndexStore::open(dir.path()).unwrap();
        store
            .insert(&IndexRecord::new([0x44; 32], 4, 8192, 10, 0))
            .unwrap();
        store.delete_batch(&[[0x11; 32]]).unwrap();
    }

    let store = IndexStore::open(dir.path()).unwrap();
    assert_eq!(store.get(&[0x11; 32]).unwrap(), None);
    assert_eq!(
        store.get(&[0x44; 32]).unwrap(),
        Some(IndexRecord::new([0x44; 32], 4, 8192, 10, 0))
    );
    assert_eq!(store.total_keys().unwrap(), 2);
}
