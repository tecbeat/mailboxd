use std::collections::BTreeMap;
use std::path::Path;

use crate::checksum;
use crate::error::Result;
use serde::{Deserialize, Serialize};

const META_VERSION: u32 = 2;

// ── Helpers ────────────────────────────────────────────────────────────────

fn write_bin<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let payload =
        bincode::serde::encode_to_vec(value, bincode::config::standard()).map_err(|e| {
            crate::error::Error::CorruptMeta(format!("{}: bincode encode: {}", path.display(), e))
        })?;
    let crc = checksum::crc32(&payload);
    let mut buf = Vec::with_capacity(8 + payload.len());
    buf.extend_from_slice(&crc.to_le_bytes());
    buf.extend_from_slice(&META_VERSION.to_le_bytes());
    buf.extend_from_slice(&payload);

    crate::fs::create_atomic(path, &buf)?;
    Ok(())
}

fn read_bin(path: &Path) -> Result<GlobalMeta> {
    let data = std::fs::read(path)?;
    if data.len() < 8 {
        return Err(crate::error::Error::CorruptMeta(path.display().to_string()));
    }
    let stored_crc = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
    if version != META_VERSION && version != BICHON_META_VERSION_V3 {
        return Err(crate::error::Error::UnsupportedMetaVersion {
            path: path.to_path_buf(),
            version,
        });
    }
    let payload = &data[8..];
    if stored_crc != checksum::crc32(payload) {
        return Err(crate::error::Error::CorruptMeta(path.display().to_string()));
    }
    if version == BICHON_META_VERSION_V3 {
        return decode_bin::<BichonGlobalMetaV3>(payload, path).map(GlobalMeta::from);
    }
    decode_bin(payload, path)
}

fn decode_bin<T: for<'de> Deserialize<'de>>(payload: &[u8], path: &Path) -> Result<T> {
    bincode::serde::decode_from_slice(payload, bincode::config::standard())
        .map(|(v, _)| v)
        .map_err(|e| {
            crate::error::Error::CorruptMeta(format!("{}: bincode decode: {}", path.display(), e))
        })
}

// ── Bichon >= 2.1 metadata (v3) ────────────────────────────────────────────

/// Bichon 2.1 added a per-segment SHA-256 for its S3 backup. The hash is
/// dropped on load and the store is written back as v2, which Bichon still
/// reads and backfills.
const BICHON_META_VERSION_V3: u32 = 3;

#[derive(Serialize, Deserialize)]
struct BichonGlobalMetaV3 {
    version: u32,
    active_segment_id: u32,
    segments: BTreeMap<u32, BichonSegmentStatsV3>,
}

#[derive(Serialize, Deserialize)]
struct BichonSegmentStatsV3 {
    segment_id: u32,
    total_bytes: u64,
    deleted_bytes: u64,
    deleted_ratio: f64,
    sealed: bool,
    indexed_up_to_offset: u64,
    bucket_compacted: u64,
    sha256: Option<[u8; 32]>,
}

impl From<BichonGlobalMetaV3> for GlobalMeta {
    fn from(v3: BichonGlobalMetaV3) -> Self {
        let segments = v3
            .segments
            .into_iter()
            .map(|(id, s)| {
                (
                    id,
                    SegmentStats {
                        segment_id: s.segment_id,
                        total_bytes: s.total_bytes,
                        deleted_bytes: s.deleted_bytes,
                        deleted_ratio: s.deleted_ratio,
                        sealed: s.sealed,
                        indexed_up_to_offset: s.indexed_up_to_offset,
                        bucket_compacted: s.bucket_compacted,
                    },
                )
            })
            .collect();
        Self {
            version: META_VERSION,
            active_segment_id: v3.active_segment_id,
            segments,
        }
    }
}

// ── SegmentStats ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentStats {
    pub segment_id: u32,
    pub total_bytes: u64,
    pub deleted_bytes: u64,
    pub deleted_ratio: f64,
    pub sealed: bool,
    /// Byte offset up to which entries have been indexed in bucket files.
    pub indexed_up_to_offset: u64,
    /// Number of compacted (sorted, deduped) records in each bucket file for this segment.
    /// Used by BucketStore on recovery to know where the clean portion ends.
    pub bucket_compacted: u64,
}

impl SegmentStats {
    pub fn new(segment_id: u32) -> Self {
        Self {
            segment_id,
            total_bytes: 0,
            deleted_bytes: 0,
            deleted_ratio: 0.0,
            sealed: false,
            indexed_up_to_offset: 0,
            bucket_compacted: 0,
        }
    }

    pub fn recompute_ratio(&mut self) {
        if self.total_bytes > 0 {
            self.deleted_ratio = self.deleted_bytes as f64 / self.total_bytes as f64;
        } else {
            self.deleted_ratio = 0.0;
        }
    }
}

// ── GlobalMeta ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalMeta {
    pub version: u32,
    pub active_segment_id: u32,
    pub segments: BTreeMap<u32, SegmentStats>,
}

impl GlobalMeta {
    pub fn new() -> Self {
        Self {
            version: META_VERSION,
            active_segment_id: 1,
            segments: BTreeMap::new(),
        }
    }

    pub fn load(store_root: &Path) -> Result<Self> {
        let bin_path = store_root.join("meta.bin");
        if bin_path.exists() {
            return read_bin(&bin_path);
        }
        Ok(Self::new())
    }

    pub fn save(&self, store_root: &Path) -> Result<()> {
        let path = store_root.join("meta.bin");
        write_bin(&path, self)
    }
}

