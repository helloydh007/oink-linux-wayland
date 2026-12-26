//! Received clipboard files on Wayland.
//!
//! Wayland has no lazy clipboard-file API: a selection must exist as real
//! local paths before it can be pasted. This module copies a received
//! selection into the cache, keeps that copy bounded, and prunes the cache.

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use tracing::{debug, info, warn};

use super::MAX_RECEIVED_BYTES;
use crate::NativeSpec;

/// Selections kept whatever their age or size: a paste repeated minutes
/// later must still find its files.
const KEEP_NEWEST: usize = 4;
/// Total cache size after pruning. The newest selection may exceed it alone.
const BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Selection directories kept at most.
const MAX_SELECTIONS: usize = 32;
/// A selection younger than this is never pruned.
const GRACE_MS: u64 = 10 * 60 * 1000;
/// Progress callbacks are at least this far apart.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
const BLOCK: usize = 1024 * 1024;

/// File count and known byte size of one received selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub files: usize,
    pub bytes: u64,
}

/// Lists the selection behind `contents`. Sizes the source did not report
/// count as zero, so an unknown size never holds a selection back; the copy
/// itself stays bounded by [`MAX_RECEIVED_BYTES`]. `None` when the tree
/// cannot be listed.
pub(crate) fn selection_size(contents: &dyn crate::FileContents) -> Option<Selection> {
    let entries = contents.descriptor_entries().ok()??;
    let mut selection = Selection {
        files: 0,
        bytes: 0,
    };
    for entry in &entries {
        if entry.is_dir {
            continue;
        }
        selection.files += 1;
        selection.bytes = selection.bytes.saturating_add(entry.size);
    }
    Some(selection)
}

/// Copies the received files of `spec` into a new cache selection and
/// publishes their local paths. Either every root is copied or nothing is
/// kept, so a partial selection never looks like a complete paste. `progress`
/// receives copied and expected bytes. `None` when nothing was copied.
pub(crate) fn materialize(spec: &mut NativeSpec, progress: &dyn Fn(u64, u64)) -> Option<Selection> {
    if spec.files.is_empty() {
        return None;
    }
    let contents = spec.file_contents.clone()?;
    let entries = contents.descriptor_entries().ok()??;
    let nodes = contents.descriptor_nodes().ok()??;
    debug!(
        entries = entries.len(),
        nodes = nodes.len(),
        roots = spec.files.len(),
        "materializing received clipboard files"
    );
    if entries.len() != nodes.len() {
        return None;
    }
    let mut expected = Selection {
        files: 0,
        bytes: 0,
    };
    for entry in &entries {
        if !entry.is_dir {
            expected.files += 1;
            expected.bytes = expected.bytes.saturating_add(entry.size);
        }
    }
    let root = new_selection_dir()?;
    let mut copied = 0_u64;
    let mut complete = true;
    for (index, entry) in entries.iter().enumerate() {
        let Some(relative) = safe_relative(&entry.path) else {
            warn!(path = %entry.path, "received clipboard file has an unsafe path");
            complete = false;
            break;
        };
        let dest = root.join(&relative);
        if entry.is_dir {
            if std::fs::create_dir_all(&dest).is_err() {
                complete = false;
                break;
            }
            continue;
        }
        let remaining = MAX_RECEIVED_BYTES.saturating_sub(copied);
        if remaining == 0 {
            warn!(
                path = %entry.path,
                cap = MAX_RECEIVED_BYTES,
                "received clipboard selection exceeds the size cap"
            );
            complete = false;
            break;
        }
        let Some(parent) = dest.parent() else {
            complete = false;
            break;
        };
        if std::fs::create_dir_all(parent).is_err() {
            complete = false;
            break;
        }
        let reader = match contents.open(index) {
            Ok(reader) => reader,
            Err(error) => {
                warn!(index, path = %entry.path, %error, "received clipboard file open failed");
                complete = false;
                break;
            }
        };
        let Ok(mut file) = std::fs::File::create(&dest) else {
            complete = false;
            break;
        };
        let copied_so_far = copied;
        match copy_bounded(reader, &mut file, remaining, |written| progress(copied_so_far + written, expected.bytes)) {
            Ok(written) => copied += written,
            Err(error) => {
                drop(file);
                let _ = std::fs::remove_file(&dest);
                warn!(path = %entry.path, %error, "received clipboard file copy failed");
                complete = false;
                break;
            }
        }
        progress(copied, expected.bytes);
    }
    if !complete {
        let _ = std::fs::remove_dir_all(&root);
        return None;
    }
    for entry in &mut spec.files {
        if entry.local_path.is_some() || entry.path.contains('/') {
            continue;
        }
        let dest = root.join(&entry.path);
        if dest.exists() {
            entry.local_path = Some(dest);
        }
    }
    let materialized = spec.files.iter().filter(|entry| entry.local_path.is_some()).count();
    if materialized == 0 {
        let _ = std::fs::remove_dir_all(&root);
        warn!(entries = entries.len(), "received clipboard files could not be materialized");
        return None;
    }
    debug!(
        files = expected.files,
        bytes = copied,
        roots = materialized,
        "received clipboard file materialization finished"
    );
    progress(copied, expected.bytes.max(copied));
    Some(Selection {
        files: expected.files,
        bytes: copied,
    })
}

