//! The reply filter in `bundled/memory/echo.lua`, for every way of splitting
//! a reply into streamed chunks.

use mlua::{Function, Lua, Table};

const ECHO: &str = include_str!("../bundled/memory/echo.lua");

fn filtered(factory: &Function, chunks: &[&str]) -> String {
    let filter: Table = factory.call(()).unwrap();
    let push: Function = filter.get("push").unwrap();
    let flush: Function = filter.get("flush").unwrap();
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&push.call::<String>(*chunk).unwrap());
    }
    out.push_str(&flush.call::<String>(()).unwrap());
    out
}

fn check(cases: &[(&str, &str)]) {
    let lua = Lua::new();
    let factory: Function = lua.load(ECHO).eval().unwrap();
    for (raw, expected) in cases {
        let cuts: Vec<usize> = (0..=raw.len())
            .filter(|at| raw.is_char_boundary(*at))
            .collect();
        for (index, first) in cuts.iter().enumerate() {
            for second in &cuts[index..] {
                let chunks = [&raw[..*first], &raw[*first..*second], &raw[*second..]];
                assert_eq!(&filtered(&factory, &chunks), expected, "chunks {chunks:?}");
            }
        }
        let single: Vec<&str> = cuts.windows(2).map(|pair| &raw[pair[0]..pair[1]]).collect();
        assert_eq!(
            &filtered(&factory, &single),
            expected,
            "one character at a time"
        );
    }
}

#[test]
fn copied_tags_are_removed() {
    check(&[
        (
            "<mem tokens=\"18\" type=\"assistant\">16</mem>\nNo worries.",
            "No worries.",
        ),
        (
            "Hi <mem tokens=\"2.1K\" type=\"tool:bash\">175</mem> there",
            "Hi there",
        ),
        (
            "<mem tokens=\"9\" type=\"block\" range=\"1-4\" depth=\"1\">b3</mem>\nok",
            "ok",
        ),
        (
            "<mem tokens=\"1\" type=\"user\">1</mem>\n<mem tokens=\"2\" type=\"user\">2</mem>\nx",
            "x",
        ),
        (
            "<mem tokens=\"1\" type=\"user\">1</mem>\n    indented",
            "    indented",
        ),
    ]);
}

#[test]
fn broken_copies_are_removed() {
    check(&[
        ("<mem tokens=\"18\" type=\"assistant\">16</men>\nHi", "Hi"),
        ("<men tokens=\"18\" type=\"assistant\">16</men>\nHi", "Hi"),
        ("<MEM tokens=18 type=assistant>16</MEM>\nHi", "Hi"),
        ("<mem tokens=\"18\" type=\"assistant\">16\nHi", "Hi"),
        ("<mem tokens=\"18\" type=\"assistant\">\nHi", "Hi"),
        ("<mem tokens=\"18\" type=\"assistant\"/>\nHi", "Hi"),
        (
            "<mem tokens=\"18\" type=\"assistant\">Hi</mem> you",
            "Hi you",
        ),
        ("Done.\n<mem tokens=\"18\" type=\"ass", "Done.\n"),
        (
            "Done.\n<mem tokens=\"18\" type=\"assistant\">16</me",
            "Done.\n",
        ),
    ]);
}

#[test]
fn ordinary_text_is_unchanged() {
    for text in [
        "a < b and c > d, 1<2",
        "Vec<T>, <div class=\"x\">, </div>, <mem>, </mem>",
        "<mem>16</mem> and <token tokens=\"3\">3</token>",
        "<memory type=\"ddr5\">16</memory>",
        "caf\u{e9} <\u{2014} \u{1f600}",
        "ends with <",
        "ends with <me",
        "ends with <mem ",
        "",
    ] {
        check(&[(text, text)]);
    }
}
