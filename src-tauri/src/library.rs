//! Music library: SQLite-backed collection, folder scanning, tag reading and
//! background analysis workers.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::Result;
use lofty::prelude::*;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::analysis::{self, Analysis};
use crate::decode::{self, AUDIO_EXTENSIONS};

/// The CUE point + 8 hot cues (seconds), their names / colours, and memory cues.
#[derive(Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct TrackCues {
    pub cue: Option<f64>,
    pub hot: [Option<f64>; 8],
    #[serde(default)]
    pub names: [Option<String>; 8],
    /// CSS colours; None = the pad's own colour.
    #[serde(default)]
    pub colors: [Option<String>; 8],
    /// Memory cues: marks on the waveform to jump between, sorted by time.
    #[serde(default)]
    pub memory: Vec<MemoryCue>,
}

#[derive(Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct MemoryCue {
    pub t: f64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Track {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub comment: String,
    pub duration: f64,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub camelot: Option<String>,
    pub energy: Option<f32>,
    pub status: String,
    /// 0–5 stars.
    pub rating: u8,
    /// How many times it has started playing in a set, ever.
    pub plays: u32,
    /// When it last did (unix seconds).
    pub last_played: Option<i64>,
    /// When it joined the library (unix seconds; None for songs from before this was kept).
    pub added: Option<i64>,
}

/// A playlist: a hand-made list, or "intelligent" (its rules pick the tracks).
#[derive(Serialize, Clone, Debug)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub smart: Option<SmartRules>,
    pub tracks: Vec<i64>,
}

/// Rules of an intelligent playlist (all must match; empty = any).
#[derive(Serialize, serde::Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SmartRules {
    /// Words that must all appear in title / artist / album / genre / comment.
    pub text: String,
    pub genre: String,
    pub artist: String,
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    pub energy_min: Option<f32>,
    pub energy_max: Option<f32>,
    /// Camelot keys, e.g. ["8A", "9A"].
    pub keys: Vec<String>,
    /// Keys that mix harmonically with this one (same, ±1, relative).
    pub compatible_with: Option<String>,
    pub rating_min: Option<u8>,
    /// Only songs never played in a set.
    pub never_played: bool,
    /// Only songs added to the library in the last this-many days.
    pub added_days: Option<u32>,
    /// Newest first, at most this many.
    pub limit: Option<usize>,
}

pub fn camelot_compatible(a: &str, b: &str) -> bool {
    let p = |c: &str| -> Option<(i32, char)> {
        let c = c.trim().to_uppercase();
        let l = c.chars().last()?;
        Some((c[..c.len() - 1].parse().ok()?, l))
    };
    match (p(a), p(b)) {
        (Some((n1, l1)), Some((n2, l2))) => {
            let d = (n1 - n2).rem_euclid(12).min((n2 - n1).rem_euclid(12));
            (l1 == l2 && d <= 1) || (n1 == n2)
        }
        _ => false,
    }
}

impl SmartRules {
    pub fn matches(&self, t: &Track) -> bool {
        let words = |q: &str, hay: &str| q.split_whitespace().all(|w| hay.contains(&w.to_lowercase()));
        let hay = format!("{} {} {} {} {}", t.title, t.artist, t.album, t.genre, t.comment).to_lowercase();
        if t.status != "ok" || t.path.starts_with("stem://") {
            return false;
        }
        words(&self.text, &hay)
            && words(&self.genre, &t.genre.to_lowercase())
            && words(&self.artist, &t.artist.to_lowercase())
            && self.bpm_min.is_none_or(|m| t.bpm.is_some_and(|b| b >= m))
            && self.bpm_max.is_none_or(|m| t.bpm.is_some_and(|b| b <= m))
            && self.energy_min.is_none_or(|m| t.energy.is_some_and(|e| e >= m))
            && self.energy_max.is_none_or(|m| t.energy.is_some_and(|e| e <= m))
            && (self.keys.is_empty() || t.camelot.as_ref().is_some_and(|c| self.keys.iter().any(|k| k.eq_ignore_ascii_case(c))))
            && self.compatible_with.as_ref().is_none_or(|k| t.camelot.as_ref().is_some_and(|c| camelot_compatible(k, c)))
            && self.rating_min.is_none_or(|m| t.rating >= m)
            && (!self.never_played || t.plays == 0)
            && self.added_days.is_none_or(|d| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs() as i64).unwrap_or(0);
                t.added.is_some_and(|a| now - a <= d as i64 * 86_400)
            })
    }
}

