//! Clipboard history: newest first, de-duplicated, capped, persisted as JSON.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const MAX_ITEMS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    #[serde(rename = "OCR")]
    Ocr,
    Copy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub text: String,
    /// Seconds since the Unix epoch.
    pub date: u64,
    pub source: Source,
}

#[derive(Default)]
pub struct Store {
    /// Newest first.
    pub clips: Vec<Clip>,
    /// Currently selected clip (0 = newest).
    pub index: usize,
    pub status: String,
    file: Option<PathBuf>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Store {
    /// `file = None` keeps the history in memory only.
    pub fn load(file: Option<PathBuf>) -> Store {
        let clips = file.as_deref().and_then(super::load_json).unwrap_or_default();
        Store { clips, index: 0, status: "Ready".into(), file }
    }

    fn save(&self) {
        if let Some(path) = &self.file {
            super::save_json(path, &self.clips);
        }
    }

    /// Adds text as the newest clip. Returns the trimmed text, or `None` if it was blank.
    pub fn add(&mut self, raw: &str, source: Source) -> Option<String> {
        let text = raw.trim().to_string();
        if text.is_empty() {
            return None;
        }
        let id = self.clips.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        self.clips.retain(|c| c.text != text);
        self.clips.insert(0, Clip { id, text: text.clone(), date: now(), source });
        self.clips.truncate(MAX_ITEMS);
        self.index = 0;
        self.save();
        Some(text)
    }

    /// The index `delta` steps from the selection (+1 = older, -1 = newer), wrapping around.
    pub fn cycled(&self, delta: isize) -> Option<usize> {
        let n = self.clips.len() as isize;
        (n > 0).then(|| (self.index as isize + delta).rem_euclid(n) as usize)
    }

    pub fn delete(&mut self, index: usize) {
        if index < self.clips.len() {
            self.clips.remove(index);
            self.index = self.index.min(self.clips.len().saturating_sub(1));
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.clips.clear();
        self.index = 0;
        self.save();
    }

    pub fn capture_count(&self) -> usize {
        self.clips.iter().filter(|c| c.source == Source::Ocr).count()
    }

    /// Empties the capture wheel; normal copies stay in history.
    pub fn clear_captures(&mut self) {
        if self.capture_count() > 0 {
            self.clips.retain(|c| c.source != Source::Ocr);
            self.index = 0;
            self.status = "Capture wheel cleared".into();
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(s: &Store) -> Vec<&str> {
        s.clips.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn add_trims_dedupes_caps_and_puts_newest_first() {
        let mut s = Store::default();
        s.add("  one \n", Source::Copy);
        s.add("two", Source::Ocr);
        s.add("one", Source::Copy);
        assert_eq!(texts(&s), ["one", "two"]);
        assert!(s.add(" \r\n ", Source::Copy).is_none());
        for i in 0..MAX_ITEMS + 5 {
            s.add(&i.to_string(), Source::Copy);
        }
        assert_eq!(s.clips.len(), MAX_ITEMS);
    }

    #[test]
    fn cycle_wraps_and_deleting_keeps_the_selection_valid() {
        let mut s = Store::default();
        assert_eq!(s.cycled(1), None);
        s.add("copy", Source::Copy);
        s.add("shot", Source::Ocr);
        assert_eq!(s.cycled(-1), Some(1));
        s.index = 1;
        s.delete(1);
        assert_eq!(s.index, 0);
        s.clear_captures();
        assert!(s.clips.is_empty());
    }

    #[test]
    fn persists_and_sets_aside_unreadable_files() {
        let dir = std::env::temp_dir().join(format!("zooompile-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("history.json");
        Store::load(Some(file.clone())).add("héllo\nworld", Source::Ocr);
        let mut reloaded = Store::load(Some(file.clone()));
        assert_eq!(texts(&reloaded), ["héllo\nworld"]);
        reloaded.add("next", Source::Copy);
        assert_ne!(reloaded.clips[0].id, reloaded.clips[1].id);
        std::fs::write(&file, b"not json").unwrap();
        assert!(Store::load(Some(file.clone())).clips.is_empty());
        assert!(file.with_extension("json.bad").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
