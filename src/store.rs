//! Bookmarks and history as text files: one line per entry, "title<Tab>URL", history adds <Tab>Unix time.
//! shortcut: the menu reads the whole history, trim it beyond about 100,000 entries.
use std::{fs, io::Write, path::PathBuf};

pub const BOOKMARKS: &str = "bookmarks.txt";
pub const HISTORY: &str = "history.txt";
pub const SESSION: &str = "session.txt";

pub fn dir() -> PathBuf {
    let d = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| ".".into())).join("Rusteria");
    let _ = fs::create_dir_all(&d);
    d
}

fn line(title: &str, url: &str) -> String { format!("{}\t{url}\n", title.replace(char::is_control, " ")) }

fn parse(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(|l| l.split_once('\t')).map(|(t, u)| (t.into(), u.split('\t').next().unwrap_or("").into())).collect()
}

pub fn read(file: &str) -> Vec<(String, String)> { parse(&fs::read_to_string(dir().join(file)).unwrap_or_default()) }

pub fn append(file: &str, title: &str, url: &str) {
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir().join(file)) {
        let _ = f.write_all(line(title, url).as_bytes());
    }
}

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

pub fn visit(title: &str, url: &str) { append(HISTORY, title, &format!("{url}\t{}", now())) }

/// Deletes the history of the last `hours` hours, all of it for 0.
pub fn clear_history(hours: u64) -> bool {
    let path = dir().join(HISTORY);
    let Ok(text) = fs::read_to_string(&path) else { return !path.exists() };
    replace(HISTORY, &keep_before(&text, if hours == 0 { 0 } else { now().saturating_sub(hours * 3600) }))
}

/// Entries without a time come from the first version and count as old.
fn keep_before(text: &str, cutoff: u64) -> String {
    text.lines().filter(|l| l.split('\t').nth(2).and_then(|t| t.parse().ok()).unwrap_or(0) < cutoff).map(|l| format!("{l}\n")).collect()
}

pub fn write(file: &str, all: &[(String, String)]) { replace(file, &all.iter().map(|(t, u)| line(t, u)).collect::<String>()); }

/// Write next to it, then swap: a crash loses nothing.
fn replace(file: &str, text: &str) -> bool {
    let tmp = dir().join(format!("{file}.tmp"));
    fs::write(&tmp, text).is_ok() && fs::rename(tmp, dir().join(file)).is_ok()
}

pub fn toggle_bookmark(title: &str, url: &str) {
    let mut all = read(BOOKMARKS);
    let n = all.len();
    all.retain(|(_, u)| u != url);
    if all.len() == n { return append(BOOKMARKS, title, url) }
    write(BOOKMARKS, &all);
}

#[test]
fn line_round_trip() {
    assert_eq!(parse(&line("a\tb\nc", "https://x.de")), [("a b c".to_string(), "https://x.de".to_string())]);
}

#[test]
fn history_time_range() {
    let t = "old\thttps://a.de\nb\thttps://b.de\t100\nc\thttps://c.de\t200\n";
    assert_eq!(keep_before(t, 150), "old\thttps://a.de\nb\thttps://b.de\t100\n");
    assert_eq!(keep_before(t, 0), "");
    assert_eq!(parse(t)[2].1, "https://c.de");
}