pub struct Library {
    conn: Mutex<Connection>,
    active_workers: AtomicUsize,
}

const TRACK_COLS: &str = "id, path, title, artist, album, genre, comment, duration, bpm, key, camelot, energy, status, rating, plays, last_played, added";

fn row_to_track(r: &rusqlite::Row) -> rusqlite::Result<Track> {
    Ok(Track {
        id: r.get(0)?,
        path: r.get(1)?,
        title: r.get(2)?,
        artist: r.get(3)?,
        album: r.get(4)?,
        genre: r.get(5)?,
        comment: r.get(6)?,
        duration: r.get(7)?,
        bpm: r.get(8)?,
        key: r.get(9)?,
        camelot: r.get(10)?,
        energy: r.get(11)?,
        status: r.get(12)?,
        rating: r.get::<_, Option<i64>>(13)?.unwrap_or(0).clamp(0, 5) as u8,
        plays: r.get::<_, Option<i64>>(14)?.unwrap_or(0).max(0) as u32,
        last_played: r.get(15)?,
        added: r.get(16)?,
    })
}

#[derive(Default, Clone)]
pub struct SearchQuery {
    pub text: Option<String>,
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    pub camelot: Option<Vec<String>>,
    pub energy_min: Option<f32>,
    pub energy_max: Option<f32>,
    pub limit: Option<usize>,
    pub only_analyzed: bool,
}

impl Library {
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS folders (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS tracks (
                id INTEGER PRIMARY KEY,
                path TEXT UNIQUE NOT NULL,
                mtime INTEGER NOT NULL DEFAULT 0,
                title TEXT NOT NULL DEFAULT '',
                artist TEXT NOT NULL DEFAULT '',
                album TEXT NOT NULL DEFAULT '',
                genre TEXT NOT NULL DEFAULT '',
                comment TEXT NOT NULL DEFAULT '',
                duration REAL NOT NULL DEFAULT 0,
                bpm REAL, key TEXT, camelot TEXT, energy REAL,
                analysis TEXT, waveform BLOB,
                status TEXT NOT NULL DEFAULT 'pending',
                error TEXT
             );
             UPDATE tracks SET status='pending' WHERE status='analyzing';",
        )?;
        // v0.2: cue points (ignore "duplicate column" on existing databases)
        let _ = conn.execute("ALTER TABLE tracks ADD COLUMN cues TEXT", []);
        // v0.18: ratings and playlists
        let _ = conn.execute("ALTER TABLE tracks ADD COLUMN rating INTEGER NOT NULL DEFAULT 0", []);
        // play counts
        let _ = conn.execute("ALTER TABLE tracks ADD COLUMN plays INTEGER NOT NULL DEFAULT 0", []);
        let _ = conn.execute("ALTER TABLE tracks ADD COLUMN last_played INTEGER", []);
        // when a song joined the library (unknown for older ones)
        let _ = conn.execute("ALTER TABLE tracks ADD COLUMN added INTEGER", []);
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS playlists (id INTEGER PRIMARY KEY, name TEXT NOT NULL, smart TEXT, pos INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS playlist_tracks (playlist_id INTEGER NOT NULL, track_id INTEGER NOT NULL, pos INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS playlist_tracks_pl ON playlist_tracks (playlist_id, pos);",
        )?;
        Ok(Arc::new(Library { conn: Mutex::new(conn), active_workers: AtomicUsize::new(0) }))
    }

