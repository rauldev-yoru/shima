//! What the lyrics lookups keep on disk. The cache (`%LOCALAPPDATA%\Shima\plugins\music\lyrics`):
//! one JSON file per track key with LRCLIB's synced lyrics (kept until evicted) or the fact that
//! there were none we could trust (kept [`NEGATIVE_TTL_MS`], LRCLIB may add them later), least
//! recently used first out past [`CACHE_CAP`]. The user's per-song choices (offset, wrong lyrics,
//! the record kept) live in the plugin's own data folder, so clearing the cache never loses them.
//! Both are written with the store's atomic write (unique synced temp file + rename).

use serde::{Deserialize, Serialize};
use shima_store::write_atomic;
use std::path::PathBuf;

pub const CACHE_CAP: u64 = 20 * 1024 * 1024;
pub const NEGATIVE_TTL_MS: i64 = 7 * 24 * 3_600_000;
/// Songs remembered (the least recently changed go first), and records marked wrong per song.
const MAX_SONGS: usize = 1_000;
const MAX_BLOCKED: usize = 16;
/// Cache files read back at most this large.
const MAX_ENTRY_BYTES: u64 = 512 * 1024;

/// A cached lookup.
#[derive(Clone, Debug, PartialEq)]
pub enum Cached {
    Found { id: u64, lrc: String },
    Missing,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    key: String,
    at: i64,
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    lrc: Option<String>,
}

pub struct Cache {
    dir: PathBuf,
    cap: u64,
}

impl Cache {
    pub fn new(dir: PathBuf, cap: u64) -> Cache {
        Cache { dir, cap }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", &shima_core::manifest::sha256_hex(key.as_bytes())[..32]))
    }

    /// The entry of `key` (a negative one only while fresh); a hit counts as a use for the LRU.
    pub fn read(&self, key: &str, now_ms: i64) -> Option<Cached> {
        let path = self.path(key);
        if std::fs::metadata(&path).ok()?.len() > MAX_ENTRY_BYTES {
            return None;
        }
        // Whole-file read + `from_slice`: a reader-based deserializer is a second copy in the exe.
        let e: Entry = serde_json::from_slice(&std::fs::read(&path).ok()?).ok().filter(|e: &Entry| e.key == key)?;
        let got = match (e.id, e.lrc) {
            (Some(id), Some(lrc)) => Cached::Found { id, lrc },
            // A negative entry from the future (a corrupt file, a clock set back) is stale too.
            _ if (0..NEGATIVE_TTL_MS).contains(&now_ms.saturating_sub(e.at)) => Cached::Missing,
            _ => return None,
        };
        let _ = std::fs::OpenOptions::new().write(true).open(&path).and_then(|w| w.set_modified(std::time::SystemTime::now()));
        Some(got)
    }

    /// Keep a lookup's result, then evict the least recently used past the cap.
    pub fn write(&self, key: &str, found: Option<(u64, &str)>, now_ms: i64) {
        let e = Entry { key: key.to_owned(), at: now_ms, id: found.map(|f| f.0), lrc: found.map(|f| f.1.to_owned()) };
        if write_atomic(&self.path(key), &serde_json::to_vec(&e).unwrap_or_default()).is_ok() {
            self.evict();
        }
    }

    fn evict(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| e.metadata().ok().map(|m| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path())))
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        files.sort();
        for (_, len, path) in files {
            if total <= self.cap {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
    }
}

/// The user's choices for one song.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Song {
    #[serde(default)]
    pub offset_ms: i32,
    /// "Letra equivocada": no lyrics for this song.
    #[serde(default)]
    pub hidden: bool,
    /// The LRCLIB record the user kept (adjusted its timing): looked up first.
    #[serde(default)]
    pub pin: Option<u64>,
    /// LRCLIB records marked wrong for this song: a wrong record for one song is often the right
    /// one of another, so they count as wrong only here.
    #[serde(default)]
    pub blocked: Vec<u64>,
    #[serde(default)]
    at: i64,
}

