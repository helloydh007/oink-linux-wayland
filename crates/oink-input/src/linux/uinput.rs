//! uinput-backed virtual keyboard and absolute pointer.
//!
//! Wayland gives no client the right to move or click another application's
//! pointer, but compositors do consume ordinary Linux input devices. Oink
//! therefore presents itself as two USB devices: a keyboard and an absolute
//! pointer whose axes span the whole virtual desktop (the same shape QEMU uses
//! for `usb-tablet`). Because the pointer is absolute, injected positions are
//! not re-accelerated by the compositor and the capture ledger stays exact.

use std::collections::BTreeSet;

use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode, SynchronizationCode,
    UinputAbsSetup, uinput::{VirtualDevice, VirtualDeviceBuilder as Builder},
};
use oink_foundation::{Point, Rect};

use super::keymap;

const ABS_MIN: i32 = 0;
const ABS_MAX: i32 = 65_535;

pub(crate) struct Injector {
    keyboard: VirtualDevice,
    pointer: VirtualDevice,
    /// Union of the local displays, in Wayland logical coordinates.
    desktop: Rect,
    pressed_keys: BTreeSet<u16>,
    pressed_buttons: BTreeSet<u16>,
    wheel_x: f64,
    wheel_y: f64,
}

impl std::fmt::Debug for Injector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Injector")
            .field("desktop", &self.desktop)
            .field("pressed_keys", &self.pressed_keys.len())
            .finish_non_exhaustive()
    }
}

fn build_keyboard() -> std::io::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in super::keymap::linux_keyboard_codes() {
        keys.insert(KeyCode(code));
    }
    Builder::new()?
        .name("Oink Virtual Keyboard")
        .input_id(evdev::InputId::new(
            evdev::BusType::BUS_USB,
            0x1209,
            0x0001,
            1,
        ))
        .with_keys(&keys)?
        .build()
}

fn build_pointer() -> std::io::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in [
        KeyCode::BTN_LEFT,
        KeyCode::BTN_RIGHT,
        KeyCode::BTN_MIDDLE,
        KeyCode::BTN_SIDE,
        KeyCode::BTN_EXTRA,
        KeyCode::BTN_FORWARD,
        KeyCode::BTN_BACK,
        KeyCode::BTN_TASK,
    ] {
        keys.insert(code);
    }
    let mut wheel = AttributeSet::<RelativeAxisCode>::new();
    wheel.insert(RelativeAxisCode::REL_WHEEL);
    wheel.insert(RelativeAxisCode::REL_HWHEEL);
    wheel.insert(RelativeAxisCode::REL_WHEEL_HI_RES);
    wheel.insert(RelativeAxisCode::REL_HWHEEL_HI_RES);

    let x = UinputAbsSetup::new(
        AbsoluteAxisCode::ABS_X,
        AbsInfo::new(0, ABS_MIN, ABS_MAX, 0, 0, 0),
    );
    let y = UinputAbsSetup::new(
        AbsoluteAxisCode::ABS_Y,
        AbsInfo::new(0, ABS_MIN, ABS_MAX, 0, 0, 0),
    );
    Builder::new()?
        .name("Oink Virtual Pointer")
        .input_id(evdev::InputId::new(
            evdev::BusType::BUS_USB,
            0x1209,
            0x0002,
            1,
        ))
        .with_keys(&keys)?
        .with_relative_axes(&wheel)?
        .with_absolute_axis(&x)?
        .with_absolute_axis(&y)?
        .build()
}

impl Injector {
    pub(crate) fn new(desktop: Rect) -> std::io::Result<Self> {
        Ok(Self {
            keyboard: build_keyboard()?,
            pointer: build_pointer()?,
            desktop,
            pressed_keys: BTreeSet::new(),
            pressed_buttons: BTreeSet::new(),
            wheel_x: 0.0,
            wheel_y: 0.0,
        })
    }

    pub(crate) fn set_desktop(&mut self, desktop: Rect) {
        if desktop.w > 0.0 && desktop.h > 0.0 {
            self.desktop = desktop;
        }
    }

    fn emit(device: &mut VirtualDevice, events: &[InputEvent]) -> std::io::Result<()> {
        let mut batch = events.to_vec();
        batch.push(InputEvent::new(
            EventType::SYNCHRONIZATION.0,
            SynchronizationCode::SYN_REPORT.0,
            0,
        ));
        device.emit(&batch)
    }

    /// Absolute position normalized into the virtual desktop.
    fn normalize(&self, point: Point) -> (i32, i32) {
        let x = ((point.x - self.desktop.x) / self.desktop.w).clamp(0.0, 1.0);
        let y = ((point.y - self.desktop.y) / self.desktop.h).clamp(0.0, 1.0);
        (
            (x * f64::from(ABS_MAX)).round() as i32,
            (y * f64::from(ABS_MAX)).round() as i32,
        )
    }