    pub fn folders(&self) -> Vec<String> {
        let c = self.conn.lock();
        let mut st = c.prepare("SELECT path FROM folders ORDER BY path").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().filter_map(|r| r.ok()).collect()
    }

    /// Import any mix of files and folders (folders are scanned recursively).
    /// Returns the number of tracks added or updated; unsupported files are skipped.
    pub fn add_paths(&self, paths: &[PathBuf]) -> Result<usize> {
        let mut added = 0;
        for p in paths {
            if p.is_dir() {
                added += self.add_folder(p)?;
            } else if is_audio_file(p) && self.add_file(p)? {
                added += 1;
            }
        }
        Ok(added)
    }

    /// Scan a folder recursively, add new files. Returns number of tracks added.
    pub fn add_folder(&self, folder: &Path) -> Result<usize> {
        self.conn.lock().execute("INSERT OR IGNORE INTO folders(path) VALUES (?1)", [folder.to_string_lossy()])?;
        let mut added = 0;
        let files: Vec<PathBuf> = walkdir::WalkDir::new(folder)
            .follow_links(true)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .filter(|p| is_audio_file(p))
            .collect();
        for p in files {
            if self.add_file(&p)? {
                added += 1;
            }
        }
        Ok(added)
    }

    /// Add (or refresh, if modified) a single file. Returns false if it was already up to date.
    pub fn add_file(&self, p: &Path) -> Result<bool> {
        let ps = p.to_string_lossy().to_string();
        let mtime = std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let existing: Option<i64> =
            self.conn.lock().query_row("SELECT mtime FROM tracks WHERE path=?1", [&ps], |r| r.get(0)).optional()?;
        if existing == Some(mtime) {
            return Ok(false);
        }
        let tags = read_tags(p);
        self.conn.lock().execute(
            "INSERT INTO tracks(path, mtime, title, artist, album, genre, comment, duration, status, added)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', CAST(strftime('%s','now') AS INTEGER))
             ON CONFLICT(path) DO UPDATE SET mtime=excluded.mtime, title=excluded.title, artist=excluded.artist,
               album=excluded.album, genre=excluded.genre, comment=excluded.comment, duration=excluded.duration,
               status='pending'",
            params![ps, mtime, tags.title, tags.artist, tags.album, tags.genre, tags.comment, tags.duration],
        )?;
        Ok(true)
    }

    /// Add an Audius track (metadata only; audio is streamed when needed). Returns its id.
    pub fn add_audius(&self, t: &crate::audius::AudiusTrack) -> Result<i64> {
        let path = format!("{}{}", crate::audius::SCHEME, t.id);
        let comment = format!("Audius · {} · {}", t.license.as_deref().unwrap_or("All rights reserved"), t.url);
        let c = self.conn.lock();
        c.execute(
            "INSERT INTO tracks(path, mtime, title, artist, album, genre, comment, duration, status, added)
             VALUES (?1, 0, ?2, ?3, 'Audius', ?4, ?5, ?6, 'pending', CAST(strftime('%s','now') AS INTEGER))
             ON CONFLICT(path) DO NOTHING",
            params![path, t.title, t.artist, t.genre, comment, t.duration],
        )?;
        Ok(c.query_row("SELECT id FROM tracks WHERE path=?1", [&path], |r| r.get(0))?)
    }

    /// Add a streamed track from a free source (metadata only; audio is fetched when
    /// needed). Returns its id.
    pub fn add_stream(&self, path: &str, title: &str, artist: &str, album: &str, genre: &str, comment: &str, duration: f64) -> Result<i64> {
        let c = self.conn.lock();
        c.execute(
            "INSERT INTO tracks(path, mtime, title, artist, album, genre, comment, duration, status, added)
             VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', CAST(strftime('%s','now') AS INTEGER))
             ON CONFLICT(path) DO NOTHING",
            params![path, title, artist, album, genre, comment, duration],
        )?;
        Ok(c.query_row("SELECT id FROM tracks WHERE path=?1", [path], |r| r.get(0))?)
    }

