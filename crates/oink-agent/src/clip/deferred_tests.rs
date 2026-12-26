//! A file selection over the direct-paste limit waits for the user; the rest
//! of the same offer still arrives, and nothing is copied before an accept.
//!
//! The backend here models the Linux clipboard: what a prepared spec
//! publishes is decided by this fixture, not by the generic fake.
use super::*;
use crate::api::AgentApi;
use crate::snapshot_tests::{Displays, common, start_with_clip};
use oink_clipboard::{ChangeHandler, ClipData, ClipSnapshot, ClipboardError};
use oink_test_support::clipboard::FakeClipboard;
use std::sync::atomic::AtomicUsize;

/// Answers like the Linux backend: file roots that nobody accepted and that
/// exceed the limit are held back; an accepted selection is copied.
struct LimitingBackend {
    clipboard: Arc<FakeClipboard>,
    limit: u64,
    held: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
}
impl ClipboardBackend for LimitingBackend {
    fn change_count(&self) -> u64 {
        self.clipboard.change_count()
    }
    fn read(&self) -> Result<ClipSnapshot, ClipboardError> {
        self.clipboard.read()
    }
    fn capture(&self, data: &std::path::Path) -> Result<oink_clipboard::CapturedClipboard, ClipboardError> {
        self.clipboard.capture(data)
    }
    fn write(&self, items: &[ClipData], sensitivity: oink_clipboard::Sensitivity) -> Result<u64, ClipboardError> {
        self.clipboard.write(items, sensitivity)
    }
    fn watch(&self, handler: ChangeHandler) -> Result<(), ClipboardError> {
        self.clipboard.watch(handler)
    }
    fn write_native_guarded(
        &self,
        spec: oink_clipboard::NativeSpec,
        guard: content::ReaderGuard,
    ) -> Result<u64, ClipboardError> {
        self.clipboard.write_native_guarded(spec, guard)
    }
    fn write_native_accepted(
        &self,
        spec: oink_clipboard::NativeSpec,
        guard: content::ReaderGuard,
        _current: content::ReaderGuard,
        explicit: bool,
        _progress: oink_clipboard::FileProgress,
    ) -> Result<u64, ClipboardError> {
        let files = spec.files.len();
        let bytes = spec.files.iter().map(|entry| entry.size).sum::<u64>();
        if !explicit && spec.file_contents.is_some() && bytes > self.limit {
            self.held.fetch_add(1, Ordering::SeqCst);
            return Err(ClipboardError::DeferredFiles { files, bytes, limit: self.limit });
        }
        if explicit {
            self.accepted.fetch_add(1, Ordering::SeqCst);
        }
        self.publish(spec, guard)
    }
    /// The platform's write of a prepared selection: files plus the text.
    fn write_native_cancellable(
        &self,
        spec: oink_clipboard::NativeSpec,
        guard: content::ReaderGuard,
        _current: content::ReaderGuard,
    ) -> Result<u64, ClipboardError> {
        self.publish(spec, guard)
    }
}
impl LimitingBackend {
    /// Models what the Linux backend publishes for a prepared spec. The
    /// generic fake cannot decode this offer's text on every platform.
    fn publish(
        &self,
        spec: oink_clipboard::NativeSpec,
        guard: content::ReaderGuard,
    ) -> Result<u64, ClipboardError> {
        let mut items = Vec::new();
        if !spec.files.is_empty() {
            items.push(ClipData::Files(spec.files));
        }
        let text = spec
            .inventory
            .items
            .iter()
            .flat_map(|item| &item.representations)
            .any(|rep| rep.standard == Some(oink_clipboard::model::StandardFormat::Text));
        if text {
            items.push(ClipData::Text("still arrives".into()));
        }
        // Like a platform backend, the guard runs before the clipboard
        // changes, so the change is known to be Oink's own.
        guard().map_err(|_| ClipboardError::Busy)?;
        self.clipboard.write(&items, spec.sensitivity)
    }
}

struct Nodes {
    a: crate::node::Node,
    b: crate::node::Node,
    target: Arc<FakeClipboard>,
    held: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    bytes: u64,
}

