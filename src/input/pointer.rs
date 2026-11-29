use std::fs::OpenOptions;

use anyhow::{Context, Result};
use input_linux::{
    AbsoluteAxis, AbsoluteInfo, AbsoluteInfoSetup, EventKind, InputId, Key, RelativeAxis,
    UInputHandle,
};

/// The axis range the device reports; positions are scaled into it from the screen's size, so the
/// device never has to be recreated when the screen changes size.
pub const AXIS_MAX: i32 = 32767;

/// Virtual absolute mouse backed by uinput: left, middle and right buttons and both wheels.
/// With absolute axes and mouse buttons but no touch or pen bits, libinput treats it as an
/// absolute pointer, the way it does a VM's tablet device.
pub struct VirtualPointer {
    handle: UInputHandle<std::fs::File>,
    buttons: u8,
}

/// RFB button-mask bits, in order: left, middle, right, wheel up, down, left, right.
const BUTTONS: [(u8, u16); 3] = [(0, BTN_LEFT), (1, BTN_MIDDLE), (2, BTN_RIGHT)];
const WHEEL: [(u8, u16, i32); 4] = [
    (3, REL_WHEEL, 1),
    (4, REL_WHEEL, -1),
    (5, REL_HWHEEL, -1),
    (6, REL_HWHEEL, 1),
];

impl VirtualPointer {
    pub fn new() -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uinput")
            .context("Cannot open /dev/uinput")?;
        let handle = UInputHandle::new(file);
        handle
            .set_evbit(EventKind::Absolute)
            .context("set EV_ABS")?;
        handle
            .set_evbit(EventKind::Relative)
            .context("set EV_REL")?;
        handle.set_evbit(EventKind::Key).context("set EV_KEY")?;
        for key in [Key::ButtonLeft, Key::ButtonMiddle, Key::ButtonRight] {
            handle.set_keybit(key).context("set button bit")?;
        }
        handle.set_absbit(AbsoluteAxis::X).context("set ABS_X")?;
        handle.set_absbit(AbsoluteAxis::Y).context("set ABS_Y")?;
        handle
            .set_relbit(RelativeAxis::Wheel)
            .context("set REL_WHEEL")?;
        handle
            .set_relbit(RelativeAxis::HorizontalWheel)
            .context("set REL_HWHEEL")?;

        let info = AbsoluteInfo {
            value: 0,
            minimum: 0,
            maximum: AXIS_MAX,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        };
        let abs = [
            AbsoluteInfoSetup {
                axis: AbsoluteAxis::X,
                info,
            },
            AbsoluteInfoSetup {
                axis: AbsoluteAxis::Y,
                info,
            },
        ];
        let id = InputId {
            bustype: 0x06, // BUS_VIRTUAL
            vendor: 0x1234,
            product: 0x567a,
            version: 1,
        };
        handle
            .create(&id, b"drmvnc-pointer", 0, &abs)
            .context("create uinput pointer device")?;
        tracing::info!("Created virtual pointer");
        std::thread::sleep(std::time::Duration::from_millis(100));
        Ok(Self { handle, buttons: 0 })
    }

    /// Process a VNC PointerEvent on a screen of `width` by `height` pixels.
    pub fn handle_pointer(
        &mut self,
        button_mask: u8,
        x: u16,
        y: u16,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let events = pointer_events(self.buttons, button_mask, x, y, width, height);
        self.buttons = button_mask;
        self.handle.write(&events).context("write pointer events")?;
        Ok(())
    }
}

impl Drop for VirtualPointer {
    fn drop(&mut self) {
        if let Err(e) = self.handle.dev_destroy() {
            tracing::warn!("Failed to destroy pointer device: {e}");
        }
    }
}

/// Scale a pixel position on an axis of `size` pixels into the device's range.
pub fn scale(pos: u16, size: u32) -> i32 {
    if size <= 1 {
        return 0;
    }
    let pos = u32::from(pos).min(size - 1);
    (pos as u64 * AXIS_MAX as u64 / (size as u64 - 1)) as i32
}