    /// Library id for a full streamed-track path (ia://…, jam://…), if added.
    pub fn stream_track_id(&self, path: &str) -> Option<i64> {
        self.conn.lock().query_row("SELECT id FROM tracks WHERE path=?1", [path], |r| r.get(0)).optional().ok().flatten()
    }

    /// Add a stem track (rendered from its recipe when needed). Returns its id; an existing
    /// one that failed before is queued again.
    pub fn add_stem(&self, path: &str, title: &str, artist: &str, genre: &str, comment: &str, duration: f64) -> Result<i64> {
        let c = self.conn.lock();
        c.execute(
            "INSERT INTO tracks(path, mtime, title, artist, album, genre, comment, duration, status)
             VALUES (?1, 0, ?2, ?3, 'Stems', ?4, ?5, ?6, 'pending')
             ON CONFLICT(path) DO UPDATE SET status = CASE WHEN status='error' THEN 'pending' ELSE status END",
            params![path, title, artist, genre, comment, duration],
        )?;
        Ok(c.query_row("SELECT id FROM tracks WHERE path=?1", [path], |r| r.get(0))?)
    }

    pub fn track_error(&self, id: i64) -> Option<String> {
        self.conn.lock().query_row("SELECT error FROM tracks WHERE id=?1", [id], |r| r.get(0)).optional().ok().flatten().flatten()
    }

    /// Queue a failed track for analysis again.
    pub fn retry(&self, id: i64) -> Result<()> {
        self.conn.lock().execute("UPDATE tracks SET status='pending' WHERE id=?1", [id])?;
        Ok(())
    }