/// Per-song choices. Unknown fields are ignored, so the global `blocked` list of the first F3c
/// builds loads (and is dropped on the next save).
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Overrides {
    /// By track key; a list (at most [`MAX_SONGS`]) costs less code than a map.
    #[serde(default)]
    songs: Vec<(String, Song)>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Overrides {
    /// Read from `path` (missing or unreadable = none); changes are saved there.
    pub fn load(path: Option<PathBuf>) -> Overrides {
        let mut o: Overrides = path.as_deref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        o.path = path;
        o
    }

    pub fn song(&self, key: &str) -> Song {
        self.songs.iter().find(|(k, _)| k == key).map(|(_, s)| s.clone()).unwrap_or_default()
    }

    /// The first of a track's keys ([`super::matching::Query::keys`]) the user made a choice
    /// for, else its own key.
    pub fn key_of(&self, keys: &[String]) -> String {
        keys.iter().find(|k| self.songs.iter().any(|(s, _)| s == *k)).or(keys.first()).cloned().unwrap_or_default()
    }

    /// Change the song `key`, then save.
    pub fn change(&mut self, key: &str, now_ms: i64, f: impl FnOnce(&mut Song)) {
        let i = match self.songs.iter().position(|(k, _)| k == key) {
            Some(i) => i,
            None => {
                self.songs.push((key.to_owned(), Song::default()));
                self.songs.len() - 1
            }
        };
        let song = &mut self.songs[i].1;
        f(song);
        song.at = now_ms;
        if song.blocked.len() > MAX_BLOCKED {
            song.blocked.remove(0);
        }
        if self.songs.len() > MAX_SONGS
            && let Some(oldest) = self.songs.iter().enumerate().min_by_key(|(_, (_, s))| s.at).map(|(i, _)| i)
        {
            self.songs.swap_remove(oldest);
        }
        if let Some(p) = &self.path {
            let _ = write_atomic(p, &serde_json::to_vec(self).unwrap_or_default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("shima-lyrics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn found_lyrics_stay_none_found_expire_after_a_week_and_the_oldest_go_past_the_cap() {
        let dir = tmp("cache");
        let c = Cache::new(dir.clone(), 1_000);
        c.write("a|x|100", Some((7, "[00:01.00]inventada")), 0);
        c.write("b|y|100", None, 0);
        assert_eq!(c.read("a|x|100", NEGATIVE_TTL_MS * 10), Some(Cached::Found { id: 7, lrc: "[00:01.00]inventada".into() }));
        assert_eq!(c.read("b|y|100", NEGATIVE_TTL_MS - 1), Some(Cached::Missing));
        assert_eq!(c.read("b|y|100", NEGATIVE_TTL_MS), None, "a week later: looked up again");
        // Over the cap: the least recently used go first ("a" was just read).
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(c.read("a|x|100", 0).is_some());
        std::thread::sleep(std::time::Duration::from_millis(20));
        c.write("c|z|100", Some((8, &"x".repeat(880))), 0);
        assert!(c.read("c|z|100", 0).is_some() && c.read("b|y|100", 0).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_timestamp_neither_overflows_nor_keeps_a_negative_forever() {
        let dir = tmp("corrupt");
        let c = Cache::new(dir.clone(), 1 << 20);
        for at in [i64::MIN, i64::MAX] {
            c.write("a|x|100", None, at);
            assert_eq!(c.read("a|x|100", 1_800_000_000_000), None, "at={at}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn choices_and_blocked_records_persist_per_song_and_an_old_global_list_is_ignored() {
        let dir = tmp("overrides");
        let path = dir.join("lyrics.json");
        let mut o = Overrides::load(Some(path.clone()));
        o.change("a|x|100", 1, |s| s.offset_ms += 500);
        o.change("a|x|100", 2, |s| {
            s.hidden = true;
            s.blocked.push(9);
        });
        let back = Overrides::load(Some(path.clone()));
        assert_eq!((back.song("a|x|100").offset_ms, back.song("a|x|100").hidden, back.song("a|x|100").blocked), (500, true, vec![9]));
        assert_eq!(back.song("other"), Song::default(), "blocked for that song only");
        // A file of the first F3c builds, with the global list: the songs load, the list is gone.
        std::fs::write(&path, r#"{"songs":[["a|x|100",{"offset_ms":-500,"hidden":true,"pin":null,"at":1}]],"blocked":[9]}"#).unwrap();
        let old = Overrides::load(Some(path));
        assert_eq!((old.song("a|x|100").offset_ms, old.song("a|x|100").blocked.len(), old.song("b|y|100").blocked.len()), (-500, 0, 0));
        let _ = std::fs::remove_dir_all(dir);
    }
}
