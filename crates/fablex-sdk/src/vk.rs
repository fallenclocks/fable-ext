//! Win32 virtual-key codes, for [`InputFrame`](crate::InputFrame) and window hotkeys.
//!
//! Letters and digits are their ASCII codes: `u16::from(b'W')`, `u16::from(b'1')`.

/// Backspace.
pub const BACK: u16 = 0x08;
/// Tab.
pub const TAB: u16 = 0x09;
/// Enter.
pub const RETURN: u16 = 0x0D;
/// Shift (either).
pub const SHIFT: u16 = 0x10;
/// Ctrl (either).
pub const CONTROL: u16 = 0x11;
/// Alt (either).
pub const MENU: u16 = 0x12;
/// Pause.
pub const PAUSE: u16 = 0x13;
/// Escape.
pub const ESCAPE: u16 = 0x1B;
/// Space.
pub const SPACE: u16 = 0x20;
/// Page Up.
pub const PRIOR: u16 = 0x21;
/// Page Down.
pub const NEXT: u16 = 0x22;
/// End.
pub const END: u16 = 0x23;
/// Home.
pub const HOME: u16 = 0x24;
/// Left arrow.
pub const LEFT: u16 = 0x25;
/// Up arrow.
pub const UP: u16 = 0x26;
/// Right arrow.
pub const RIGHT: u16 = 0x27;
/// Down arrow.
pub const DOWN: u16 = 0x28;
/// Insert.
pub const INSERT: u16 = 0x2D;
/// Delete.
pub const DELETE: u16 = 0x2E;
/// Left Windows key.
pub const LWIN: u16 = 0x5B;
/// Right Windows key.
pub const RWIN: u16 = 0x5C;
/// Numpad 0 (Numpad 1-9 follow).
pub const NUMPAD0: u16 = 0x60;
/// F1 (F2-F24 follow).
pub const F1: u16 = 0x70;
/// Scroll Lock.
pub const SCROLL: u16 = 0x91;
/// Left Shift.
pub const LSHIFT: u16 = 0xA0;
/// Right Shift.
pub const RSHIFT: u16 = 0xA1;
/// Left Ctrl.
pub const LCONTROL: u16 = 0xA2;
/// Right Ctrl.
pub const RCONTROL: u16 = 0xA3;
/// Left Alt.
pub const LMENU: u16 = 0xA4;
/// Right Alt.
pub const RMENU: u16 = 0xA5;
/// `;:` on US layouts.
pub const OEM_1: u16 = 0xBA;
/// `=+`.
pub const OEM_PLUS: u16 = 0xBB;
/// `,<`.
pub const OEM_COMMA: u16 = 0xBC;
/// `-_`.
pub const OEM_MINUS: u16 = 0xBD;
/// `.>`.
pub const OEM_PERIOD: u16 = 0xBE;
/// `/?` on US layouts.
pub const OEM_2: u16 = 0xBF;
/// `` `~ `` on US layouts (the key left of `1`).
pub const OEM_3: u16 = 0xC0;
/// `[{` on US layouts.
pub const OEM_4: u16 = 0xDB;
/// `\|` on US layouts.
pub const OEM_5: u16 = 0xDC;
/// `]}` on US layouts.
pub const OEM_6: u16 = 0xDD;
/// `'"` on US layouts.
pub const OEM_7: u16 = 0xDE;
/// The extra `<>` / `\|` key on ISO keyboards.
pub const OEM_102: u16 = 0xE2;