    /// Analyze a failed song again. False if it isn't failed (already queued, working or done).
    pub fn retry_failed(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().execute("UPDATE tracks SET status='pending' WHERE id=?1 AND status='error'", [id])? > 0)
    }

    /// Put the playlists in this order (any not listed keep their place after these).
    pub fn playlists_order(&self, ids: &[i64]) -> Result<()> {
        let mut c = self.conn.lock();
        let tx = c.transaction()?;
        for (i, id) in ids.iter().enumerate() {
            tx.execute("UPDATE playlists SET pos=?1 WHERE id=?2", params![i as i64 - ids.len() as i64, id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Library id for a file path, if it's in the library.
    pub fn id_for_path(&self, path: &str) -> Option<i64> {
        self.conn.lock().query_row("SELECT id FROM tracks WHERE path=?1", [path], |r| r.get(0)).optional().ok().flatten()
    }

    /// Library id for an Audius track id, if added.
    pub fn audius_track_id(&self, audius_id: &str) -> Option<i64> {
        let path = format!("{}{}", crate::audius::SCHEME, audius_id);
        self.conn.lock().query_row("SELECT id FROM tracks WHERE path=?1", [&path], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn cues(&self, id: i64) -> TrackCues {
        let c = self.conn.lock();
        let s: Option<String> = c.query_row("SELECT cues FROM tracks WHERE id=?1", [id], |r| r.get(0)).optional().ok().flatten().flatten();
        s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn set_cues(&self, id: i64, cues: &TrackCues) -> Result<()> {
        self.conn.lock().execute("UPDATE tracks SET cues=?1 WHERE id=?2", params![serde_json::to_string(cues)?, id])?;
        Ok(())
    }

    /// Forget tracks (files on disk are never touched).
    pub fn remove(&self, ids: &[i64]) -> Result<usize> {
        let c = self.conn.lock();
        let mut n = 0;
        for id in ids {
            n += c.execute("DELETE FROM tracks WHERE id=?1", [id])?;
            c.execute("DELETE FROM playlist_tracks WHERE track_id=?1", [id])?;
        }
        Ok(n)
    }

    // ------------------------------------------------------------ ratings & playlists

    /// Fix a song's title / artist / genre by hand (the file itself isn't touched).
    pub fn set_info(&self, id: i64, title: &str, artist: &str, genre: &str) -> Result<()> {
        self.conn.lock().execute(
            "UPDATE tracks SET title=?1, artist=?2, genre=?3 WHERE id=?4",
            params![title.trim(), artist.trim(), genre.trim(), id],
        )?;
        Ok(())
    }

    /// A song started playing in a set.
    pub fn mark_played(&self, id: i64) -> Result<()> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        // a vocals / instrumental part counts for its song (stem://<song id>/<part>)
        let c = self.conn.lock();
        let path: Option<String> = c.query_row("SELECT path FROM tracks WHERE id=?1", [id], |r| r.get(0)).optional()?;
        let id = path
            .as_deref()
            .and_then(|p| p.strip_prefix("stem://"))
            .and_then(|r| r.split('/').next())
            .and_then(|n| n.parse::<i64>().ok())
            .unwrap_or(id);
        c.execute("UPDATE tracks SET plays=plays+1, last_played=?1 WHERE id=?2", params![now, id])?;
        Ok(())
    }

    pub fn set_rating(&self, id: i64, stars: u8) -> Result<()> {
        self.conn.lock().execute("UPDATE tracks SET rating=?1 WHERE id=?2", params![stars.min(5) as i64, id])?;
        Ok(())
    }

    pub fn playlists(&self) -> Vec<Playlist> {
        let rows: Vec<(i64, String, Option<String>)> = {
            let c = self.conn.lock();
            let mut st = c.prepare("SELECT id, name, smart FROM playlists ORDER BY pos, id").unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().filter_map(|r| r.ok()).collect()
        };
        let all = if rows.iter().any(|r| r.2.is_some()) { self.all() } else { vec![] };
        rows.into_iter()
            .map(|(id, name, smart)| {
                let smart: Option<SmartRules> = smart.and_then(|s| serde_json::from_str(&s).ok());
                let tracks = match &smart {
                    Some(r) => {
                        let mut v: Vec<i64> = all.iter().filter(|t| r.matches(t)).map(|t| t.id).collect();
                        if let Some(n) = r.limit {
                            v.sort_unstable_by(|a, b| b.cmp(a)); // newest first
                            v.truncate(n);
                        }
                        v
                    }
                    None => {
                        let c = self.conn.lock();
                        let mut st = c.prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id=?1 ORDER BY pos").unwrap();
                        st.query_map([id], |r| r.get(0)).unwrap().filter_map(|r| r.ok()).collect()
                    }
                };
                Playlist { id, name, smart, tracks }
            })
            .collect()
    }

    pub fn playlist_create(&self, name: &str, smart: Option<&SmartRules>) -> Result<i64> {
        let c = self.conn.lock();
        let pos: i64 = c.query_row("SELECT COALESCE(MAX(pos), 0) + 1 FROM playlists", [], |r| r.get(0))?;
        c.execute(
            "INSERT INTO playlists (name, smart, pos) VALUES (?1, ?2, ?3)",
            params![name, smart.map(|s| serde_json::to_string(s).unwrap_or_default()), pos],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn playlist_update(&self, id: i64, name: Option<&str>, smart: Option<&SmartRules>) -> Result<()> {
        let c = self.conn.lock();
        if let Some(n) = name {
            c.execute("UPDATE playlists SET name=?1 WHERE id=?2", params![n, id])?;
        }
        if let Some(s) = smart {
            c.execute("UPDATE playlists SET smart=?1 WHERE id=?2", params![serde_json::to_string(s)?, id])?;
        }
        Ok(())
    }

    pub fn playlist_delete(&self, id: i64) -> Result<()> {
        let c = self.conn.lock();
        c.execute("DELETE FROM playlist_tracks WHERE playlist_id=?1", [id])?;
        c.execute("DELETE FROM playlists WHERE id=?1", [id])?;
        Ok(())
    }

    /// Replace a (hand-made) playlist's tracks, in order.
    pub fn playlist_set_tracks(&self, id: i64, tracks: &[i64]) -> Result<()> {
        let mut c = self.conn.lock();
        let smart: Option<String> = c.query_row("SELECT smart FROM playlists WHERE id=?1", [id], |r| r.get(0)).optional()?.ok_or_else(|| anyhow::anyhow!("no playlist {id}"))?;
        if smart.is_some() {
            anyhow::bail!("an intelligent playlist picks its own tracks — edit its rules");
        }
        let tx = c.transaction()?;
        tx.execute("DELETE FROM playlist_tracks WHERE playlist_id=?1", [id])?;
        for (i, t) in tracks.iter().enumerate() {
            tx.execute("INSERT INTO playlist_tracks (playlist_id, track_id, pos) VALUES (?1, ?2, ?3)", params![id, t, i as i64])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn track(&self, id: i64) -> Option<Track> {
        let c = self.conn.lock();
        c.query_row(&format!("SELECT {TRACK_COLS} FROM tracks WHERE id=?1"), [id], row_to_track).optional().ok().flatten()
    }

    pub fn analysis(&self, id: i64) -> Option<Analysis> {
        let c = self.conn.lock();
        let s: Option<String> =
            c.query_row("SELECT analysis FROM tracks WHERE id=?1", [id], |r| r.get(0)).optional().ok().flatten().flatten();
        s.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn waveform(&self, id: i64) -> Option<Vec<u8>> {
        let c = self.conn.lock();
        c.query_row("SELECT waveform FROM tracks WHERE id=?1", [id], |r| r.get(0)).optional().ok().flatten().flatten()
    }

    pub fn all(&self) -> Vec<Track> {
        self.search(&SearchQuery { limit: Some(100_000), ..Default::default() })
    }

    pub fn search(&self, q: &SearchQuery) -> Vec<Track> {
        let mut sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE 1=1");
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(t) = q.text.as_ref().filter(|t| !t.trim().is_empty()) {
            for word in t.split_whitespace() {
                sql.push_str(" AND (title LIKE ? OR artist LIKE ? OR album LIKE ? OR genre LIKE ? OR comment LIKE ? OR path LIKE ?)");
                let w = format!("%{}%", word);
                for _ in 0..6 {
                    args.push(w.clone().into());
                }
            }
        }
        if let Some(v) = q.bpm_min {
            sql.push_str(" AND bpm >= ?");
            args.push(v.into());
        }
        if let Some(v) = q.bpm_max {
            sql.push_str(" AND bpm <= ?");
            args.push(v.into());
        }
        if let Some(v) = q.energy_min {
            sql.push_str(" AND energy >= ?");
            args.push((v as f64).into());
        }
        if let Some(v) = q.energy_max {
            sql.push_str(" AND energy <= ?");
            args.push((v as f64).into());
        }
        if let Some(keys) = q.camelot.as_ref().filter(|k| !k.is_empty()) {
            sql.push_str(&format!(" AND camelot IN ({})", vec!["?"; keys.len()].join(",")));
            for k in keys {
                args.push(k.to_uppercase().into());
            }
        }
        if q.only_analyzed {
            sql.push_str(" AND status='ok'");
        }
        sql.push_str(" ORDER BY artist COLLATE NOCASE, title COLLATE NOCASE LIMIT ?");
        args.push((q.limit.unwrap_or(50) as i64).into());
        let c = self.conn.lock();
        let mut st = c.prepare(&sql).unwrap();
        st.query_map(rusqlite::params_from_iter(args), row_to_track).unwrap().filter_map(|r| r.ok()).collect()
    }

    pub fn counts(&self) -> (usize, usize) {
        let c = self.conn.lock();
        let total: i64 = c.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0)).unwrap_or(0);
        let pending: i64 =
            c.query_row("SELECT COUNT(*) FROM tracks WHERE status IN ('pending','analyzing')", [], |r| r.get(0)).unwrap_or(0);
        (total as usize, pending as usize)
    }

    /// Re-queue every track for analysis (e.g. after changing the BPM range).
    pub fn reanalyze_all(&self) -> Result<usize> {
        Ok(self.conn.lock().execute("UPDATE tracks SET status='pending' WHERE status IN ('ok','error')", [])?)
    }

    pub fn set_bpm(&self, id: i64, bpm: f64) -> Result<()> {
        if let Some(a) = self.analysis(id) {
            self.set_grid(id, bpm, a.first_beat)?;
        }
        Ok(())
    }

    /// A hand-edited beat grid; `bpm` None = back to the analyzed grid.
    pub fn set_grid(&self, id: i64, bpm: f64, first_beat: f64) -> Result<Analysis> {
        let mut a = self.analysis(id).ok_or_else(|| anyhow::anyhow!("track {id} is not analyzed"))?;
        crate::analysis::regrid(&mut a, bpm, first_beat);
        if a.grid_orig.is_some_and(|[b, f]| (b - a.bpm).abs() < 1e-9 && (f - a.first_beat).abs() < 1e-9) {
            a.grid_orig = None; // back where the analysis put it
        }
        STRUCTURE_DIRTY.store(true, Ordering::SeqCst);
        self.conn.lock().execute("UPDATE tracks SET bpm=?1, analysis=?2 WHERE id=?3", params![a.bpm, serde_json::to_string(&a)?, id])?;
        Ok(a)
    }

    fn claim_pending(&self) -> Option<(i64, String, String)> {
        let c = self.conn.lock();
        let row: Option<(i64, String, String)> = c
            .query_row(
                "SELECT id, path, genre || ' ' || path FROM tracks WHERE status='pending' ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()
            .flatten();
        if let Some((id, _, _)) = &row {
            let _ = c.execute("UPDATE tracks SET status='analyzing' WHERE id=?1", [id]);
        }
        row
    }

    fn analyze_one(&self, id: i64, path: &str, hint: &str) {
        let res = (|| -> Result<(Analysis, Vec<u8>)> {
            let d = decode::load(path)?;
            if path.starts_with(crate::stems::SCHEME) {
                let (a, wf) = crate::stems::analyze(self, path, &d)?;
                return Ok((a, wf.to_bytes()));
            }
            let (mut a, wf) = analysis::analyze(&d.samples, d.sample_rate);
            let bpm = a.bpm;
            correct_tempo_for_genre(&mut a, hint);
            if a.bpm != bpm {
                a.phrase_group = analysis::phrase_structure(&a, &d.samples, d.sample_rate);
            }
            Ok((a, wf.to_bytes()))
        })();
        let c = self.conn.lock();
        match res {
            Ok((a, wf)) => {
                let _ = c.execute(
                    "UPDATE tracks SET bpm=?1, key=?2, camelot=?3, energy=?4, duration=?5, analysis=?6, waveform=?7,
                     status='ok', error=NULL WHERE id=?8",
                    params![a.bpm, a.key, a.camelot, a.energy as f64, a.duration, serde_json::to_string(&a).unwrap(), wf, id],
                );
            }
            Err(e) => {
                let _ = c.execute("UPDATE tracks SET status='error', error=?1 WHERE id=?2", params![e.to_string(), id]);
            }
        }
    }

    /// Background: work out the song structure (`phrase_group`) for analysed tracks that
    /// don't have it yet (tracks from before it existed, or after a beat-grid edit).
    pub fn ensure_structure(self: &Arc<Self>) {
        if !STRUCTURE_DIRTY.load(Ordering::SeqCst) || STRUCTURE_RUNNING.swap(true, Ordering::SeqCst) {
            return;
        }
        STRUCTURE_DIRTY.store(false, Ordering::SeqCst);
        let lib = self.clone();
        std::thread::spawn(move || {
            let todo: Vec<(i64, String)> = {
                let c = lib.conn.lock();
                let mut st = c.prepare("SELECT id, path, analysis FROM tracks WHERE status='ok' AND analysis IS NOT NULL").unwrap();
                st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
                    .map(|rows| rows.flatten().filter(|(_, _, a)| !a.contains("\"phrase_group\"")).map(|(id, p, _)| (id, p)).collect())
                    .unwrap_or_default()
            };
            for (id, path) in todo {
                let Some(mut a) = lib.analysis(id) else { continue };
                if a.bars < analysis::PHRASE {
                    continue;
                }
                if let Ok(d) = decode::load(&path) {
                    a.phrase_group = analysis::phrase_structure(&a, &d.samples, d.sample_rate);
                    if let Ok(js) = serde_json::to_string(&a) {
                        let _ = lib.conn.lock().execute("UPDATE tracks SET analysis=?1 WHERE id=?2", params![js, id]);
                    }
                }
            }
            STRUCTURE_RUNNING.store(false, Ordering::SeqCst);
        });
    }

    /// Spawn analysis workers if none are running. `on_progress` fires after every track.
    pub fn ensure_workers(self: &Arc<Self>, on_progress: Arc<dyn Fn() + Send + Sync>) {
        if self.active_workers.load(Ordering::SeqCst) > 0 {
            return;
        }
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).clamp(1, 4);
        for _ in 0..n {
            self.active_workers.fetch_add(1, Ordering::SeqCst);
            let lib = self.clone();
            let cb = on_progress.clone();
            std::thread::spawn(move || {
                while let Some((id, path, hint)) = lib.claim_pending() {
                    lib.analyze_one(id, &path, &hint);
                    cb();
                }
                lib.active_workers.fetch_sub(1, Ordering::SeqCst);
                cb();
            });
        }
    }
}

/// Some analysed tracks may lack their song structure (set at startup and after grid edits).
static STRUCTURE_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static STRUCTURE_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tempo detectors commonly land on 1/2 or 2/3 of the true tempo for breakbeat
/// genres; genre/folder hints let us fix the obvious cases.
fn correct_tempo_for_genre(a: &mut Analysis, hint: &str) {
    let h = hint.to_lowercase();
    let is_dnb = ["drum and bass", "drum & bass", "drum n bass", "drum'n'bass", "dnb", "d&b", "jungle", "liquid", "neurofunk"]
        .iter()
        .any(|k| h.contains(k));
    if !is_dnb {
        return;
    }
    let factor = if (80.0..95.0).contains(&a.bpm) {
        2.0
    } else if (110.0..120.0).contains(&a.bpm) {
        1.5
    } else {
        return;
    };
    let new_bpm = (a.bpm * factor * 100.0).round() / 100.0;
    let ratio = factor;
    a.bpm = new_bpm;
    a.bars = ((a.duration - a.first_beat) / (240.0 / new_bpm)).floor() as usize;
    a.mix_out_bar = (a.mix_out_bar as f64 * ratio) as usize;
    for s in &mut a.sections {
        s.start_bar = (s.start_bar as f64 * ratio) as usize;
        s.end_bar = ((s.end_bar as f64 * ratio) as usize).min(a.bars);
    }
}

pub fn is_audio_file(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    !name.starts_with("._")
        && p.extension().and_then(|e| e.to_str()).map(|e| AUDIO_EXTENSIONS.contains(&e.to_lowercase().as_str())).unwrap_or(false)
}

struct Tags {
    title: String,
    artist: String,
    album: String,
    genre: String,
    comment: String,
    duration: f64,
}

fn read_tags(p: &Path) -> Tags {
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
    let mut t = Tags { title: stem.clone(), artist: String::new(), album: String::new(), genre: String::new(), comment: String::new(), duration: 0.0 };
    if let Ok(tagged) = lofty::read_from_path(p) {
        t.duration = tagged.properties().duration().as_secs_f64();
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            if let Some(v) = tag.title() {
                t.title = v.to_string();
            }
            t.artist = tag.artist().map(|s| s.to_string()).unwrap_or_default();
            t.album = tag.album().map(|s| s.to_string()).unwrap_or_default();
            t.genre = tag.genre().map(|s| s.to_string()).unwrap_or_default();
            t.comment = tag.comment().map(|s| s.to_string()).unwrap_or_default();
        }
    }
    if t.artist.is_empty() {
        if let Some((a, title)) = stem.split_once(" - ") {
            t.artist = a.trim().to_string();
            if t.title == stem {
                t.title = title.trim().to_string();
            }
        }
    }
    t
}