/// The events for one RFB pointer message: the move, buttons that changed, and a wheel step for
/// each wheel bit newly pressed (clients send each step as a press and a release).
fn pointer_events(
    old: u8,
    new: u8,
    x: u16,
    y: u16,
    width: u32,
    height: u32,
) -> Vec<input_linux::sys::input_event> {
    let mut events = vec![
        make_event(EV_ABS, ABS_X, scale(x, width)),
        make_event(EV_ABS, ABS_Y, scale(y, height)),
    ];
    for (bit, code) in BUTTONS {
        let was = old & (1 << bit) != 0;
        let is = new & (1 << bit) != 0;
        if was != is {
            events.push(make_event(EV_KEY, code, i32::from(is)));
        }
    }
    for (bit, code, value) in WHEEL {
        if new & (1 << bit) != 0 && old & (1 << bit) == 0 {
            events.push(make_event(EV_REL, code, value));
        }
    }
    events.push(make_event(EV_SYN, SYN_REPORT, 0));
    events
}

const EV_SYN: u16 = input_linux::sys::EV_SYN as u16;
const EV_KEY: u16 = input_linux::sys::EV_KEY as u16;
const EV_REL: u16 = input_linux::sys::EV_REL as u16;
const EV_ABS: u16 = input_linux::sys::EV_ABS as u16;
const SYN_REPORT: u16 = input_linux::sys::SYN_REPORT as u16;
const ABS_X: u16 = input_linux::sys::ABS_X as u16;
const ABS_Y: u16 = input_linux::sys::ABS_Y as u16;
const REL_WHEEL: u16 = input_linux::sys::REL_WHEEL as u16;
const REL_HWHEEL: u16 = input_linux::sys::REL_HWHEEL as u16;
const BTN_LEFT: u16 = input_linux::sys::BTN_LEFT as u16;
const BTN_MIDDLE: u16 = input_linux::sys::BTN_MIDDLE as u16;
const BTN_RIGHT: u16 = input_linux::sys::BTN_RIGHT as u16;

fn make_event(type_: u16, code: u16, value: i32) -> input_linux::sys::input_event {
    let mut ev: input_linux::sys::input_event = unsafe { std::mem::zeroed() };
    ev.type_ = type_;
    ev.code = code;
    ev.value = value;
    ev
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(events: &[input_linux::sys::input_event]) -> Vec<(u16, u16, i32)> {
        events.iter().map(|e| (e.type_, e.code, e.value)).collect()
    }

    #[test]
    fn corners_reach_both_ends_of_the_axis() {
        assert_eq!(scale(0, 1920), 0);
        assert_eq!(scale(1919, 1920), AXIS_MAX);
        assert_eq!(scale(5000, 1920), AXIS_MAX);
        assert_eq!(scale(3, 1), 0);
    }

    #[test]
    fn a_move_alone_sends_no_buttons() {
        let ev = codes(&pointer_events(0, 0, 0, 0, 100, 100));
        assert_eq!(
            ev,
            vec![
                (EV_ABS, ABS_X, 0),
                (EV_ABS, ABS_Y, 0),
                (EV_SYN, SYN_REPORT, 0)
            ]
        );
    }

    #[test]
    fn right_button_press_and_release() {
        let down = codes(&pointer_events(0, 0b100, 0, 0, 100, 100));
        assert!(down.contains(&(EV_KEY, BTN_RIGHT, 1)));
        let up = codes(&pointer_events(0b100, 0, 0, 0, 100, 100));
        assert!(up.contains(&(EV_KEY, BTN_RIGHT, 0)));
    }

    #[test]
    fn wheel_steps_once_per_press_not_on_release() {
        let press = codes(&pointer_events(0, 0b1000, 0, 0, 100, 100));
        assert!(press.contains(&(EV_REL, REL_WHEEL, 1)));
        let release = codes(&pointer_events(0b1000, 0, 0, 0, 100, 100));
        assert!(!release.iter().any(|e| e.0 == EV_REL));
        let down = codes(&pointer_events(0, 0b1_0000, 0, 0, 100, 100));
        assert!(down.contains(&(EV_REL, REL_WHEEL, -1)));
    }

    #[test]
    fn held_left_button_is_not_repeated() {
        let ev = codes(&pointer_events(1, 1, 5, 5, 100, 100));
        assert!(!ev.iter().any(|e| e.0 == EV_KEY));
    }
}
