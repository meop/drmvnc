use std::fs::OpenOptions;

use anyhow::{Context, Result};
use input_linux::{EventKind, InputId, Key, UInputHandle};

/// Virtual keyboard backed by uinput.
pub struct VirtualKeyboard {
    handle: UInputHandle<std::fs::File>,
}

impl VirtualKeyboard {
    pub fn new() -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uinput")
            .context("Cannot open /dev/uinput")?;

        let handle = UInputHandle::new(file);

        handle.set_evbit(EventKind::Key).context("set EV_KEY")?;

        // Every key the map can produce, so the kernel never drops one it was not told about.
        for code in 1..=MAX_KEY {
            if let Ok(key) = Key::from_code(code) {
                handle.set_keybit(key).context("set key bit")?;
            }
        }

        let id = InputId {
            bustype: 0x06, // BUS_VIRTUAL
            vendor: 0x1234,
            product: 0x5679,
            version: 1,
        };

        handle
            .create(&id, b"drmvnc-keyboard", 0, &[])
            .context("create uinput keyboard device")?;

        tracing::info!("Created virtual keyboard");

        std::thread::sleep(std::time::Duration::from_millis(100));

        Ok(Self { handle })
    }

    /// Tap Shift, which wakes a blanked screen and types nothing.
    pub fn wake(&self) -> Result<()> {
        let shift = Key::LeftShift as u16;
        let events = [
            make_event(EV_KEY, shift, 1),
            make_event(EV_SYN, SYN_REPORT, 0),
            make_event(EV_KEY, shift, 0),
            make_event(EV_SYN, SYN_REPORT, 0),
        ];
        self.handle.write(&events).context("write wake events")?;
        Ok(())
    }

    /// Process a VNC KeyEvent.
    pub fn handle_key(&self, down: bool, keysym: u32) -> Result<()> {
        let Some(code) = keysym_to_linux_key(keysym) else {
            tracing::info!("Unmapped keysym 0x{keysym:04x}, ignored");
            return Ok(());
        };

        let events = [
            make_event(EV_KEY, code, if down { 1 } else { 0 }),
            make_event(EV_SYN, SYN_REPORT, 0),
        ];
        self.handle.write(&events).context("write key events")?;
        Ok(())
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        if let Err(e) = self.handle.dev_destroy() {
            tracing::warn!("Failed to destroy keyboard device: {e}");
        }
    }
}

const EV_SYN: u16 = input_linux::sys::EV_SYN as u16;
const EV_KEY: u16 = input_linux::sys::EV_KEY as u16;
const SYN_REPORT: u16 = input_linux::sys::SYN_REPORT as u16;

fn make_event(type_: u16, code: u16, value: i32) -> input_linux::sys::input_event {
    let mut ev: input_linux::sys::input_event = unsafe { std::mem::zeroed() };
    ev.type_ = type_;
    ev.code = code;
    ev.value = value;
    ev
}

/// The highest key code the map produces (KEY_MICMUTE is 248); all below are registered.
const MAX_KEY: u16 = 255;