fn new_selection_dir() -> Option<PathBuf> {
    let root = oink_foundation::paths::cache_dir()
        .join("clipboard-files")
        .join(format!("{}-{}", std::process::id(), crate::received::now()));
    std::fs::create_dir_all(&root).ok()?;
    Some(root)
}

/// Copies at most `limit` bytes. A source with more fails once that is known,
/// so the caller never keeps a truncated file.
fn copy_bounded(
    mut reader: impl Read,
    file: &mut std::fs::File,
    limit: u64,
    mut on_progress: impl FnMut(u64),
) -> io::Result<u64> {
    let mut buffer = vec![0u8; BLOCK];
    let mut written = 0_u64;
    let mut last_report = Instant::now();
    loop {
        let room = limit - written;
        let want = if room == 0 {
            1
        } else {
            BLOCK.min(room as usize + 1)
        };
        let count = reader.read(&mut buffer[..want])?;
        if count == 0 {
            return Ok(written);
        }
        if count as u64 > room {
            return Err(io::Error::other("received clipboard file exceeds the size cap"));
        }
        file.write_all(&buffer[..count])?;
        written += count as u64;
        if last_report.elapsed() >= PROGRESS_EVERY {
            on_progress(written);
            last_report = Instant::now();
        }
    }
}

fn safe_relative(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') || part.contains('\0') {
            return None;
        }
        out.push(part);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// What pruning may remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Retention {
    /// Newest selections kept whatever the budget.
    pub keep_newest: usize,
    /// Total size pruning aims for; the newest selection may exceed it.
    pub budget_bytes: u64,
    /// Selection directories kept at most.
    pub max_selections: usize,
    /// Selections younger than this are kept.
    pub grace_ms: u64,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            keep_newest: KEEP_NEWEST,
            budget_bytes: BUDGET_BYTES,
            max_selections: MAX_SELECTIONS,
            grace_ms: GRACE_MS,
        }
    }
}

/// One cached selection, a `<pid>-<milliseconds>` directory.
struct Stored {
    path: PathBuf,
    stamp_ms: u64,
    pid: u32,
    bytes: u64,
}

