//! Invisible, bidirectional and mixed-script characters (ING-081, SEC-013).

use serde::{Deserialize, Serialize};

/// Why a character or identifier was flagged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnicodeKind {
    /// Bidirectional control (U+202A–U+202E, U+2066–U+2069, U+200E, U+200F, U+061C).
    Bidi,
    /// Zero-width character (U+200B–U+200D, U+2060, U+FEFF after the start).
    ZeroWidth,
    /// Tag character (U+E0000–U+E007F).
    Tag,
    /// Other invisible or filler characters (soft hyphen, invisible operators, Hangul fillers, and others).
    Invisible,
    /// An identifier mixing Latin, Cyrillic or Greek letters, the usual homoglyph attack.
    MixedScript,
}

impl UnicodeKind {
    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            UnicodeKind::Bidi => "bidi",
            UnicodeKind::ZeroWidth => "zero-width",
            UnicodeKind::Tag => "tag",
            UnicodeKind::Invisible => "invisible",
            UnicodeKind::MixedScript => "mixed-script",
        }
    }
}

/// The hazard class of a single character at `offset` (byte offset in the text), if any.
pub fn hazard(c: char, offset: usize) -> Option<UnicodeKind> {
    match c as u32 {
        0x202A..=0x202E | 0x2066..=0x2069 | 0x200E | 0x200F | 0x061C => Some(UnicodeKind::Bidi),
        0x200B..=0x200D | 0x2060 => Some(UnicodeKind::ZeroWidth),
        0xFEFF if offset > 0 => Some(UnicodeKind::ZeroWidth),
        0xE0000..=0xE007F => Some(UnicodeKind::Tag),
        0x00AD
        | 0x034F
        | 0x115F
        | 0x1160
        | 0x17B4
        | 0x17B5
        | 0x180B..=0x180F
        | 0x2061..=0x2064
        | 0x206A..=0x206F
        | 0x3164
        | 0xFFA0
        | 0xFE00..=0xFE0F
        | 0x1D173..=0x1D17A
        // Format controls that render with no glyph (BP-49 adaptive search, C-06): interlinear
        // annotation, Egyptian hieroglyph format controls and shorthand format controls.
        | 0xFFF9..=0xFFFB
        | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3
        | 0xE0100..=0xE01EF => Some(UnicodeKind::Invisible),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Cyrillic,
    Greek,
}

fn script(c: char) -> Option<Script> {
    match c as u32 {
        0x41..=0x5A
        | 0x61..=0x7A
        | 0xC0..=0x24F
        | 0x1E00..=0x1EFF
        | 0x2C60..=0x2C7F
        | 0xA720..=0xA7FF
        | 0xFF21..=0xFF3A
        | 0xFF41..=0xFF5A => Some(Script::Latin),
        0x400..=0x52F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => Some(Script::Cyrillic),
        0x370..=0x3FF | 0x1F00..=0x1FFF => Some(Script::Greek),
        _ => None,
    }
}

/// Whether an identifier mixes Latin, Cyrillic and Greek letters. Returns the first letter whose script
/// differs from the identifier's first scripted letter.
pub fn mixed_script(ident: &str) -> Option<(usize, char)> {
    let mut first = None;
    for (i, c) in ident.char_indices() {
        if let Some(s) = script(c) {
            match first {
                None => first = Some(s),
                Some(f) if f != s => return Some((i, c)),
                _ => {}
            }
        }
    }
    None
}

/// How a hazardous character is shown in tool output: `⟦U+202E⟧`.
pub fn visible(c: char) -> String {
    format!("\u{27E6}U+{:04X}\u{27E7}", c as u32)
}

#[cfg(test)]
mod bp49_tests {
    use super::*;

    #[test]
    fn glyphless_format_controls_found_by_the_adaptive_search_are_hazards() {
        for c in [0x180F, 0xFFF9, 0xFFFA, 0xFFFB, 0x13430, 0x1343F, 0x1BCA0, 0x1BCA3] {
            let ch = char::from_u32(c).unwrap();
            assert_eq!(hazard(ch, 1), Some(UnicodeKind::Invisible), "U+{c:04X}");
        }
        assert_eq!(hazard('a', 1), None);
    }
}
