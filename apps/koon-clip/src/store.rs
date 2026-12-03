//! Clipboard history: pure list logic ([`History`]) plus a locked JSON store
//! ([`Store`]) under `~/.local/share/koon-clip/`.
//!
//! Layout:
//! * `history.json` — entries, newest first.
//! * `images/<hash>.png` — image entries.
//! * `history.lock` — `flock`ed around every read-modify-write so the daemon
//!   and the popup can both mutate the history.
//! * `notes.md`, `settings.json` — Quick Notes scratchpad and popup settings.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Maximum number of entries kept; only unpinned entries are evicted.
pub const MAX_ENTRIES: usize = 100;
/// Larger text is not recorded.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
/// Larger images are not recorded.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// FNV-1a, 64 bit. Stable across Rust releases (unlike `DefaultHasher`),
/// which matters because hashes are persisted and name image files.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Width and height from a PNG's IHDR chunk.
pub fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != SIGNATURE || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((w, h))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Content {
    Text {
        text: String,
    },
    /// `file` is relative to the store's `images/` directory.
    Image {
        file: String,
        width: u32,
        height: u32,
        bytes: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub hash: u64,
    pub content: Content,
    #[serde(default)]
    pub pinned: bool,
    /// Unix seconds.
    pub created: i64,
    pub last_used: i64,
}

impl Entry {
    pub fn is_image(&self) -> bool {
        matches!(self.content, Content::Image { .. })
    }

    pub fn text(&self) -> Option<&str> {
        match &self.content {
            Content::Text { text } => Some(text),
            Content::Image { .. } => None,
        }
    }

    /// One-line preview for list rows.
    pub fn preview(&self, max_chars: usize) -> String {
        match &self.content {
            Content::Text { text } => {
                let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if line.chars().count() > max_chars {
                    let cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
                    format!("{cut}…")
                } else {
                    line
                }
            }
            Content::Image { width, height, bytes, .. } => {
                format!("Image · {width}×{height} · {} KiB", bytes.div_ceil(1024))
            }
        }
    }
}

/// Which entries a search shows (the popup's filter chips).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Filter {
    #[default]
    All,
    Text,
    Image,
    Pinned,
}

impl Filter {
    pub const ALL: [Filter; 4] = [Self::All, Self::Text, Self::Image, Self::Pinned];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Text => "Text",
            Self::Image => "Images",
            Self::Pinned => "Pinned",
        }
    }

    fn accepts(self, e: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Text => !e.is_image(),
            Self::Image => e.is_image(),
            Self::Pinned => e.pinned,
        }
    }
}

/// The history list, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub next_id: u64,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// What [`History::push`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    pub id: u64,
    /// An identical entry existed and was moved to the top.
    pub deduplicated: bool,
    /// Entries removed to respect [`MAX_ENTRIES`] (their image files can go).
    pub evicted: Vec<Entry>,
}

impl History {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Adds `content` at the top. An entry with the same `hash` is moved to
    /// the top instead (keeping its pin and creation time).
    pub fn push(&mut self, content: Content, hash: u64, now: i64) -> PushOutcome {
        if let Some(pos) = self.entries.iter().position(|e| e.hash == hash && same_kind(&e.content, &content))
        {
            let mut entry = self.entries.remove(pos);
            entry.last_used = now;
            let id = entry.id;
            self.entries.insert(0, entry);
            return PushOutcome { id, deduplicated: true, evicted: Vec::new() };
        }
        self.next_id = self.next_id.max(self.entries.iter().map(|e| e.id + 1).max().unwrap_or(0));
        let id = self.next_id;
        self.next_id += 1;
        self.entries.insert(0, Entry { id, hash, content, pinned: false, created: now, last_used: now });
        PushOutcome { id, deduplicated: false, evicted: self.trim(MAX_ENTRIES) }
    }

    /// Evicts the oldest unpinned entries until at most `max` remain. Pinned
    /// entries are never evicted, even if they alone exceed `max`.
    pub fn trim(&mut self, max: usize) -> Vec<Entry> {
        let mut evicted = Vec::new();
        while self.entries.len() > max {
            let Some(pos) = self.entries.iter().rposition(|e| !e.pinned) else { break };
            evicted.push(self.entries.remove(pos));
        }
        evicted
    }