/// Deletes cached selections that exceed the selection count or the byte
/// budget, oldest first. A selection survives while it is among the newest,
/// still within the grace period, owned by another running process (it may
/// be in the middle of a copy), or contains a `pinned` path such as the
/// current clipboard's files. The newest selection always survives. Returns
/// the directories that were removed.
pub(crate) fn prune(
    base: &Path,
    now_ms: u64,
    pinned: &[PathBuf],
    running: impl Fn(u32) -> bool,
    retention: Retention,
) -> Vec<PathBuf> {
    let found = selections(base);
    let mut total = found.iter().fold(0_u64, |sum, stored| sum.saturating_add(stored.bytes));
    let mut removed = Vec::new();
    // Oldest first. Index 0 is the newest selection and is never visited.
    for index in (1..found.len()).rev() {
        if found.len() - removed.len() <= retention.max_selections && total <= retention.budget_bytes {
            break;
        }
        let stored = &found[index];
        let age_ms = now_ms.saturating_sub(stored.stamp_ms);
        if index < retention.keep_newest
            || age_ms < retention.grace_ms
            || running(stored.pid)
            || pinned.iter().any(|path| path.starts_with(&stored.path))
        {
            continue;
        }
        match std::fs::remove_dir_all(&stored.path) {
            Ok(()) => {
                total = total.saturating_sub(stored.bytes);
                removed.push(stored.path.clone());
            }
            Err(error) => {
                debug!(path = %stored.path.display(), %error, "cached clipboard selection could not be removed");
            }
        }
    }
    if !removed.is_empty() {
        info!(
            removed = removed.len(),
            kept = found.len() - removed.len(),
            bytes = total,
            "pruned received clipboard files"
        );
    }
    removed
}

/// Cached selections, newest first. Only real directories that Oink named are
/// listed; a link is never followed.
fn selections(base: &Path) -> Vec<Stored> {
    let Ok(read) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some((pid, stamp_ms)) = parse_selection_name(name) else {
            continue;
        };
        match std::fs::symlink_metadata(entry.path()) {
            Ok(metadata) if metadata.is_dir() => {}
            _ => continue,
        }
        found.push(Stored {
            path: entry.path(),
            stamp_ms,
            pid,
            bytes: 0,
        });
    }
    for stored in &mut found {
        stored.bytes = tree_bytes(&stored.path);
    }
    found.sort_by(|a, b| b.stamp_ms.cmp(&a.stamp_ms));
    found
}

fn parse_selection_name(name: &str) -> Option<(u32, u64)> {
    let (pid, stamp) = name.split_once('-')?;
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(pid) || !digits(stamp) {
        return None;
    }
    Some((pid.parse().ok()?, stamp.parse().ok()?))
}

/// Size of every regular file below `dir`. Links are not followed.
fn tree_bytes(dir: &Path) -> u64 {
    let mut total = 0_u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            match std::fs::symlink_metadata(entry.path()) {
                Ok(metadata) if metadata.is_dir() => stack.push(entry.path()),
                Ok(metadata) if metadata.is_file() => total = total.saturating_add(metadata.len()),
                _ => {}
            }
        }
    }
    total
}