impl Default for GlobalMeta {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_global_meta_roundtrip() {
        let dir = TempDir::new().unwrap();
        let mut meta = GlobalMeta::new();
        meta.segments.insert(
            1,
            SegmentStats {
                segment_id: 1,
                total_bytes: 1000,
                deleted_bytes: 300,
                deleted_ratio: 0.3,
                sealed: false,
                indexed_up_to_offset: 500,
                bucket_compacted: 0,
            },
        );
        meta.save(dir.path()).unwrap();

        let loaded = GlobalMeta::load(dir.path()).unwrap();
        assert_eq!(loaded.active_segment_id, 1);
        assert_eq!(loaded.segments[&1].total_bytes, 1000);
        assert_eq!(loaded.segments[&1].indexed_up_to_offset, 500);
    }

    #[test]
    fn test_global_meta_default_when_missing() {
        let dir = TempDir::new().unwrap();
        let meta = GlobalMeta::load(dir.path()).unwrap();
        assert_eq!(meta.active_segment_id, 1);
        assert!(meta.segments.is_empty());
    }

    #[test]
    fn test_corrupt_bin_detected() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("meta.bin"), vec![0xFFu8; 100]).unwrap();
        let result = GlobalMeta::load(dir.path());
        assert!(result.is_err());
    }

    fn write_bichon_v3(store_root: &Path, meta: &BichonGlobalMetaV3) {
        let payload = bincode::serde::encode_to_vec(meta, bincode::config::standard()).unwrap();
        let mut buf = Vec::new();
        buf.extend_from_slice(&checksum::crc32(&payload).to_le_bytes());
        buf.extend_from_slice(&BICHON_META_VERSION_V3.to_le_bytes());
        buf.extend_from_slice(&payload);
        std::fs::write(store_root.join("meta.bin"), buf).unwrap();
    }

    fn bichon_v3_fixture() -> BichonGlobalMetaV3 {
        let mut segments = BTreeMap::new();
        segments.insert(
            1,
            BichonSegmentStatsV3 {
                segment_id: 1,
                total_bytes: 4096,
                deleted_bytes: 1024,
                deleted_ratio: 0.25,
                sealed: true,
                indexed_up_to_offset: 4096,
                bucket_compacted: 7,
                sha256: Some([0xAB; 32]),
            },
        );
        segments.insert(
            2,
            BichonSegmentStatsV3 {
                segment_id: 2,
                total_bytes: 512,
                deleted_bytes: 0,
                deleted_ratio: 0.0,
                sealed: false,
                indexed_up_to_offset: 256,
                bucket_compacted: 0,
                sha256: None,
            },
        );
        BichonGlobalMetaV3 {
            version: BICHON_META_VERSION_V3,
            active_segment_id: 2,
            segments,
        }
    }

    #[test]
    fn test_loads_bichon_v3_meta() {
        let dir = TempDir::new().unwrap();
        write_bichon_v3(dir.path(), &bichon_v3_fixture());

        let loaded = GlobalMeta::load(dir.path()).unwrap();
        assert_eq!(loaded.version, META_VERSION);
        assert_eq!(loaded.active_segment_id, 2);
        assert_eq!(loaded.segments.len(), 2);
        let sealed = &loaded.segments[&1];
        assert_eq!(sealed.total_bytes, 4096);
        assert_eq!(sealed.deleted_bytes, 1024);
        assert!(sealed.sealed);
        assert_eq!(sealed.indexed_up_to_offset, 4096);
        assert_eq!(sealed.bucket_compacted, 7);
        assert_eq!(loaded.segments[&2].indexed_up_to_offset, 256);
    }

    #[test]
    fn test_bichon_v3_meta_is_saved_as_v2() {
        let dir = TempDir::new().unwrap();
        write_bichon_v3(dir.path(), &bichon_v3_fixture());

        GlobalMeta::load(dir.path())
            .unwrap()
            .save(dir.path())
            .unwrap();

        let data = std::fs::read(dir.path().join("meta.bin")).unwrap();
        assert_eq!(
            u32::from_le_bytes(data[4..8].try_into().unwrap()),
            META_VERSION
        );
        assert_eq!(GlobalMeta::load(dir.path()).unwrap().segments.len(), 2);
    }

    #[test]
    fn test_corrupt_bichon_v3_meta_detected() {
        let dir = TempDir::new().unwrap();
        write_bichon_v3(dir.path(), &bichon_v3_fixture());
        let path = dir.path().join("meta.bin");
        let mut data = std::fs::read(&path).unwrap();
        let last = data.len() - 1;
        data[last] ^= 0xFF;
        std::fs::write(&path, data).unwrap();

        assert!(matches!(
            GlobalMeta::load(dir.path()),
            Err(crate::error::Error::CorruptMeta(_))
        ));
    }

    #[test]
    fn test_unknown_meta_version_rejected() {
        let dir = TempDir::new().unwrap();
        let mut buf = Vec::new();
        buf.extend_from_slice(&checksum::crc32(&[]).to_le_bytes());
        buf.extend_from_slice(&99u32.to_le_bytes());
        std::fs::write(dir.path().join("meta.bin"), buf).unwrap();

        assert!(matches!(
            GlobalMeta::load(dir.path()),
            Err(crate::error::Error::UnsupportedMetaVersion { version: 99, .. })
        ));
    }

    #[test]
    fn test_segment_stats_recompute() {
        let mut s = SegmentStats::new(1);
        s.total_bytes = 1000;
        s.deleted_bytes = 250;
        s.recompute_ratio();
        assert!((s.deleted_ratio - 0.25).abs() < 0.001);
    }
}
