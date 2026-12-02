//! Linux desktop-toast surface placeholder.
//!
//! Oink-owned toasts need a click-through layer-shell surface; without one the
//! overlay reports itself unavailable and the queue stays headless.

use super::{Click, Feedback, Frame, Surface};
use oink_foundation::display::DisplayInfo;

pub(super) struct Backend;

impl Backend {
    pub fn new() -> Option<Self> {
        None
    }
}

impl Surface for Backend {
    fn present(&mut self, _frames: Vec<Frame>) {}
    fn clicks(&mut self) -> Vec<Click> {
        Vec::new()
    }
    fn reduced_motion(&self) -> bool {
        true
    }
    fn feedback(&mut self) -> Vec<Feedback> {
        Vec::new()
    }
}

pub(super) fn scale_for(_display: &DisplayInfo) -> f64 {
    1.0
}
