//! One high-water mark per component, separate from inference and revision state.
use crate::{service::lock, store::atomic};
use anyhow::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

/// Readers see either complete snapshot. Never treat a broken ledger as inactivity.
pub(super) fn read(root: &Path) -> Result<BTreeMap<String, u64>> {
    match fs::read(root.join("usage.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

/// Batch all matches from one request. Repeated or reordered events are idempotent.
pub(super) fn touch(root: &Path, ids: &BTreeSet<String>, at: u64) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let current =
        |seen: &BTreeMap<String, u64>| ids.iter().all(|id| seen.get(id).is_some_and(|&t| t >= at));
    if current(&read(root)?) {
        return Ok(());
    }
    // Always merge with the latest published state after acquiring the writer lock.
    let _writer = lock(&root.join("usage.lock"))?;
    let mut seen = read(root)?;
    if !current(&seen) {
        for id in ids {
            let last = seen.entry(id.clone()).or_default();
            *last = (*last).max(at);
        }
        atomic(&root.join("usage.json"), &serde_json::to_vec(&seen)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::MetadataExt, sync::Barrier, thread};

    #[test]
    fn concurrent_batches_preserve_all_ids_and_maximum_timestamp() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        const WRITERS: usize = 32;
        let barrier = Barrier::new(WRITERS);
        thread::scope(|scope| {
            for i in 0..WRITERS {
                let barrier = &barrier;
                scope.spawn(move || {
                    let ids = BTreeSet::from(["shared".into(), format!("component-{i}")]);
                    barrier.wait();
                    let at = 86_400 + i as u64;
                    touch(root, &ids, at).unwrap();
                    touch(root, &ids, at - 1).unwrap();
                    let snapshot = read(root).unwrap();
                    assert_eq!(snapshot[&format!("component-{i}")], at);
                    assert!(snapshot["shared"] >= at);
                });
            }
        });
        let seen = read(root)?;
        assert_eq!(seen.len(), WRITERS + 1);
        assert_eq!(seen["shared"], 86_400 + WRITERS as u64 - 1);
        for i in 0..WRITERS {
            assert_eq!(seen[&format!("component-{i}")], 86_400 + i as u64);
        }
        Ok(())
    }

    #[test]
    fn skips_noops_and_preserves_invalid_snapshots() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let path = root.join("usage.json");
        touch(root, &BTreeSet::new(), 50)?;
        assert!(!path.exists());
        let ids = BTreeSet::from(["editor".into()]);
        touch(root, &ids, 50)?;
        let inode = fs::metadata(&path)?.ino();
        touch(root, &ids, 50)?;
        touch(root, &ids, 9)?;
        assert_eq!(fs::metadata(&path)?.ino(), inode);
        touch(root, &ids, 59)?;
        assert_eq!(read(root)?["editor"], 59);
        fs::write(&path, b"{")?;
        assert!(read(root).is_err());
        assert!(touch(root, &ids, 100).is_err());
        assert_eq!(fs::read(&path)?, b"{");
        Ok(())
    }
}