/// Map X11 keysym to Linux KEY_* code.
fn keysym_to_linux_key(keysym: u32) -> Option<u16> {
    use input_linux::sys::*;

    let code: i32 = match keysym {
        // TTY function keys
        0xff08 => KEY_BACKSPACE,
        0xff09 => KEY_TAB,
        0xff0d => KEY_ENTER,
        0xff1b => KEY_ESC,
        0xffff => KEY_DELETE,

        // Cursor control
        0xff50 => KEY_HOME,
        0xff51 => KEY_LEFT,
        0xff52 => KEY_UP,
        0xff53 => KEY_RIGHT,
        0xff54 => KEY_DOWN,
        0xff55 => KEY_PAGEUP,
        0xff56 => KEY_PAGEDOWN,
        0xff57 => KEY_END,
        0xff63 => KEY_INSERT,

        // Function keys
        0xffbe => KEY_F1,
        0xffbf => KEY_F2,
        0xffc0 => KEY_F3,
        0xffc1 => KEY_F4,
        0xffc2 => KEY_F5,
        0xffc3 => KEY_F6,
        0xffc4 => KEY_F7,
        0xffc5 => KEY_F8,
        0xffc6 => KEY_F9,
        0xffc7 => KEY_F10,
        0xffc8 => KEY_F11,
        0xffc9 => KEY_F12,
        0xffca => KEY_F13,
        0xffcb => KEY_F14,
        0xffcc => KEY_F15,
        0xffcd => KEY_F16,
        0xffce => KEY_F17,
        0xffcf => KEY_F18,
        0xffd0 => KEY_F19,
        0xffd1 => KEY_F20,

        // Modifier keys
        0xffe1 => KEY_LEFTSHIFT,
        0xffe2 => KEY_RIGHTSHIFT,
        0xffe3 => KEY_LEFTCTRL,
        0xffe4 => KEY_RIGHTCTRL,
        0xffe5 => KEY_CAPSLOCK,
        0xffe9 => KEY_LEFTALT,
        0xffea => KEY_RIGHTALT,
        0xffe7 => KEY_LEFTMETA,  // Meta_L
        0xffe8 => KEY_RIGHTMETA, // Meta_R
        0xffeb => KEY_LEFTMETA,  // Super_L
        0xffec => KEY_RIGHTMETA, // Super_R
        0xfe03 => KEY_RIGHTALT,  // ISO_Level3_Shift (AltGr)
        0xff7e => KEY_RIGHTALT,  // Mode_switch
        0xff67 => KEY_COMPOSE,   // Menu
        0xff13 => KEY_PAUSE,
        0xff15 => KEY_SYSRQ,

        // Keypad
        0xffb0 => KEY_KP0,
        0xffb1 => KEY_KP1,
        0xffb2 => KEY_KP2,
        0xffb3 => KEY_KP3,
        0xffb4 => KEY_KP4,
        0xffb5 => KEY_KP5,
        0xffb6 => KEY_KP6,
        0xffb7 => KEY_KP7,
        0xffb8 => KEY_KP8,
        0xffb9 => KEY_KP9,
        0xff8d => KEY_KPENTER,
        0xffaf => KEY_KPSLASH,
        0xffaa => KEY_KPASTERISK,
        0xffad => KEY_KPMINUS,
        0xffab => KEY_KPPLUS,
        0xffae => KEY_KPDOT,
        0xffbd => KEY_KPEQUAL,
        // Keypad with Num Lock off
        0xff95 => KEY_KP7,   // KP_Home
        0xff96 => KEY_KP4,   // KP_Left
        0xff97 => KEY_KP8,   // KP_Up
        0xff98 => KEY_KP6,   // KP_Right
        0xff99 => KEY_KP2,   // KP_Down
        0xff9a => KEY_KP9,   // KP_Page_Up
        0xff9b => KEY_KP3,   // KP_Page_Down
        0xff9c => KEY_KP1,   // KP_End
        0xff9d => KEY_KP5,   // KP_Begin
        0xff9e => KEY_KP0,   // KP_Insert
        0xff9f => KEY_KPDOT, // KP_Delete

        // Misc
        0xff14 => KEY_SCROLLLOCK,
        0xff7f => KEY_NUMLOCK,
        0xff61 => KEY_SYSRQ,

        // Space
        0x0020 => KEY_SPACE,

        // Numbers 0-9
        0x0030 => KEY_0,
        0x0031 => KEY_1,
        0x0032 => KEY_2,
        0x0033 => KEY_3,
        0x0034 => KEY_4,
        0x0035 => KEY_5,
        0x0036 => KEY_6,
        0x0037 => KEY_7,
        0x0038 => KEY_8,
        0x0039 => KEY_9,

        // Lowercase letters
        0x0061 => KEY_A,
        0x0062 => KEY_B,
        0x0063 => KEY_C,
        0x0064 => KEY_D,
        0x0065 => KEY_E,
        0x0066 => KEY_F,
        0x0067 => KEY_G,
        0x0068 => KEY_H,
        0x0069 => KEY_I,
        0x006a => KEY_J,
        0x006b => KEY_K,
        0x006c => KEY_L,
        0x006d => KEY_M,
        0x006e => KEY_N,
        0x006f => KEY_O,
        0x0070 => KEY_P,
        0x0071 => KEY_Q,
        0x0072 => KEY_R,
        0x0073 => KEY_S,
        0x0074 => KEY_T,
        0x0075 => KEY_U,
        0x0076 => KEY_V,
        0x0077 => KEY_W,
        0x0078 => KEY_X,
        0x0079 => KEY_Y,
        0x007a => KEY_Z,

        // Uppercase letters (same key codes, shift is separate)
        0x0041 => KEY_A,
        0x0042 => KEY_B,
        0x0043 => KEY_C,
        0x0044 => KEY_D,
        0x0045 => KEY_E,
        0x0046 => KEY_F,
        0x0047 => KEY_G,
        0x0048 => KEY_H,
        0x0049 => KEY_I,
        0x004a => KEY_J,
        0x004b => KEY_K,
        0x004c => KEY_L,
        0x004d => KEY_M,
        0x004e => KEY_N,
        0x004f => KEY_O,
        0x0050 => KEY_P,
        0x0051 => KEY_Q,
        0x0052 => KEY_R,
        0x0053 => KEY_S,
        0x0054 => KEY_T,
        0x0055 => KEY_U,
        0x0056 => KEY_V,
        0x0057 => KEY_W,
        0x0058 => KEY_X,
        0x0059 => KEY_Y,
        0x005a => KEY_Z,

        // Symbols (mapped to their unshifted key)
        0x0021 => KEY_1,          // !
        0x0040 => KEY_2,          // @
        0x0023 => KEY_3,          // #
        0x0024 => KEY_4,          // $
        0x0025 => KEY_5,          // %
        0x005e => KEY_6,          // ^
        0x0026 => KEY_7,          // &
        0x002a => KEY_8,          // *
        0x0028 => KEY_9,          // (
        0x0029 => KEY_0,          // )
        0x002d => KEY_MINUS,      // -
        0x005f => KEY_MINUS,      // _
        0x003d => KEY_EQUAL,      // =
        0x002b => KEY_EQUAL,      // +
        0x005b => KEY_LEFTBRACE,  // [
        0x007b => KEY_LEFTBRACE,  // {
        0x005d => KEY_RIGHTBRACE, // ]
        0x007d => KEY_RIGHTBRACE, // }
        0x005c => KEY_BACKSLASH,  // backslash
        0x007c => KEY_BACKSLASH,  // |
        0x003b => KEY_SEMICOLON,  // ;
        0x003a => KEY_SEMICOLON,  // :
        0x0027 => KEY_APOSTROPHE, // '
        0x0022 => KEY_APOSTROPHE, // "
        0x0060 => KEY_GRAVE,      // `
        0x007e => KEY_GRAVE,      // ~
        0x002c => KEY_COMMA,      // ,
        0x003c => KEY_COMMA,      // <
        0x002e => KEY_DOT,        // .
        0x003e => KEY_DOT,        // >
        0x002f => KEY_SLASH,      // /
        0x003f => KEY_SLASH,      // ?

        // Editing and misc
        0xff20 => KEY_COMPOSE, // Multi_key
        0xff65 => KEY_UNDO,
        0xff66 => KEY_REDO,
        0xff68 => KEY_FIND,
        0xff69 => KEY_CANCEL,
        0xff6a => KEY_HELP,
        0xffac => KEY_KPCOMMA, // KP_Separator
        0xff80 => KEY_SPACE,   // KP_Space
        0xff89 => KEY_TAB,     // KP_Tab

        // Japanese and Korean keyboards
        0xff22 => KEY_MUHENKAN,
        0xff23 => KEY_HENKAN,
        0xff27 => KEY_KATAKANAHIRAGANA,
        0xff2a => KEY_ZENKAKUHANKAKU,
        0xff31 => KEY_HANGEUL,
        0xff34 => KEY_HANJA,
        0x00a5 => KEY_YEN,

        // Media, browser and power keys (XF86 keysyms)
        0x1008ff02 => KEY_BRIGHTNESSUP,
        0x1008ff03 => KEY_BRIGHTNESSDOWN,
        0x1008ff11 => KEY_VOLUMEDOWN,
        0x1008ff12 => KEY_MUTE,
        0x1008ff13 => KEY_VOLUMEUP,
        0x1008ff14 => KEY_PLAYPAUSE,
        0x1008ff15 => KEY_STOPCD,
        0x1008ff16 => KEY_PREVIOUSSONG,
        0x1008ff17 => KEY_NEXTSONG,
        0x1008ff18 => KEY_HOMEPAGE,
        0x1008ff19 => KEY_MAIL,
        0x1008ff1b => KEY_SEARCH,
        0x1008ff1d => KEY_CALC,
        0x1008ff26 => KEY_BACK,
        0x1008ff27 => KEY_FORWARD,
        0x1008ff29 => KEY_REFRESH,
        0x1008ff2a => KEY_POWER,
        0x1008ff2b => KEY_WAKEUP,
        0x1008ff2c => KEY_EJECTCD,
        0x1008ff2f => KEY_SLEEP,
        0x1008ff30 => KEY_BOOKMARKS,
        0x1008ff31 => KEY_PAUSECD,
        0x1008ff33 => KEY_COMPUTER,
        0x1008ff5d => KEY_FILE,
        0x1008ffb2 => KEY_MICMUTE,

        _ => return None,
    };

    Some(code as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Arrows and modifiers were mapped but missing from the device's key list, so the kernel
    /// dropped them: every keysym the map knows must land on a registered code.
    #[test]
    fn every_mapped_key_is_registered() {
        for keysym in (0x20..=0xff)
            .chain(0xfe00..=0xffff)
            .chain(0x1008ff00..=0x1008ffff)
        {
            if let Some(code) = keysym_to_linux_key(keysym) {
                assert!(
                    (1..=MAX_KEY).contains(&code) && Key::from_code(code).is_ok(),
                    "keysym 0x{keysym:04x} maps to unregistered code {code}"
                );
            }
        }
    }

    /// Every key of a standard US tenkeyless keyboard (87 keys), by the keysym a client sends.
    #[test]
    fn every_tenkeyless_key_maps() {
        let mut keysyms: Vec<u32> = vec![
            0xff1b, // Escape
            0xff61, // Print
            0xff14, // Scroll_Lock
            0xff13, // Pause
            0xff08, // BackSpace
            0xff09, // Tab
            0xffe5, // Caps_Lock
            0xff0d, // Return
            0xffe1, 0xffe2, // Shift L/R
            0xffe3, 0xffe4, // Control L/R
            0xffe9, 0xffea, // Alt L/R
            0xffeb, 0xffec, // Super L/R
            0xff67, // Menu
            0x0020, // space
            0xff63, 0xff50, 0xff55, // Insert, Home, Page_Up
            0xffff, 0xff57, 0xff56, // Delete, End, Page_Down
            0xff51, 0xff52, 0xff53, 0xff54, // arrows
        ];
        keysyms.extend(0xffbe..=0xffc9); // F1-F12
        keysyms.extend(0x30..=0x39); // digits
        keysyms.extend(0x61..=0x7a); // letters
        keysyms.extend(b"`-=[]\\;',./".iter().map(|&c| u32::from(c)));
        assert_eq!(keysyms.len(), 87);
        for keysym in keysyms {
            assert!(
                keysym_to_linux_key(keysym).is_some(),
                "0x{keysym:04x} unmapped"
            );
        }
    }

    #[test]
    fn arrows_and_modifiers_map() {
        use input_linux::sys::*;
        for (keysym, code) in [
            (0xff51, KEY_LEFT),
            (0xff52, KEY_UP),
            (0xff53, KEY_RIGHT),
            (0xff54, KEY_DOWN),
            (0xffe3, KEY_LEFTCTRL),
            (0xffe9, KEY_LEFTALT),
            (0xffe7, KEY_LEFTMETA),
            (0xffeb, KEY_LEFTMETA),
        ] {
            assert_eq!(
                keysym_to_linux_key(keysym),
                Some(code as u16),
                "0x{keysym:04x}"
            );
        }
    }
}
