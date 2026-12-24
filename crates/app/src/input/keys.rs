//! Tabelle di conversione dei tasti. Compilate ovunque, così le prove girano su ogni sistema.

use eframe::egui::{Key, Modifiers};

/// (codice, esteso): codice di scansione PC set 1.
pub type Scan = (u16, bool);

pub const CTRL: Scan = (0x1D, false);
pub const SHIFT: Scan = (0x2A, false);
pub const ALT: Scan = (0x38, false);

/// Tasto della finestra (egui) -> codice di scansione.
pub fn from_egui(key: Key) -> Option<Scan> {
    use Key::*;
    let normal = |c| Some((c, false));
    let ext = |c| Some((c, true));
    match key {
        Escape => normal(0x01),
        Num1 => normal(0x02),
        Num2 => normal(0x03),
        Num3 => normal(0x04),
        Num4 => normal(0x05),
        Num5 => normal(0x06),
        Num6 => normal(0x07),
        Num7 => normal(0x08),
        Num8 => normal(0x09),
        Num9 => normal(0x0A),
        Num0 => normal(0x0B),
        Minus => normal(0x0C),
        Equals | Plus => normal(0x0D),
        Backspace => normal(0x0E),
        Tab => normal(0x0F),
        Q => normal(0x10),
        W => normal(0x11),
        E => normal(0x12),
        R => normal(0x13),
        T => normal(0x14),
        Y => normal(0x15),
        U => normal(0x16),
        I => normal(0x17),
        O => normal(0x18),
        P => normal(0x19),
        OpenBracket => normal(0x1A),
        CloseBracket => normal(0x1B),
        Enter => normal(0x1C),
        A => normal(0x1E),
        S => normal(0x1F),
        D => normal(0x20),
        F => normal(0x21),
        G => normal(0x22),
        H => normal(0x23),
        J => normal(0x24),
        K => normal(0x25),
        L => normal(0x26),
        Semicolon | Colon => normal(0x27),
        Quote => normal(0x28),
        Backtick => normal(0x29),
        Backslash | Pipe => normal(0x2B),
        Z => normal(0x2C),
        X => normal(0x2D),
        C => normal(0x2E),
        V => normal(0x2F),
        B => normal(0x30),
        N => normal(0x31),
        M => normal(0x32),
        Comma => normal(0x33),
        Period => normal(0x34),
        Slash | Questionmark => normal(0x35),
        Space => normal(0x39),
        F1 => normal(0x3B),
        F2 => normal(0x3C),
        F3 => normal(0x3D),
        F4 => normal(0x3E),
        F5 => normal(0x3F),
        F6 => normal(0x40),
        F7 => normal(0x41),
        F8 => normal(0x42),
        F9 => normal(0x43),
        F10 => normal(0x44),
        F11 => normal(0x57),
        F12 => normal(0x58),
        Home => ext(0x47),
        ArrowUp => ext(0x48),
        PageUp => ext(0x49),
        ArrowLeft => ext(0x4B),
        ArrowRight => ext(0x4D),
        End => ext(0x4F),
        ArrowDown => ext(0x50),
        PageDown => ext(0x51),
        Insert => ext(0x52),
        Delete => ext(0x53),
        _ => None,
    }
}

/// Modificatori premuti secondo egui, come codici di scansione.
/// Su Mac il tasto Cmd diventa Ctrl: Cmd+C copia anche sul PC remoto.
pub fn modifiers(m: Modifiers) -> [(Scan, bool); 3] {
    [(CTRL, m.ctrl || m.mac_cmd), (SHIFT, m.shift), (ALT, m.alt)]
}