    /// Pins or unpins an entry; returns whether it exists.
    pub fn set_pinned(&mut self, id: u64, pinned: bool) -> bool {
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => {
                e.pinned = pinned;
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, id: u64) -> Option<Entry> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Removes every entry (or every unpinned one); returns the removed entries.
    pub fn clear(&mut self, keep_pinned: bool) -> Vec<Entry> {
        let (keep, removed) =
            std::mem::take(&mut self.entries).into_iter().partition(|e| keep_pinned && e.pinned);
        self.entries = keep;
        removed
    }

    /// Entries matching `query` (case-insensitive substring of the text;
    /// images match an empty query or "image"/"img"), pinned first, then
    /// newest first.
    pub fn search(&self, query: &str, filter: Filter) -> Vec<&Entry> {
        let q = query.trim().to_lowercase();
        let mut hits: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| filter.accepts(e))
            .filter(|e| {
                q.is_empty()
                    || match e.text() {
                        Some(text) => text.to_lowercase().contains(&q),
                        None => "image".contains(&q) || q == "img",
                    }
            })
            .collect();
        // Stable: keeps recency order within each group.
        hits.sort_by_key(|e| !e.pinned);
        hits
    }
}

fn same_kind(a: &Content, b: &Content) -> bool {
    matches!(
        (a, b),
        (Content::Text { .. }, Content::Text { .. }) | (Content::Image { .. }, Content::Image { .. })
    )
}

/// Popup preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Close the popup after copying an entry back.
    #[serde(default = "yes")]
    pub close_after_copy: bool,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self { close_after_copy: true }
    }
}

/// Content captured from the clipboard, before it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    Text(String),
    Png(Vec<u8>),
}

impl Captured {
    pub fn hash(&self) -> u64 {
        match self {
            Self::Text(t) => fnv1a(t.as_bytes()),
            Self::Png(b) => fnv1a(b),
        }
    }
}

/// On-disk history store.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Writes `bytes` to `path` via a temp file + rename.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