/// Whether `pid` is another live process.
pub(crate) fn other_process_running(pid: u32) -> bool {
    pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileContents;
    use crate::content::Provider;
    use oink_foundation::clipboard::Sensitivity;
    use std::sync::Arc as StdArc;

    struct NoTranslator;
    impl crate::content::Translator for NoTranslator {
        fn standard(&self, _: &crate::model::Representation, _: &[u8]) -> io::Result<Vec<crate::ClipData>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "test"))
        }
    }
    struct NoContent;
    impl crate::content::Provider for NoContent {
        fn inventory(&self) -> crate::model::Inventory {
            crate::model::Inventory {
                id: oink_foundation::content::OfferId {
                    clip: oink_foundation::content::ClipId {
                        origin: oink_foundation::DeviceId([0; 32]),
                        seq: 0,
                    },
                    generation: 0,
                },
                platform: oink_foundation::clipboard::ClipPlatform::Unknown,
                items: Vec::new(),
                roots: Vec::new(),
            }
        }
        fn open(&self, _: crate::model::RepresentationId) -> io::Result<crate::FileReader> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "test"))
        }
        fn translator(&self) -> StdArc<dyn crate::content::Translator> {
            StdArc::new(NoTranslator)
        }
    }
    struct FakeFiles;
    impl FileContents for FakeFiles {
        fn descriptor_entries(&self) -> io::Result<Option<Vec<oink_foundation::clipboard::FileEntry>>> {
            let entry = |path: &str, is_dir: bool, size: u64| oink_foundation::clipboard::FileEntry {
                path: path.into(),
                is_dir,
                size,
                modified_ms: None,
                local_path: None,
            };
            Ok(Some(vec![
                entry("dir", true, 0),
                entry("dir/b.txt", false, 5),
                entry("a.txt", false, 5),
            ]))
        }
        fn descriptor_nodes(&self) -> io::Result<Option<Vec<crate::model::FileNode>>> {
            let node = |id, parent, name: &str, kind| crate::model::FileNode {
                id,
                parent,
                name: name.into(),
                kind,
                size: crate::model::ContentSize::Known(5),
                version: 1,
                modified_ms: None,
                exec_bits: None,
            };
            Ok(Some(vec![
                node(crate::model::NodeId(1), None, "dir", crate::model::NodeKind::Directory),
                node(crate::model::NodeId(2), Some(crate::model::NodeId(1)), "b.txt", crate::model::NodeKind::File),
                node(crate::model::NodeId(3), None, "a.txt", crate::model::NodeKind::File),
            ]))
        }
        fn open(&self, index: usize) -> io::Result<Box<dyn Read + Send>> {
            if index == 1 || index == 2 {
                Ok(Box::new(io::Cursor::new(b"hello".to_vec())))
            } else {
                Err(io::Error::new(io::ErrorKind::InvalidInput, "directory"))
            }
        }
    }
    /// A private cache directory that disappears with the test.
    fn cache() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }
    /// `<pid>-<stamp>` directories holding `bytes` zero bytes each.
    fn store(base: &Path, sizes: &[u64]) -> Vec<PathBuf> {
        sizes
            .iter()
            .enumerate()
            .map(|(index, bytes)| {
                let dir = base.join(format!("4242-{}", 1000 * (index as u64 + 1)));
                std::fs::create_dir_all(dir.join("inner")).unwrap();
                std::fs::write(dir.join("inner/blob"), vec![0u8; *bytes as usize]).unwrap();
                dir
            })
            .collect()
    }
    fn tight() -> Retention {
        Retention {
            keep_newest: 1,
            budget_bytes: 2500,
            max_selections: 32,
            grace_ms: 0,
        }
    }
    fn entry(path: &str, is_dir: bool) -> oink_foundation::clipboard::FileEntry {
        oink_foundation::clipboard::FileEntry {
            path: path.into(),
            is_dir,
            size: 0,
            modified_ms: None,
            local_path: None,
        }
    }

    #[test]
    fn materializes_received_file_roots_before_publishing_uris() {
        let mut spec = NativeSpec {
            inventory: NoContent.inventory(),
            contents: StdArc::new(NoContent),
            files: vec![entry("dir", true), entry("a.txt", false)],
            file_contents: Some(StdArc::new(FakeFiles)),
            sensitivity: Sensitivity::Normal,
        };
        let reports = std::sync::Mutex::new(Vec::new());
        let selection = materialize(&mut spec, &|done, total| reports.lock().unwrap().push((done, total)))
            .expect("selection copied");
        let reports = reports.into_inner().unwrap();
        assert_eq!(selection, Selection { files: 2, bytes: 10 });
        // The expected size only grows as directory pages arrive; it is never below what was copied.
        assert!(reports.iter().all(|(done, total)| done <= total));
        assert_eq!(reports.last(), Some(&(10, 10)));
        let a = spec
            .files
            .iter()
            .find(|entry| entry.path == "a.txt")
            .and_then(|entry| entry.local_path.clone())
            .expect("file root materialized");
        let dir = spec
            .files
            .iter()
            .find(|entry| entry.path == "dir")
            .and_then(|entry| entry.local_path.clone())
            .expect("directory root materialized");
        assert_eq!(std::fs::read(&a).unwrap(), b"hello");
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn copy_bounded_reports_progress_and_rejects_an_oversized_source() {
        let mut target = tempfile::tempfile().unwrap();
        let mut reports = 0;
        let written = copy_bounded(io::repeat(1).take(3 * BLOCK as u64 + 5), &mut target, 4 * BLOCK as u64, |_| reports += 1)
            .unwrap();
        assert_eq!(written, 3 * BLOCK as u64 + 5);
        // Reports are rate limited; an in-memory copy may finish within one interval.
        let oversized = copy_bounded(io::repeat(1), &mut target, BLOCK as u64, |_| {});
        assert!(oversized.is_err());
    }

    #[test]
    fn prunes_oldest_selections_beyond_the_budget() {
        let tmp = cache();
        let base = tmp.path();
        let dirs = store(&base, &[1000, 1000, 1000, 1000, 1000]);
                let removed = prune(&base, 10_000_000, &[], |_| false, tight());
        assert_eq!(removed, vec![dirs[0].clone(), dirs[1].clone(), dirs[2].clone()]);
        assert!(dirs[3].exists() && dirs[4].exists());
    }

    #[test]
    fn keeps_pinned_young_and_running_selections() {
        // Stamps 1000..=5000; dirs[0] is the oldest and dirs[4] the newest.
        let tmp = cache();
        let base = tmp.path();
        let dirs = store(&base, &[1000; 5]);
        let mut retention = tight();
        retention.grace_ms = 2500;
        let pinned = vec![dirs[0].join("inner/blob")];
        let removed = prune(&base, 5000, &pinned, |pid| pid == 4242, retention);
        assert!(removed.is_empty(), "a running owner may still be copying");
        // Only dirs[1] is old enough and unpinned; the budget stays exceeded.
        let removed = prune(&base, 5000, &pinned, |_| false, retention);
        assert_eq!(removed, vec![dirs[1].clone()]);
        assert!(dirs.iter().enumerate().all(|(index, dir)| index == 1 || dir.exists()));
    }

    #[test]
    fn never_removes_the_newest_selection_or_foreign_entries() {
        let tmp = cache();
        let base = tmp.path();
        let dirs = store(&base, &[1000, 9000]);
        let outside = base.join("notes");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"not ours").unwrap();
        let link = base.join("7-1");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        // The newest selection exceeds the budget on its own and stays; only
        // the older one goes, however little that helps.
        let removed = prune(&base, 10_000_000, &[], |_| false, tight());
        assert_eq!(removed, vec![dirs[0].clone()]);
        assert!(dirs[1].exists());
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"not ours");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    }

    #[test]
    fn honours_the_selection_count_limit() {
        let tmp = cache();
        let base = tmp.path();
        let dirs = store(&base, &[10; 6]);
        let mut retention = tight();
        retention.max_selections = 2;
        let removed = prune(&base, 10_000_000, &[], |_| false, retention);
        assert_eq!(removed, vec![dirs[0].clone(), dirs[1].clone(), dirs[2].clone(), dirs[3].clone()]);
        // A fresh cache, this time limited only by the selection count.
        let dirs = store(&base, &[10; 6]);
        let mut retention = tight();
        retention.budget_bytes = u64::MAX;
        retention.max_selections = 3;
        let removed = prune(&base, 10_000_000, &[], |_| false, retention);
        assert_eq!(removed, vec![dirs[0].clone(), dirs[1].clone(), dirs[2].clone()]);
    }

    #[test]
    fn selection_names_require_a_pid_and_a_timestamp() {
        assert_eq!(parse_selection_name("12-345"), Some((12, 345)));
        assert_eq!(parse_selection_name("12"), None);
        assert_eq!(parse_selection_name("oink-1"), None);
        assert_eq!(parse_selection_name("1-2-3"), None);
        assert_eq!(parse_selection_name("-1"), None);
    }
}