/// Codice di scansione -> keycode di X11 (evdev + 8).
pub fn to_x11(scan: u16, extended: bool) -> Option<u16> {
    let evdev = if extended {
        match scan {
            0x1C => 96,  // Invio del tastierino
            0x1D => 97,  // Ctrl destro
            0x35 => 98,  // / del tastierino
            0x37 => 99,  // Stamp
            0x38 => 100, // AltGr
            0x47 => 102,
            0x48 => 103,
            0x49 => 104,
            0x4B => 105,
            0x4D => 106,
            0x4F => 107,
            0x50 => 108,
            0x51 => 109,
            0x52 => 110,
            0x53 => 111,
            0x5B => 125, // Super sinistro
            0x5C => 126,
            0x5D => 127, // Menu
            _ => return None,
        }
    } else {
        match scan {
            // Per i tasti base evdev usa gli stessi numeri del set 1
            0x01..=0x58 => scan,
            0x64..=0x6E => scan - 0x64 + 183, // F13-F23
            0x76 => 194,                      // F24
            _ => return None,
        }
    };
    Some(evdev + 8)
}

/// Codice di scansione -> virtual keycode di macOS.
pub fn to_mac(scan: u16, extended: bool) -> Option<u16> {
    if extended {
        return Some(match scan {
            0x1C => 76,
            0x1D => 62,
            0x35 => 75,
            0x38 => 61,
            0x47 => 115,
            0x48 => 126,
            0x49 => 116,
            0x4B => 123,
            0x4D => 124,
            0x4F => 119,
            0x50 => 125,
            0x51 => 121,
            0x52 => 114,
            0x53 => 117,
            0x5B => 55, // Win -> Cmd
            0x5C => 54,
            0x5D => 110,
            _ => return None,
        });
    }
    const BASE: [u16; 0x59] = [
        // 0x00-0x0F
        u16::MAX,
        53,
        18,
        19,
        20,
        21,
        23,
        22,
        26,
        28,
        25,
        29,
        27,
        24,
        51,
        48,
        // 0x10-0x1F
        12,
        13,
        14,
        15,
        17,
        16,
        32,
        34,
        31,
        35,
        33,
        30,
        36,
        59,
        0,
        1,
        // 0x20-0x2F
        2,
        3,
        5,
        4,
        38,
        40,
        37,
        41,
        39,
        50,
        56,
        42,
        6,
        7,
        8,
        9,
        // 0x30-0x3F
        11,
        45,
        46,
        43,
        47,
        44,
        60,
        67,
        58,
        49,
        57,
        122,
        120,
        99,
        118,
        96,
        // 0x40-0x4F
        97,
        98,
        100,
        101,
        109,
        71,
        u16::MAX,
        89,
        91,
        92,
        78,
        86,
        87,
        88,
        69,
        83,
        // 0x50-0x58
        84,
        85,
        82,
        65,
        u16::MAX,
        u16::MAX,
        10,
        103,
        111,
    ];
    BASE.get(scan as usize).copied().filter(|&k| k != u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasti_convertiti() {
        assert_eq!(from_egui(Key::A), Some((0x1E, false)));
        assert_eq!(from_egui(Key::ArrowLeft), Some((0x4B, true)));
        // A, Esc, freccia sinistra, Win
        assert_eq!(to_x11(0x1E, false), Some(38));
        assert_eq!(to_x11(0x01, false), Some(9));
        assert_eq!(to_x11(0x4B, true), Some(113));
        assert_eq!(to_x11(0x5B, true), Some(133));
        assert_eq!(to_mac(0x1E, false), Some(0));
        assert_eq!(to_mac(0x2E, false), Some(8));
        assert_eq!(to_mac(0x4B, true), Some(123));
        assert_eq!(to_mac(0x5B, true), Some(55));
        assert_eq!(to_mac(0x46, false), None);
        // Ogni tasto della finestra deve arrivare su Linux e Mac
        for key in Key::ALL {
            if let Some((scan, ext)) = from_egui(*key) {
                assert!(to_x11(scan, ext).is_some() && to_mac(scan, ext).is_some(), "{key:?}");
            }
        }
    }
}
