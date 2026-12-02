//! Linux projection (layout overlay) renderer placeholder.
//!
//! Projections are drawn in click-through layer-shell surfaces on wlroots-style
//! compositors. Until that renderer exists, the backend reports unavailable and
//! the projection worker simply does not start. Layout and routing are unaffected.

use oink_foundation::Rect;

pub(super) struct Backend;

impl Backend {
    pub(super) fn new(_health: std::sync::Arc<crate::diagnostics::Health>) -> Option<Self> {
        None
    }
    pub(super) fn present(&mut self, _frames: Vec<super::Frame>) {}
    pub(super) fn hide(&mut self) {}
    pub(super) fn pump(&mut self) {}
}

/// Wayland desktop coordinates are logical device-independent units, so one
/// design point maps to one surface coordinate unit.
pub(super) fn annotation_unit(_screen: Rect) -> f64 {
    1.0
}
