//! Every text of the app has a German entry in `frontend/de.js`, with the same
//! placeholders, and no entry is left over.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;

/// The same in German.
const SAME: &[&str] = &[
    "yt-dlp", "/gui", "Playlist", "SponsorBlock", "Sponsor", "Intro", "Outro", "Proxy", "Name", "Download", "English", "Deutsch",
    "Firefox", "Chrome", "Brave", "Safari", "Edge", "~/Downloads", "~/cookies.txt", "LIVE", "en.*",
];

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

fn unescape(raw: &str) -> String {
    let continued = Regex::new(r"\\\n\s*").unwrap().replace_all(raw, "").into_owned();
    continued.replace("\\\"", "\"").replace("\\n", "\n").replace("\\\\", "\\")
}

fn find(pattern: &str, text: &str) -> Vec<String> {
    Regex::new(pattern).unwrap().captures_iter(text).map(|c| unescape(c.iter().skip(1).flatten().next().unwrap().as_str())).collect()
}

fn dictionary() -> BTreeMap<String, String> {
    let entry = Regex::new(r#"(?m)^  "((?:[^"\\]|\\.)*)":\s+"((?:[^"\\]|\\.)*)",$"#).unwrap();
    let text = read("../frontend/de.js");
    let found: Vec<_> = entry.captures_iter(&text).map(|c| (unescape(&c[1]), unescape(&c[2]))).collect();
    let entries = text.lines().filter(|l| l.starts_with("  \"")).count();
    let map: BTreeMap<_, _> = found.iter().cloned().collect();
    assert_eq!((found.len(), map.len()), (entries, entries), "an entry is written differently or twice");
    map
}

/// Texts passed to the functions of i18n.js.
fn script_texts() -> BTreeSet<String> {
    const TEXT: &str = r#""((?:[^"\\]|\\.)*)""#;
    let mut found = BTreeSet::new();
    for file in ["../frontend/i18n.js", "../frontend/app.js", "../frontend/library.js"] {
        let code = read(file);
        found.extend(find(&format!(r"\b[tN]\({TEXT}"), &code));
        found.extend(find(&format!(r"\bt\([^,()]*\? N?\(?{TEXT}"), &code));
        found.extend(find(&format!(r"\btn\([^,]*(?:\([^)]*\))?[^,]*, {TEXT}"), &code));
        found.extend(find(&format!(r"\btn\([^,]*(?:\([^)]*\))?[^,]*, {TEXT}, {TEXT}").replacen(TEXT, r#""(?:[^"\\]|\\.)*""#, 1), &code));
    }
    found.remove("…");
    found
}

/// Texts and attributes of the page, as `collectTexts` in i18n.js finds them.
fn page_texts() -> BTreeSet<String> {
    let html = read("../frontend/index.html");
    let body = html.split_once("<body>").unwrap().1;
    let body = Regex::new(r"(?s)<!--.*?-->").unwrap().replace_all(body, "").into_owned();
    let whole = Regex::new(r"(?s)<p [^>]*data-html>(.*?)</p>").unwrap();
    let mut found: Vec<String> = whole.captures_iter(&body).map(|c| c[1].to_string()).collect();
    let body = whole.replace_all(&body, "").into_owned();
    let body = Regex::new(r"(?s)<code.*?</code>").unwrap().replace_all(&body, "").into_owned();
    found.extend(find(r#"(?:title|placeholder|aria-label)="([^"]*)""#, &body));
    found.extend(find(r">([^<>]+)<", &body));
    let plain = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ").replace("&amp;", "&");
    found.into_iter().map(plain).collect()
}

/// A text with its placeholders blanked out: names differ between Rust and
/// JavaScript.
fn shape(text: &str) -> String {
    Regex::new(r"(\{[^{}]*\})+").unwrap().replace_all(text.trim_start_matches(". ").trim(), "{}").into_owned()
}

fn rust_code() -> String {
    let tests = Regex::new(r"(?s)\n#\[cfg\(test\)\]\n(pub )?mod tests \{.*").unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path());
    files
        .filter(|p| !p.to_string_lossy().ends_with("_tests.rs"))
        .map(|p| tests.replace(&std::fs::read_to_string(p).unwrap(), "").into_owned())
        .collect()
}

/// What the backend tells the user.
fn messages(code: &str) -> BTreeSet<String> {
    const TEXT: &str = r#"\s*(?:format!\()?\s*"((?:[^"\\]|\\(?s:.))*)""#;
    let mut found = BTreeSet::new();
    for start in [
        r"ApiError::(?:new|with_code)\(",
        r"ApiError::field\([^,]+,",
        r"warnings\.push\(",
        r"(?:error|note) = Some\(",
        r"add_note\(",
        r"set_error\(id,",
        r"Outcome::new\([^;{]*?, ",
        r#"\["detail"\] = json!\("#,
        r"parts\.push\(",
        r"last_error\.clone\(\)\.unwrap_or_else\(\|\|",
    ] {
        found.extend(find(&format!("{start}{TEXT}"), code));
    }
    let part = |name: &str| {
        let start = code.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("{name} is gone"));
        &code[start..start + code[start..].find("\n}").unwrap()]
    };
    found.extend(find(r#"Some\("([^"]*)"\)"#, part("classify_phase")));
    for name in ["block_help", "skipped_lists"] {
        found.extend(find(&format!(r"format!\({TEXT}"), part(name)));
    }
    found.extend(["Best", "Audio Only", "Music"].map(String::from));
    // One has a code and is not shown, the other stands for a version.
    found.retain(|s| s != "Cancelled" && s != "missing");
    found.retain(|s| Regex::new(r"[A-Za-z]{2}").unwrap().is_match(&shape(s).replace("{}", "")));
    found
}

#[test]
fn every_text_has_a_german_entry() {
    let de = dictionary();
    let shapes: BTreeSet<String> = de.keys().map(|k| shape(k)).collect();
    let code = rust_code();
    // Flags, formats and signs are no words.
    let value = Regex::new(r"^(-.*|[a-z0-9]+|[^\p{L}]*)$").unwrap();
    let mut missing: Vec<String> = script_texts().into_iter().collect();
    missing.extend(page_texts().into_iter().filter(|k| !value.is_match(k)));
    missing.retain(|k| !de.contains_key(k) && !SAME.contains(&&**k));
    missing.extend(messages(&code).into_iter().filter(|m| !shapes.contains(&shape(m)) && !SAME.contains(&&**m)));
    assert!(missing.is_empty(), "without a German entry:\n{}", missing.join("\n"));
}

#[test]
fn placeholders_are_the_same_in_german() {
    let names = |s: &str| find(r"\{(\w+)\}", s).into_iter().collect::<BTreeSet<_>>();
    for (key, text) in dictionary() {
        assert_eq!(names(&key), names(&text), "{key}");
        assert_eq!(key.matches("<code>").count(), text.matches("<code>").count(), "{key}");
        assert!(!text.trim().is_empty() && text.trim() == text, "{key}");
    }
}

#[test]
fn no_entry_is_left_over() {
    let code = rust_code();
    let mut literals: BTreeSet<String> = messages(&code).iter().map(|s| shape(s)).collect();
    // Line by line, so that a lone quotation mark spoils only its own line.
    literals.extend(code.lines().flat_map(|l| find(r#""((?:[^"\\]|\\.)*)""#, l)).map(|s| shape(&s)));
    literals.insert("clip {}-end".into()); // put together from parts
    let used: BTreeSet<String> = script_texts().into_iter().chain(page_texts()).collect();
    let unused: Vec<String> =
        dictionary().into_keys().filter(|k| !used.contains(k) && !literals.contains(&shape(k))).collect();
    assert!(unused.is_empty(), "not used any more:\n{}", unused.join("\n"));
}