/// A copies one file one byte over the target's limit.
async fn offer(mixed: bool) -> Nodes {
    let root = tempfile::tempdir().unwrap();
    let source = Arc::new(FakeClipboard::new());
    let target = Arc::new(FakeClipboard::new());
    let limit = 64 * 1024;
    let held = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::new(AtomicUsize::new(0));
    let a = start_with_clip(
        &oink_test_support::network_config(root.path().join("a"), "a", 0),
        &Displays::new("a"),
        Some(source.clone()),
    )
    .await;
    let b = start_with_clip(
        &oink_test_support::network_config(root.path().join("b"), "b", 0),
        &Displays::new("b"),
        Some(Arc::new(LimitingBackend {
            clipboard: target.clone(),
            limit,
            held: held.clone(),
            accepted: accepted.clone(),
        })),
    )
    .await;
    common::pair(&a, &b).await;
    common::active(&[&a, &b]).await;
    let file = a.data_dir().join("source.bin");
    let expected = vec![0x5a; limit as usize + 1];
    std::fs::write(&file, &expected).unwrap();
    let mut items = vec![ClipData::Files(vec![oink_clipboard::FileEntry {
        path: "big.bin".into(),
        is_dir: false,
        size: expected.len() as u64,
        modified_ms: None,
        local_path: Some(file),
    }])];
    if mixed {
        items.push(ClipData::Text("still arrives".into()));
    }
    source.copy(items, oink_clipboard::Sensitivity::Normal);
    let bytes = expected.len() as u64;
    common::until("selection over the limit waits for the user", || {
        b.clipboard_transfer()
            .unwrap()
            .is_some_and(|transfer| {
                transfer.phase == FileTransferPhase::Waiting
                    && transfer.files == 1
                    && transfer.total == bytes
                    && transfer.done == 0
            })
    })
    .await;
    b.inner.clip.get().unwrap().settle().await;
    Nodes {
        a,
        b,
        target,
        held,
        accepted,
        bytes,
    }
}

fn files_on(clipboard: &FakeClipboard) -> bool {
    clipboard.items().iter().any(|item| matches!(item, ClipData::Files(_)))
}

#[test]
fn selection_over_the_limit_is_copied_only_after_it_is_received() {
    crate::test_watchdog::run(
        module_path!(),
        "selection_over_the_limit_is_copied_only_after_it_is_received",
        Some(4),
        async {
            let Nodes { a, b, target, held, accepted, .. } = offer(false).await;
            assert!(!files_on(&target));
            assert!(target.items().is_empty());
            assert_eq!(held.load(Ordering::SeqCst), 1);
            assert_eq!(accepted.load(Ordering::SeqCst), 0);
            // The tray's "receive" is the existing explicit fetch.
            b.fetch_clipboard_files().unwrap();
            b.inner.clip.get().unwrap().settle().await;
            common::until("received selection is published", || {
                b.clipboard_transfer()
                    .unwrap()
                    .is_some_and(|transfer| transfer.phase == FileTransferPhase::Ready)
            })
            .await;
            assert!(files_on(&target));
            assert_eq!(accepted.load(Ordering::SeqCst), 1);
            assert_eq!(held.load(Ordering::SeqCst), 1);
            a.shutdown().await;
            b.shutdown().await;
        },
    );
}

#[test]
fn text_of_a_held_offer_arrives_and_the_files_follow_an_accept() {
    crate::test_watchdog::run(
        module_path!(),
        "text_of_a_held_offer_arrives_and_the_files_follow_an_accept",
        Some(4),
        async {
            let Nodes { a, b, target, held, accepted, .. } = offer(true).await;
            assert!(target.items().contains(&ClipData::Text("still arrives".into())));
            assert!(!files_on(&target));
            assert_eq!(held.load(Ordering::SeqCst), 1);
            b.fetch_clipboard_files().unwrap();
            b.inner.clip.get().unwrap().settle().await;
            common::until("received selection is published with its text", || {
                b.clipboard_transfer()
                    .unwrap()
                    .is_some_and(|transfer| transfer.phase == FileTransferPhase::Ready)
                    && files_on(&target)
                    && target.items().contains(&ClipData::Text("still arrives".into()))
            })
            .await;
            assert_eq!(accepted.load(Ordering::SeqCst), 1);
            a.shutdown().await;
            b.shutdown().await;
        },
    );
}

#[test]
fn an_ignored_selection_is_never_copied() {
    crate::test_watchdog::run(
        module_path!(),
        "an_ignored_selection_is_never_copied",
        Some(4),
        async {
            let Nodes { a, b, target, held, accepted, .. } = offer(false).await;
            b.cancel_clipboard_files().unwrap();
            b.inner.clip.get().unwrap().settle().await;
            common::until("ignored selection is no longer waiting", || {
                !b.clipboard_transfer()
                    .unwrap()
                    .is_some_and(|transfer| transfer.phase == FileTransferPhase::Waiting)
            })
            .await;
            assert!(!files_on(&target));
            assert_eq!(held.load(Ordering::SeqCst), 1);
            assert_eq!(accepted.load(Ordering::SeqCst), 0);
            a.shutdown().await;
            b.shutdown().await;
        },
    );
}