impl Store {
    /// `~/.local/share/koon-clip`.
    pub fn open_default() -> Self {
        Self::at(koon_sys::data_dir().join("koon-clip"))
    }

    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn history_path(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    pub fn notes_path(&self) -> PathBuf {
        self.dir.join("notes.md")
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    pub fn image_path(&self, file: &str) -> PathBuf {
        self.dir.join("images").join(file)
    }

    /// Modification time of `history.json` (cheap change detection).
    pub fn modified(&self) -> Option<SystemTime> {
        std::fs::metadata(self.history_path()).and_then(|m| m.modified()).ok()
    }

    /// Reads the history; a missing or corrupt file yields an empty one.
    pub fn load(&self) -> History {
        std::fs::read_to_string(self.history_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Runs `f` on the history under an exclusive lock and saves the result.
    pub fn update<R>(&self, f: impl FnOnce(&mut History) -> R) -> std::io::Result<R> {
        std::fs::create_dir_all(&self.dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("history.lock"))?;
        lock.lock()?;
        let mut history = self.load();
        let result = f(&mut history);
        let json = serde_json::to_vec_pretty(&history).map_err(std::io::Error::other)?;
        let saved = write_atomic(&self.history_path(), &json);
        let _ = lock.unlock();
        saved.map(|()| result)
    }

    fn remove_files(&self, entries: &[Entry]) {
        for e in entries {
            if let Content::Image { file, .. } = &e.content {
                let _ = std::fs::remove_file(self.image_path(file));
            }
        }
    }

    /// Records captured content. Returns `Ok(None)` when it was too large.
    pub fn ingest(&self, captured: Captured, now: i64) -> std::io::Result<Option<PushOutcome>> {
        let hash = captured.hash();
        let content = match captured {
            Captured::Text(text) => {
                if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
                    return Ok(None);
                }
                Content::Text { text }
            }
            Captured::Png(png) => {
                if png.len() > MAX_IMAGE_BYTES {
                    return Ok(None);
                }
                let Some((width, height)) = png_dimensions(&png) else { return Ok(None) };
                let file = format!("{hash:016x}.png");
                let path = self.image_path(&file);
                if !path.exists() {
                    write_atomic(&path, &png)?;
                }
                Content::Image { file, width, height, bytes: png.len() as u64 }
            }
        };
        let outcome = self.update(|h| h.push(content, hash, now))?;
        self.remove_files(&outcome.evicted);
        Ok(Some(outcome))
    }

    pub fn set_pinned(&self, id: u64, pinned: bool) -> std::io::Result<bool> {
        self.update(|h| h.set_pinned(id, pinned))
    }

    pub fn remove(&self, id: u64) -> std::io::Result<()> {
        let removed = self.update(|h| h.remove(id))?;
        self.remove_files(removed.as_slice());
        Ok(())
    }

    /// Marks an entry as just used (moves it to the top).
    pub fn touch(&self, id: u64, now: i64) -> std::io::Result<()> {
        self.update(|h| {
            if let Some(mut e) = h.remove(id) {
                e.last_used = now;
                h.entries.insert(0, e);
            }
        })
    }

    pub fn clear(&self, keep_pinned: bool) -> std::io::Result<usize> {
        let removed = self.update(|h| h.clear(keep_pinned))?;
        self.remove_files(&removed);
        Ok(removed.len())
    }

    pub fn load_notes(&self) -> String {
        std::fs::read_to_string(self.notes_path()).unwrap_or_default()
    }

    pub fn save_notes(&self, notes: &str) -> std::io::Result<()> {
        write_atomic(&self.notes_path(), notes.as_bytes())
    }

    pub fn load_settings(&self) -> Settings {
        std::fs::read_to_string(self.settings_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: Settings) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&settings).map_err(std::io::Error::other)?;
        write_atomic(&self.settings_path(), &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Content {
        Content::Text { text: t.into() }
    }

    fn push_text(h: &mut History, t: &str, now: i64) -> PushOutcome {
        h.push(text(t), fnv1a(t.as_bytes()), now)
    }

    fn texts(h: &History) -> Vec<&str> {
        h.entries.iter().filter_map(Entry::text).collect()
    }

    fn tiny_png(w: u32, h: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png
    }

    #[test]
    fn fnv_is_stable() {
        // Reference vectors of FNV-1a 64.
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn png_header_parsing() {
        assert_eq!(png_dimensions(&tiny_png(640, 480)), Some((640, 480)));
        assert_eq!(png_dimensions(b"GIF89a................."), None);
        assert_eq!(png_dimensions(&tiny_png(1, 1)[..20]), None);
    }

    #[test]
    fn push_adds_newest_first() {
        let mut h = History::default();
        let a = push_text(&mut h, "alpha", 1);
        let b = push_text(&mut h, "beta", 2);
        assert_ne!(a.id, b.id);
        assert!(!b.deduplicated);
        assert_eq!(texts(&h), ["beta", "alpha"]);
    }

    #[test]
    fn duplicate_moves_to_top_and_keeps_pin() {
        let mut h = History::default();
        let a = push_text(&mut h, "alpha", 1);
        push_text(&mut h, "beta", 2);
        assert!(h.set_pinned(a.id, true));
        let again = push_text(&mut h, "alpha", 3);
        assert!(again.deduplicated);
        assert_eq!(again.id, a.id);
        assert_eq!(h.len(), 2);
        assert_eq!(texts(&h), ["alpha", "beta"]);
        let e = h.get(a.id).unwrap();
        assert!(e.pinned);
        assert_eq!((e.created, e.last_used), (1, 3));
    }

    #[test]
    fn cap_evicts_oldest_unpinned() {
        let mut h = History::default();
        for i in 0..MAX_ENTRIES {
            push_text(&mut h, &format!("item {i}"), i as i64);
        }
        assert_eq!(h.len(), MAX_ENTRIES);
        // Pin the two oldest entries.
        let oldest: Vec<u64> = h.entries.iter().rev().take(2).map(|e| e.id).collect();
        for id in &oldest {
            h.set_pinned(*id, true);
        }
        let out = push_text(&mut h, "new", 1000);
        assert_eq!(h.len(), MAX_ENTRIES);
        assert_eq!(out.evicted.len(), 1);
        assert_eq!(out.evicted[0].text(), Some("item 2"));
        for id in &oldest {
            assert!(h.get(*id).is_some(), "pinned entries survive overflow");
        }
    }

    #[test]
    fn pinned_entries_are_never_evicted() {
        let mut h = History::default();
        for i in 0..5 {
            let out = push_text(&mut h, &format!("p{i}"), i);
            h.set_pinned(out.id, true);
        }
        push_text(&mut h, "loose", 10);
        let evicted = h.trim(3);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].text(), Some("loose"));
        assert_eq!(h.len(), 5, "pinned entries may exceed the cap");
    }

    #[test]
    fn ids_stay_unique_after_removals() {
        let mut h = History::default();
        let a = push_text(&mut h, "a", 1);
        h.remove(a.id).unwrap();
        let b = push_text(&mut h, "b", 2);
        assert_ne!(a.id, b.id);
    }

    #[test]
    fn clear_keeps_pinned() {
        let mut h = History::default();
        let a = push_text(&mut h, "keep", 1);
        push_text(&mut h, "drop", 2);
        h.set_pinned(a.id, true);
        let removed = h.clear(true);
        assert_eq!(removed.len(), 1);
        assert_eq!(texts(&h), ["keep"]);
        assert_eq!(h.clear(false).len(), 1);
        assert_eq!(h.len(), 0);
    }

    #[test]
    fn search_filters_and_orders_pinned_first() {
        let mut h = History::default();
        let rust = push_text(&mut h, "Rust is great", 1);
        push_text(&mut h, "cargo build", 2);
        let img = Content::Image { file: "x.png".into(), width: 2, height: 2, bytes: 10 };
        h.push(img, 99, 3);
        h.set_pinned(rust.id, true);

        let all: Vec<_> = h.search("", Filter::All).iter().map(|e| e.id).collect();
        assert_eq!(all[0], rust.id, "pinned first");
        assert_eq!(all.len(), 3);
        assert_eq!(h.search("RUST", Filter::All).len(), 1);
        assert_eq!(h.search("img", Filter::All).len(), 1);
        assert_eq!(h.search("", Filter::Image).len(), 1);
        assert_eq!(h.search("", Filter::Text).len(), 2);
        assert_eq!(h.search("", Filter::Pinned).len(), 1);
        assert!(h.search("python", Filter::All).is_empty());
    }

    #[test]
    fn preview_truncates_and_flattens() {
        let mut h = History::default();
        push_text(&mut h, "line one\n\tline   two", 1);
        assert_eq!(h.entries[0].preview(80), "line one line two");
        assert_eq!(h.entries[0].preview(6), "line …");
    }

    #[test]
    fn json_roundtrip() {
        let mut h = History::default();
        push_text(&mut h, "hello", 1);
        h.push(Content::Image { file: "a.png".into(), width: 3, height: 4, bytes: 5 }, 7, 2);
        let json = serde_json::to_string(&h).unwrap();
        assert!(json.contains(r#""type":"image""#));
        assert_eq!(serde_json::from_str::<History>(&json).unwrap(), h);
    }

    fn temp_store(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("koon-clip-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Store::at(dir)
    }

    #[test]
    fn store_ingest_persists_and_cleans_images() {
        let store = temp_store("ingest");
        let out = store.ingest(Captured::Text("hello".into()), 1).unwrap().unwrap();
        assert!(!out.deduplicated);
        assert!(store.ingest(Captured::Text("hello".into()), 2).unwrap().unwrap().deduplicated);
        assert!(store.ingest(Captured::Text("   ".into()), 3).unwrap().is_none());
        assert!(store.ingest(Captured::Text("x".repeat(MAX_TEXT_BYTES + 1)), 3).unwrap().is_none());

        let png = tiny_png(4, 2);
        let img = store.ingest(Captured::Png(png.clone()), 4).unwrap().unwrap();
        let history = store.load();
        assert_eq!(history.len(), 2);
        let Content::Image { file, width, height, .. } = &history.get(img.id).unwrap().content else {
            panic!("expected an image entry")
        };
        assert_eq!((*width, *height), (4, 2));
        let path = store.image_path(file);
        assert_eq!(std::fs::read(&path).unwrap(), png);
        assert!(store.ingest(Captured::Png(b"not a png".to_vec()), 5).unwrap().is_none());

        store.remove(img.id).unwrap();
        assert!(!path.exists(), "image file removed with its entry");
        assert_eq!(store.load().len(), 1);

        assert!(store.set_pinned(out.id, true).unwrap());
        assert_eq!(store.clear(true).unwrap(), 0);
        assert_eq!(store.clear(false).unwrap(), 1);
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn store_notes_and_settings() {
        let store = temp_store("notes");
        assert_eq!(store.load_notes(), "");
        store.save_notes("# todo\n- ship phase 3\n").unwrap();
        assert_eq!(store.load_notes(), "# todo\n- ship phase 3\n");
        assert!(store.load_settings().close_after_copy);
        store.save_settings(Settings { close_after_copy: false }).unwrap();
        assert!(!store.load_settings().close_after_copy);
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn corrupt_history_is_treated_as_empty() {
        let store = temp_store("corrupt");
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::write(store.history_path(), "{ nope").unwrap();
        assert_eq!(store.load().len(), 0);
        store.ingest(Captured::Text("recovered".into()), 1).unwrap();
        assert_eq!(store.load().len(), 1);
        let _ = std::fs::remove_dir_all(store.dir());
    }
}
