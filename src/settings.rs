//! Settings: a table of defaults, stored as one "name=value" per line.
//! Every value is checked when set and when loaded, because some end up in engine parameters.
use crate::store;
use std::{cell::RefCell, collections::BTreeMap, fs, path::Path};

enum Kind { Bool, One(&'static [&'static str]), Search, Folder, Proxy, Text }
use Kind::*;

const RIGHT: Kind = One(&["ask", "allow", "block"]);
const TABLE: &[(&str, &str, Kind)] = &[
    ("passwords", "0", Bool),
    ("autofill", "1", Bool),
    ("tracking", "strict", One(&["off", "basic", "balanced", "strict"])),
    ("smartscreen", "1", Bool),
    ("https_only", "1", Bool),
    ("external", "ask", One(&["ask", "block"])),
    ("javascript", "1", Bool),
    ("jit", "1", Bool),
    ("popups", "0", Bool),
    ("site.camera", "ask", RIGHT),
    ("site.microphone", "ask", RIGHT),
    ("site.location", "ask", RIGHT),
    ("site.notifications", "ask", RIGHT),
    ("site.clipboard", "ask", RIGHT),
    ("site.sensors", "ask", RIGHT),
    ("site.autoplay", "ask", RIGHT),
    ("site.downloads", "ask", RIGHT),
    ("site.files", "ask", RIGHT),
    ("site.fonts", "ask", RIGHT),
    ("site.midi", "ask", RIGHT),
    ("site.windows", "ask", RIGHT),
    ("discard", "5", One(&["0", "1", "5", "15", "30", "60"])),
    ("show_memory", "1", Bool),
    ("show_bookmarks", "1", Bool),
    ("theme", "dark", One(&["auto", "light", "dark"])),
    ("zoom", "100", One(&["50", "75", "80", "90", "100", "110", "125", "150", "175", "200"])),
    ("status_bar", "1", Bool),
    ("search", "https://duckduckgo.com/?q=%s", Search),
    ("start", "blank", One(&["blank", "last", "pages"])),
    ("start_pages", "", Text),
    ("language", "", One(&["", "de", "en-US", "fr", "es", "it", "nl", "pl", "pt-BR", "tr", "ru", "uk", "ar"])),
    ("folder", "", Folder),
    ("ask_download", "0", Bool),
    ("pinch", "1", Bool),
    ("swipe", "1", Bool),
    ("zoom_keys", "1", Bool),
    ("memory_limit", "1", Bool),
    ("gpu", "1", Bool),
    ("proxy", "", Proxy),
    ("devtools", "1", Bool),
];
const FILE: &str = "settings.txt";

thread_local!(static VALUES: RefCell<BTreeMap<&'static str, String>> = RefCell::new(parse(
    &fs::read_to_string(store::dir().join(FILE)).unwrap_or_default())));

fn valid(kind: &Kind, v: &str) -> bool {
    !v.contains(char::is_control) && match kind {
        Bool => v == "0" || v == "1",
        One(all) => all.contains(&v),
        Search => (v.starts_with("https://") || v.starts_with("http://")) && v.contains("%s"),
        Folder => v.is_empty() || Path::new(v).is_absolute() && Path::new(v).is_dir(),
        // Goes on the engine command line: no spaces or quotes, or extra parameters could be smuggled in.
        Proxy => v.chars().all(|c| c.is_ascii_alphanumeric() || ".:/[]-".contains(c)),
        Text => true,
    }
}

fn parse(text: &str) -> BTreeMap<&'static str, String> {
    let mut all: BTreeMap<_, _> = TABLE.iter().map(|(k, d, _)| (*k, d.to_string())).collect();
    for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
        if let Some((k, _, kind)) = TABLE.iter().find(|t| t.0 == k) && valid(kind, v) { all.insert(k, v.into()); }
    }
    all
}

fn save() -> bool {
    let text: String = VALUES.with(|v| v.borrow().iter().map(|(k, v)| format!("{k}={v}\n")).collect());
    let tmp = store::dir().join("settings.tmp");
    fs::write(&tmp, text).is_ok() && fs::rename(tmp, store::dir().join(FILE)).is_ok()
}

pub fn get(key: &str) -> String { VALUES.with(|v| v.borrow()[key].clone()) }
pub fn on(key: &str) -> bool { get(key) == "1" }

pub fn set(key: &str, value: &str) -> bool {
    let Some((k, _, kind)) = TABLE.iter().find(|t| t.0 == key) else { return false };
    if !valid(kind, value) { return false }
    VALUES.with(|v| v.borrow_mut().insert(k, value.into()));
    save()
}

pub fn reset() -> bool { VALUES.with(|v| *v.borrow_mut() = parse("")); save() }

/// Values as a JavaScript object, safe inside <script>.
pub fn json() -> String {
    let quote = |s: &str| s.chars().map(|c| match c {
        '"' | '\\' | '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => format!("\\u{:04x}", c as u32),
        c => c.to_string(),
    }).collect::<String>();
    let all: Vec<_> = VALUES.with(|v| v.borrow().iter().map(|(k, v)| format!("\"{k}\":\"{}\"", quote(v))).collect());
    format!("{{{}}}", all.join(","))
}

#[test]
fn validation() {
    let v = parse("gpu=0\nzoom=9999\nproxy=a.de:80 --no-sandbox\nsearch=javascript:%s\nunknown=1\nstart_pages=a=b");
    assert_eq!((&*v["gpu"], &*v["zoom"], &*v["proxy"], &*v["start_pages"]), ("0", "100", "", "a=b"));
    assert!(v["search"].starts_with("https://duckduckgo") && !v.contains_key("unknown"));
    assert!(TABLE.iter().all(|(_, d, k)| valid(k, d)));
}
