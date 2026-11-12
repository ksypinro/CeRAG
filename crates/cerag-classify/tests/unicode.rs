//! Unicode hazards are flagged and rendered visibly (C-06, ING-081, SEC-013).
//!
//! Fixtures are built from escapes so this file itself contains no hazardous characters.

use cerag_classify::class::{self, ClassSet};
use cerag_classify::{ContentView, RenderOptions, UnicodeKind, scan};

fn kinds(text: &str) -> Vec<(UnicodeKind, u32, u32)> {
    scan(text.as_bytes())
        .unicode
        .iter()
        .map(|f| (f.kind, f.line, f.codepoint))
        .collect()
}

#[test]
fn all_unicode_fixtures_are_flagged() {
    let cases: Vec<(&str, String, UnicodeKind, u32)> = vec![
        // Trojan Source (CVE-2021-42574): an early return hidden inside a comment.
        (
            "bidi override",
            "if access_level != \"user\u{202E} \u{2066}// Check if admin\u{2069} \u{2066}\" {\n".into(),
            UnicodeKind::Bidi,
            0x202E,
        ),
        (
            "bidi isolate",
            "x = 1 \u{2067}y\u{2069}\n".into(),
            UnicodeKind::Bidi,
            0x2067,
        ),
        (
            "right-to-left mark",
            "s = \"a\u{200F}b\"\n".into(),
            UnicodeKind::Bidi,
            0x200F,
        ),
        (
            "zero-width space in identifier",
            "let is\u{200B}Admin = false;\n".into(),
            UnicodeKind::ZeroWidth,
            0x200B,
        ),
        (
            "zero-width joiner",
            "a\u{200D}b\n".into(),
            UnicodeKind::ZeroWidth,
            0x200D,
        ),
        (
            "word joiner",
            "a\u{2060}b\n".into(),
            UnicodeKind::ZeroWidth,
            0x2060,
        ),
        (
            "mid-file BOM",
            "line one\n\u{FEFF}line two\n".into(),
            UnicodeKind::ZeroWidth,
            0xFEFF,
        ),
        (
            "tag characters (ASCII smuggling)",
            "// ok\u{E0049}\u{E0047}\u{E004E}\n".into(),
            UnicodeKind::Tag,
            0xE0049,
        ),
        (
            "Hangul filler",
            "var \u{3164} = 1;\n".into(),
            UnicodeKind::Invisible,
            0x3164,
        ),
        (
            "invisible separator",
            "a\u{2063}b\n".into(),
            UnicodeKind::Invisible,
            0x2063,
        ),
        (
            "Cyrillic a in a Latin identifier",
            "def check_p\u{0430}ssword(): pass\n".into(),
            UnicodeKind::MixedScript,
            0x0430,
        ),
        (
            "Greek omicron in a Latin identifier",
            "int c\u{03BF}unt = 0;\n".into(),
            UnicodeKind::MixedScript,
            0x03BF,
        ),
    ];
    for (name, text, kind, cp) in &cases {
        let found = kinds(text);
        assert!(
            found.iter().any(|(k, _, c)| k == kind && c == cp),
            "{name}: {found:?}"
        );
        let r = scan(text.as_bytes());
        let out = ContentView::new(text, &r, ClassSet(class::UNICODE_HAZARD))
            .unwrap()
            .render(&RenderOptions::default());
        if *kind != UnicodeKind::MixedScript {
            assert!(
                out.contains(&format!("\u{27E6}U+{cp:04X}\u{27E7}")),
                "{name}: not visible in {out}"
            );
            assert!(
                !out.contains(char::from_u32(*cp).unwrap()),
                "{name}: raw character survived"
            );
        }
    }
}

#[test]
fn ordinary_text_is_not_flagged() {
    for text in [
        "\u{FEFF}fn main() {}\n",                                   // a leading BOM is normal
        "// \u{3053}\u{3093}\u{306B}\u{3061}\u{306F} world\n",      // Japanese comment
        "# \u{041F}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442} API\n", // Russian word next to a Latin one
        "let caf\u{00E9} = \"na\u{00EF}ve\";\n",                    // Latin with accents
        "const \u{03C0} = 3.14159; // Greek alone\n",
    ] {
        assert!(kinds(text).is_empty(), "{text:?}: {:?}", kinds(text));
    }
}

#[test]
fn positions_are_recorded() {
    let r = scan("a\nbb\u{202E}c\n".as_bytes());
    let f = &r.unicode[0];
    assert_eq!((f.line, f.col, f.offset), (2, 3, 4));
    assert_eq!(r.unicode_total, 1);
}