    pub(crate) fn move_to(&mut self, point: Point) -> std::io::Result<()> {
        let (x, y) = self.normalize(point);
        Self::emit(
            &mut self.pointer,
            &[
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_X.0, x),
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_Y.0, y),
            ],
        )
    }

    pub(crate) fn button(&mut self, code: u16, pressed: bool) -> std::io::Result<()> {
        if pressed {
            self.pressed_buttons.insert(code);
        } else {
            self.pressed_buttons.remove(&code);
        }
        Self::emit(
            &mut self.pointer,
            &[InputEvent::new(EventType::KEY.0, code, if pressed { 1 } else { 0 })],
        )
    }

    pub(crate) fn key(&mut self, code: u16, pressed: bool, repeat: bool) -> std::io::Result<()> {
        if pressed && !repeat {
            self.pressed_keys.insert(code);
        } else if !pressed {
            self.pressed_keys.remove(&code);
        }
        let value = if pressed { if repeat { 2 } else { 1 } } else { 0 };
        Self::emit(
            &mut self.keyboard,
            &[InputEvent::new(EventType::KEY.0, code, value)],
        )
    }

    /// `dx`/`dy` follow the shared view-direction convention: positive `dy`
    /// moves the view toward the top of the document.
    pub(crate) fn scroll(&mut self, dx: f64, dy: f64, pixels: bool) -> std::io::Result<()> {
        // Linux high-resolution wheel units: 120 per notch.
        let scale = if pixels { 1.0 } else { 120.0 };
        self.wheel_y += dy * scale;
        self.wheel_x += dx * scale;
        let mut events = Vec::new();
        // Legacy wheels move in whole notches; emit them when a notch crosses.
        let legacy_y = (self.wheel_y / 120.0).trunc() as i32;
        if legacy_y != 0 {
            self.wheel_y -= f64::from(legacy_y) * 120.0;
            events.push(InputEvent::new(
                EventType::RELATIVE.0,
                RelativeAxisCode::REL_WHEEL.0,
                legacy_y,
            ));
        }
        let legacy_x = (self.wheel_x / 120.0).trunc() as i32;
        if legacy_x != 0 {
            self.wheel_x -= f64::from(legacy_x) * 120.0;
            events.push(InputEvent::new(
                EventType::RELATIVE.0,
                RelativeAxisCode::REL_HWHEEL.0,
                -legacy_x,
            ));
        }
        let hires_y = dy * scale;
        if hires_y.abs() >= 1.0 {
            events.push(InputEvent::new(
                EventType::RELATIVE.0,
                RelativeAxisCode::REL_WHEEL_HI_RES.0,
                hires_y.round() as i32,
            ));
        }
        let hires_x = dx * scale;
        if hires_x.abs() >= 1.0 {
            events.push(InputEvent::new(
                EventType::RELATIVE.0,
                RelativeAxisCode::REL_HWHEEL_HI_RES.0,
                -hires_x.round() as i32,
            ));
        }
        if events.is_empty() {
            return Ok(());
        }
        Self::emit(&mut self.pointer, &events)
    }

    /// Releases pointer buttons only, leaving held keys untouched. Used when
    /// the compositor-native pointer takes over: a press latched during the
    /// portal consent dialog must not survive on the virtual device.
    pub(crate) fn release_buttons(&mut self) -> std::io::Result<()> {
        let buttons: Vec<_> = self.pressed_buttons.iter().copied().collect();
        for code in buttons {
            self.button(code, false)?;
        }
        Ok(())
    }

    /// Releases every key and button still held by the virtual devices.
    pub(crate) fn release_all(&mut self) -> std::io::Result<()> {
        let keys: Vec<_> = self.pressed_keys.iter().copied().collect();
        for code in keys {
            self.key(code, false, false)?;
        }
        let buttons: Vec<_> = self.pressed_buttons.iter().copied().collect();
        for code in buttons {
            self.button(code, false)?;
        }
        Ok(())
    }

    pub(crate) fn held_keys(&self) -> Vec<crate::KeyCode> {
        self.pressed_keys
            .iter()
            .filter_map(|code| keymap::to_hid(*code))
            .collect()
    }

    pub(crate) fn button_state(&self, button: crate::MouseButton) -> Option<bool> {
        Some(self.pressed_buttons.contains(&keymap::button_code(button)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual hardware probe, enabled only on a machine that wants its real
    /// pointer moved:
    ///   OINK_UINPUT_SELFTEST=1 cargo test -p oink-input --lib uinput_probe -- --nocapture
    #[test]
    fn uinput_probe() {
        if std::env::var_os("OINK_UINPUT_SELFTEST").is_none() {
            return;
        }
        let mut injector = Injector::new(Rect::new(0.0, 0.0, 2160.0, 1440.0)).expect("uinput devices");
        injector.move_to(Point::new(120.0, 120.0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        injector.move_to(Point::new(1500.0, 850.0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        injector.button(evdev::KeyCode::BTN_LEFT.0, true).unwrap();
        injector.button(evdev::KeyCode::BTN_LEFT.0, false).unwrap();
        injector.key(evdev::KeyCode::KEY_A.0, true, false).unwrap();
        injector.key(evdev::KeyCode::KEY_A.0, false, false).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        println!("uinput probe complete");
    }
}
