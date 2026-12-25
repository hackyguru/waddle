#![recursion_limit = "256"]
mod agent;
mod artwork;
pub mod audius;
pub mod ia;
pub mod jam;
pub mod youtube;
pub mod stems;
pub mod lyrics;
pub mod analysis;
pub mod automix;
mod copilot;
mod core;
pub mod decode;
pub mod engine;
pub mod fx;
pub mod radio;
pub mod stream;
pub mod recorder;
pub mod viz;
pub mod sampler;
pub mod library;
mod mcp;
pub mod midi;
pub mod settings;
pub mod songmap;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{Emitter, Manager, State};

use crate::core::{Core, DjState, LogEntry, UiState};
use crate::engine::{Cmd, Param};
use crate::library::{Library, Track};

type CoreState<'a> = State<'a, Arc<Core>>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

#[tauri::command]
fn get_state(core: CoreState) -> UiState {
    core.ui_state()
}

#[tauri::command]
fn get_log(core: CoreState) -> Vec<LogEntry> {
    core.dj.lock().log.clone()
}

#[tauri::command]
async fn get_library(core: CoreState<'_>) -> Result<Vec<Track>, String> {
    Ok(core.lib.all())
}

/// Remove tracks from the library (and from the queue). Files on disk are left alone.
#[tauri::command]
fn remove_tracks(core: CoreState, track_ids: Vec<i64>) -> Result<usize, String> {
    let loaded: Vec<i64> = core.engine.status().decks.iter().filter_map(|d| d.track_id).collect();
    let ids: Vec<i64> = track_ids.into_iter().filter(|id| !loaded.contains(id)).collect();
    core.dj.lock().queue.retain(|id| !ids.contains(id));
    let n = core.lib.remove(&ids).map_err(err)?;
    core.refresh_counts();
    let _ = core.app.emit("library://changed", ());
    Ok(n)
}

#[tauri::command]
fn get_folders(core: CoreState) -> Vec<String> {
    core.lib.folders()
}

/// Import files and/or folders (from the file picker or drag-and-drop).
#[tauri::command]
async fn import_paths(core: CoreState<'_>, paths: Vec<String>) -> Result<usize, String> {
    let core = core.inner().clone();
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    tauri::async_runtime::spawn_blocking(move || core.add_paths(&paths)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
async fn get_waveform(core: CoreState<'_>, track_id: i64) -> Result<tauri::ipc::Response, String> {
    core.lib.waveform(track_id).map(tauri::ipc::Response::new).ok_or_else(|| "no waveform".into())
}

/// Cover art for a track (embedded picture as a data URL, or the Audius artwork URL).
#[tauri::command]
async fn get_artwork(core: CoreState<'_>, track_id: i64) -> Result<Option<String>, String> {
    let Some(t) = core.lib.track(track_id) else { return Ok(None) };
    tauri::async_runtime::spawn_blocking(move || artwork::get(&t.path)).await.map_err(err)
}

#[tauri::command]
fn get_analysis(core: CoreState, track_id: i64) -> Option<analysis::Analysis> {
    core.lib.analysis(track_id)
}

/// Load a track. During an autopilot set, loading onto the idle deck means
/// "play this next": it's armed to mix in at the next phrase.
#[tauri::command]
async fn load_deck(core: CoreState<'_>, deck: usize, track_id: i64) -> Result<Option<String>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let st = core.engine.status();
        let deck = deck.min(1);
        core.human(Some(deck), &format!("loaded {}", core.track_name(track_id)));
        let autopilot = core.dj.lock().autopilot;
        if autopilot && st.decks[st.master].playing && deck != st.master {
            return core.play_next(track_id, true).map(Some).map_err(err);
        }
        if st.decks[deck].playing {
            return Err("That deck is playing — load onto the other deck".into());
        }
        core.load_to_deck(deck, track_id, 0.0).map(|_| None).map_err(err)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn play_next(core: CoreState<'_>, track_id: i64, soon: bool) -> Result<String, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.play_next(track_id, soon)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
fn deck_play(core: CoreState, deck: usize) {
    core.human(Some(deck), "play");
    core.deck_play(deck);
}

#[tauri::command]
fn make_stems(
    core: CoreState,
    track_ids: Vec<i64>,
    part: String,
    target_bpm: Option<f64>,
    feel: Option<String>,
    semitones: Option<i32>,
    match_key_of: Option<i64>,
) -> Result<Vec<i64>, String> {
    let part = stems::Part::parse(&part).ok_or("part must be vocals or instrumental")?;
    core.make_stems(&track_ids, part, target_bpm, feel.as_deref().unwrap_or("auto"), semitones, match_key_of, false)
        .map(|v| v.into_iter().map(|x| x.1).collect())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_deck_stems(core: CoreState, deck: usize, vocals: bool, music: bool) -> Result<String, String> {
    core.human(Some(deck.min(1)), &format!("vocals {} music {}", if vocals { "on" } else { "off" }, if music { "on" } else { "off" }));
    core.set_deck_stems(deck, vocals, music, false).map_err(err)
}

#[tauri::command]
fn deck_eject(core: CoreState, deck: usize) {
    core.human_eject(deck.min(1));
}

#[tauri::command]
fn deck_pause(core: CoreState, deck: usize) {
    core.human(Some(deck), "pause");
    core.engine.send(Cmd::Pause(deck.min(1)));
}

#[tauri::command]
fn deck_seek(core: CoreState, deck: usize, sec: f64) {
    core.human_seek(deck.min(1), "moved the playhead");
    core.engine.send(Cmd::Seek { deck: deck.min(1), sec });
}

#[tauri::command]
fn set_param(core: CoreState, deck: usize, param: Param, value: f32) {
    core.human(Some(deck), &format!("{} {:.2}", format!("{param:?}").to_lowercase(), value));
    core.engine.send(Cmd::SetParam { deck: deck.min(1), param, value });
}

#[tauri::command]
fn set_crossfader(core: CoreState, value: f32) {
    core.human(None, &format!("crossfader {value:+.2}"));
    core.engine.send(Cmd::SetCrossfader(value));
}

#[tauri::command]
fn queue_set(core: CoreState, track_ids: Vec<i64>) -> Result<Vec<i64>, String> {
    core.queue_tracks(track_ids, true).map_err(err)
}

/// Write songs to an .m3u8 playlist file other apps can open. Streamed (Audius) and
/// separated (stem) songs have no file to point at, so they're left out.
#[tauri::command]
fn export_m3u(core: CoreState, ids: Vec<i64>, path: String) -> Result<(usize, usize), String> {
    let mut out = String::from("#EXTM3U\n");
    let (mut n, mut skipped) = (0, 0);
    for id in ids {
        match core.lib.track(id) {
            Some(t) if std::path::Path::new(&t.path).is_absolute() => {
                let name = if t.artist.is_empty() { t.title.clone() } else { format!("{} - {}", t.artist, t.title) };
                out.push_str(&format!("#EXTINF:{},{}\n{}\n", t.duration.round() as i64, name.replace('\n', " "), t.path));
                n += 1;
            }
            _ => skipped += 1,
        }
    }
    std::fs::write(&path, out).map_err(|e| e.to_string())?;
    Ok((n, skipped))
}

/// "%20" and friends in a file:// URL back to characters.
fn percent_decode(s: &str) -> String {
    let hex = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "/a/./b/../c" → "/a/c", without touching the disk (canonicalize would also resolve symlinks,
/// which a folder scan doesn't).
fn tidy_path(p: &std::path::Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// The songs an .m3u / .m3u8 file lists: absolute, relative to the file, or file:// URLs.
/// Returns the files that exist and how many entries were missing.
fn m3u_files(path: &std::path::Path) -> std::io::Result<(Vec<PathBuf>, usize)> {
    let text = String::from_utf8_lossy(&std::fs::read(path)?).into_owned();
    let base = path.parent().map(PathBuf::from).unwrap_or_default();
    let (mut files, mut missing) = (Vec::new(), 0);
    for line in text.lines() {
        let l = line.trim().trim_start_matches('\u{feff}');
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let l = match l.strip_prefix("file://").or_else(|| l.strip_prefix("file:")) {
            Some(u) => percent_decode(u.strip_prefix("localhost").unwrap_or(u)),
            None => l.replace('\\', "/"),
        };
        let p = PathBuf::from(&l);
        // the same spelling a folder scan stores, so a song already in the library is found, not added twice
        let p = tidy_path(&if p.is_absolute() { p } else { base.join(p) });
        if p.is_file() {
            files.push(p);
        } else {
            missing += 1;
        }
    }
    Ok((files, missing))
}

/// Import an .m3u / .m3u8 playlist: its songs join the library and a playlist named
/// after the file holds them in order. Returns (playlist id, songs, missing entries).
#[tauri::command]
async fn import_m3u(core: CoreState<'_>, path: String) -> Result<(i64, usize, usize), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(i64, usize, usize), String> {
        let p = std::path::Path::new(&path);
        let (files, missing) = m3u_files(p).map_err(err)?;
        if files.is_empty() {
            return Err(format!("None of the songs in {} were found on this Mac", p.file_name().map(|f| f.to_string_lossy()).unwrap_or_default()));
        }
        core.add_paths(&files).map_err(err)?;
        let ids: Vec<i64> = files.iter().filter_map(|f| core.lib.id_for_path(&f.to_string_lossy())).collect();
        // listed files that aren't music were skipped by the import: count them as not found
        let missing = missing + files.len() - ids.len();
        if ids.is_empty() {
            return Err("None of the songs in that playlist could be imported".into());
        }
        let name = p.file_stem().map(|s| s.to_string_lossy().trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Imported".into());
        let id = core.lib.playlist_create(&name, None).map_err(err)?;
        core.lib.playlist_set_tracks(id, &ids).map_err(err)?;
        let _ = core.app.emit("playlists://changed", ());
        Ok((id, ids.len(), missing))
    })
    .await
    .map_err(err)?
}

/// Reveal `p` in the OS file manager, selecting it: Finder (-R) on macOS,
/// Explorer `/select,` on Windows, the parent folder via xdg-open elsewhere.
fn reveal_in_file_manager(p: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let mut child = std::process::Command::new("open").arg("-R").arg(p).spawn().map_err(|e| e.to_string())?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
    #[cfg(windows)]
    {
        std::process::Command::new("explorer").arg("/select,").arg(p).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        std::process::Command::new("xdg-open").arg(p.parent().unwrap_or(p)).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Show a song's file in the file manager (local files only).
#[tauri::command]
fn reveal_track(core: CoreState, id: i64) -> Result<(), String> {
    let t = core.lib.track(id).ok_or("Unknown song")?;
    let p = std::path::Path::new(&t.path);
    if !p.is_absolute() || !p.exists() {
        return Err("That song isn't a local file".into());
    }
    reveal_in_file_manager(p)
}

/// A new set: forget what's been played (the AI may pick those songs again).
#[tauri::command]
fn history_clear(core: CoreState) {
    // the song on air now opens the new set
    let st = core.engine.status();
    let md = &st.decks[st.master];
    let on_air = md.track_id.filter(|_| md.playing);
    let mut dj = core.dj.lock();
    dj.history.clear();
    dj.history_at.clear();
    if let Some(id) = on_air {
        dj.played(id);
        // it was already counted when it started
        dj.unrecorded.retain(|x| *x != id);
    }
}

#[tauri::command]
fn queue_add(core: CoreState, track_ids: Vec<i64>) -> Result<Vec<i64>, String> {
    core.queue_tracks(track_ids, false).map_err(err)
}

#[tauri::command]
fn start_set(core: CoreState) -> Result<String, String> {
    let core = core.inner().clone();
    let playing = core.engine.status().decks.iter().any(|d| d.playing);
    let (empty, brief) = {
        let dj = core.dj.lock();
        (dj.queue.is_empty(), dj.brief.clone())
    };
    // the autopilot takes over both decks: per-deck queues and loops off
    for d in 0..2 {
        core.deck_queue_clear(d);
        core.set_repeat(d, false);
    }
    if empty && !playing {
        let has_claude = agent::available(&core);
        if has_claude && brief.is_some() {
            agent::spawn_set(core.clone(), brief.unwrap());
            return Ok("Asking the AI DJ to build a set".into());
        }
        let all = core.lib.all();
        let seed = automix::pick_seed(&all, brief.as_deref().unwrap_or("")).ok_or("Library is empty — add a music folder first")?;
        core.queue_tracks(vec![seed], true).map_err(err)?;
    }
    core.request_start();
    Ok("Starting".into())
}

/// Add to a deck's queue, or with `now` put it on the deck right away (blends in on the beat
/// if the deck is playing).
#[tauri::command]
async fn deck_queue_add(
    core: CoreState<'_>,
    deck: usize,
    track_id: i64,
    start_bar: Option<f64>,
    end_bar: Option<f64>,
    label: Option<String>,
    fade_bars: Option<f64>,
    at: Option<usize>,
    now: Option<bool>,
) -> Result<String, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if now == Some(true) {
            core.deck_play_now(deck, track_id, start_bar, end_bar, label, fade_bars, false)
        } else {
            core.deck_queue_add(deck, track_id, start_bar, end_bar, label, fade_bars, at, false)
        }
    })
    .await
    .map_err(err)?
    .map_err(err)
}

#[tauri::command]
async fn deck_skip(core: CoreState<'_>, deck: usize) -> Result<String, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.deck_skip(deck)).await.map_err(err)?.map_err(err)
}

/// A song's lyrics for the lyrics panel: state, and its lines with times. `start` = transcribe
/// it now if it hasn't been.
#[tauri::command]
fn get_lyrics(track_id: i64, start: bool) -> serde_json::Value {
    let (state, error) = lyrics::state(track_id);
    if state == "none" && start {
        lyrics::ensure_bg(track_id);
    }
    let (state, _) = lyrics::state(track_id);
    let l = lyrics::get(track_id);
    serde_json::json!({
        "state": state,
        "error": error,
        "language": l.as_ref().and_then(|l| l.language.clone()),
        "lines": l.as_ref().map(|l| l.lines.iter().map(|x| serde_json::json!({"text": x.text, "s": x.s, "e": x.e, "w0": x.w0, "w1": x.w1})).collect::<Vec<_>>()).unwrap_or_default(),
        // [word, start, end] — for the lyrics under the waveforms
        "words": l.as_ref().map(|l| l.words.iter().map(|w| serde_json::json!([w.w, w.s, w.e])).collect::<Vec<_>>()).unwrap_or_default(),
    })
}

#[tauri::command]
async fn find_lyric(core: CoreState<'_>, track_id: i64, phrase: String, bars: Option<f64>) -> Result<Vec<crate::core::LyricHit>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.lyric_hits(track_id, &phrase, bars)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn lyric_loop(
    core: CoreState<'_>,
    deck: usize,
    track_id: i64,
    phrase: Option<String>,
    start_sec: Option<f64>,
    end_sec: Option<f64>,
    occurrence: Option<usize>,
    bars: Option<f64>,
    vocals_only: Option<bool>,
) -> Result<String, String> {
    let core = core.inner().clone();
    let span = start_sec.zip(end_sec);
    tauri::async_runtime::spawn_blocking(move || core.lyric_loop(deck, track_id, phrase.as_deref(), span, occurrence, bars, vocals_only, false))
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
fn set_loop_region(core: CoreState, deck: usize, start_sec: f64, end_sec: f64) -> Result<(f64, f64), String> {
    core.human(Some(deck.min(1)), "set a loop");
    core.set_loop_region(deck, start_sec, end_sec).map_err(err)
}

#[tauri::command]
fn mix_to(core: CoreState, deck: usize, style: String, bars: Option<f64>) -> Result<String, String> {
    let style: automix::Style = serde_json::from_value(json!(style)).map_err(|_| format!("unknown style {style}"))?;
    core.human(Some(deck.min(1)), "mix to this deck");
    core.mix_to(deck, style, bars, false).map_err(err)
}

#[tauri::command]
fn set_loop_fade(core: CoreState, deck: usize, fade_in: f32, fade_out: f32) -> String {
    core.human(Some(deck.min(1)), "loop fades");
    core.set_loop_fade(deck, fade_in, fade_out, false)
}

#[tauri::command]
fn deck_perf(core: CoreState, deck: usize, action: String, value: Option<f64>) -> Result<String, String> {
    let what = format!("{}{}", action.replace('_', " "), value.map(|v| format!(" {v}")).unwrap_or_default());
    if matches!(action.as_str(), "beat_jump" | "loop_move") {
        core.human_seek(deck.min(1), &what);
    } else {
        core.human(Some(deck.min(1)), &what);
    }
    core.deck_perf(deck, &action, value, false).map_err(err)
}

#[tauri::command]
fn set_fx(core: CoreState, deck: usize, kind: Option<String>, beats: Option<f32>, level: Option<f32>, on: Option<bool>, for_beats: Option<f64>) -> Result<String, String> {
    core.human(Some(deck.min(1)), &format!("fx {}", kind.as_deref().unwrap_or("")));
    let kind = match kind {
        Some(k) => Some(serde_json::from_value::<fx::FxKind>(json!(k)).map_err(|_| format!("unknown effect {k}"))?),
        None => None,
    };
    core.deck_fx(deck, kind, beats, level, on, for_beats, false).map_err(err)
}

#[tauri::command]
fn grid_edit(core: CoreState, deck: usize, op: String, value: Option<f64>) -> Result<analysis::Analysis, String> {
    core.grid_edit(deck, &op, value, false).map(|(_, a)| a).map_err(err)
}

#[tauri::command]
fn get_playlists(core: CoreState) -> Vec<library::Playlist> {
    core.lib.playlists()
}

#[tauri::command]
fn playlist_create(core: CoreState, name: String, smart: Option<library::SmartRules>, tracks: Option<Vec<i64>>) -> Result<i64, String> {
    let id = core.lib.playlist_create(name.trim(), smart.as_ref()).map_err(err)?;
    if let Some(t) = tracks {
        core.lib.playlist_set_tracks(id, &t).map_err(err)?;
    }
    let _ = core.app.emit("playlists://changed", ());
    Ok(id)
}

#[tauri::command]
fn playlist_update(core: CoreState, id: i64, name: Option<String>, smart: Option<library::SmartRules>, tracks: Option<Vec<i64>>) -> Result<(), String> {
    core.lib.playlist_update(id, name.as_deref().map(str::trim), smart.as_ref()).map_err(err)?;
    if let Some(t) = tracks {
        core.lib.playlist_set_tracks(id, &t).map_err(err)?;
    }
    let _ = core.app.emit("playlists://changed", ());
    Ok(())
}

#[tauri::command]
fn playlist_delete(core: CoreState, id: i64) -> Result<(), String> {
    core.lib.playlist_delete(id).map_err(err)?;
    let _ = core.app.emit("playlists://changed", ());
    Ok(())
}

#[tauri::command]
fn set_rating(core: CoreState, track_id: i64, stars: u8) -> Result<(), String> {
    core.lib.set_rating(track_id, stars).map_err(err)?;
    let _ = core.app.emit("library://changed", ());
    let _ = core.app.emit("playlists://changed", ());
    Ok(())
}

#[tauri::command]
fn set_track_info(core: CoreState, track_id: i64, title: String, artist: String, genre: String) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("A song needs a title".into());
    }
    core.lib.set_info(track_id, &title, &artist, &genre).map_err(err)?;
    let _ = core.app.emit("library://changed", ());
    let _ = core.app.emit("playlists://changed", ());
    Ok(())
}

/// Rate many songs at once (one refresh for all of them).
#[tauri::command]
fn set_ratings(core: CoreState, track_ids: Vec<i64>, stars: u8) -> Result<(), String> {
    for id in track_ids {
        core.lib.set_rating(id, stars).map_err(err)?;
    }
    let _ = core.app.emit("library://changed", ());
    let _ = core.app.emit("playlists://changed", ());
    Ok(())
}

#[tauri::command]
fn sampler_bank(core: CoreState) -> Vec<Option<sampler::Slot>> {
    core.sampler.lock().clone()
}

#[tauri::command]
fn sampler_play(core: CoreState, slot: usize, stop: Option<bool>) {
    core.sampler_play(slot, stop.unwrap_or(false));
}

#[tauri::command]
fn sampler_assign(core: CoreState, slot: usize, builtin: Option<String>, file: Option<String>, clear: Option<bool>) -> Result<String, String> {
    core.sampler_assign(slot, builtin, file, clear.unwrap_or(false)).map_err(err)
}

#[tauri::command]
fn sampler_grab(core: CoreState, slot: usize, deck: usize, beats: f64) -> Result<String, String> {
    core.sampler_grab(slot, deck, beats, false).map_err(err)
}

#[tauri::command]
fn sampler_edit(core: CoreState, slot: usize, gain: Option<f32>, looped: Option<bool>, sync: Option<bool>, name: Option<String>) -> Result<(), String> {
    core.sampler_edit(slot, gain, looped, sync, name).map_err(err)
}

#[tauri::command]
fn sampler_volume(core: CoreState, v: f32) {
    core.engine.send(engine::Cmd::SamplerVolume(v));
}

#[tauri::command]
fn record(core: CoreState, on: bool) -> Result<String, String> {
    if on { core.start_recording(false) } else { core.stop_recording(false) }.map_err(err)
}

/// Logos radio: download what it needs (once).
#[tauri::command]
fn radio_setup(core: CoreState) -> Result<(), String> {
    core.radio.setup().map_err(err)
}

/// Go on air. Without a password the station is public.
#[tauri::command]
fn radio_start(core: CoreState, name: String, password: Option<String>) -> Result<(), String> {
    core.radio.start(radio::Station { name, password }).map_err(err)
}

/// Go off air, or cancel the download.
#[tauri::command]
fn radio_stop(core: CoreState) {
    core.radio.stop();
}

#[tauri::command]
fn radio_remove(core: CoreState) -> Result<(), String> {
    core.radio.remove().map_err(err)
}

/// Twitch, YouTube, Icecast…: download the encoder (once).
#[tauri::command]
fn stream_setup(core: CoreState) -> Result<(), String> {
    core.stream.setup().map_err(err)
}

/// Go live on a platform. An empty key means the remembered one.
#[tauri::command]
fn stream_start(core: CoreState, platform: stream::Platform, target: stream::Target) -> Result<(), String> {
    core.stream.start(platform, target).map_err(err)
}

#[tauri::command]
fn stream_stop(core: CoreState) {
    core.stream.stop();
}

#[tauri::command]
fn stream_forget(core: CoreState, platform: stream::Platform) -> Result<(), String> {
    core.stream.forget(platform).map_err(err)
}

#[tauri::command]
async fn record_video(core: CoreState<'_>, on: bool) -> Result<String, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || if on { core.start_video(false) } else { core.stop_video(false) })
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
fn cancel_video(core: CoreState) {
    core.cancel_video();
}

#[tauri::command]
fn reveal_file(path: String) -> Result<(), String> {
    reveal_in_file_manager(std::path::Path::new(&path))
}

#[tauri::command]
fn set_manual_rate(core: CoreState, deck: usize, rate: f64) {
    core.human(Some(deck.min(1)), "tempo fader");
    core.set_manual_rate(deck.min(1), rate.clamp(0.05, 2.0));
}

#[tauri::command]
fn exit_loop(core: CoreState, deck: usize) -> Result<String, String> {
    core.human(Some(deck.min(1)), "left the loop");
    core.exit_loop(deck, false).map_err(err)
}

#[tauri::command]
fn deck_queue_remove(core: CoreState, deck: usize, uid: u64) -> Result<(), String> {
    core.deck_queue_remove(deck, uid).map_err(err)
}

#[tauri::command]
fn deck_queue_move(core: CoreState, deck: usize, uid: u64, to: usize) -> Result<(), String> {
    core.deck_queue_move(deck, uid, to).map_err(err)
}

#[tauri::command]
fn deck_queue_clear(core: CoreState, deck: usize) {
    core.deck_queue_clear(deck);
}

#[tauri::command]
fn set_repeat(core: CoreState, deck: usize, on: bool) {
    core.human(Some(deck.min(1)), if on { "repeat on" } else { "repeat off" });
    core.set_repeat(deck, on);
}

#[tauri::command]
async fn audius_search(core: CoreState<'_>, query: String) -> Result<Vec<audius::AudiusTrack>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.audius_search(&query, 40)).await.map_err(err)?.map_err(err)
}

/// Add an Audius track to the library; resolves once it's analyzed (with its library id).
#[tauri::command]
async fn audius_add(core: CoreState<'_>, track: audius::AudiusTrack) -> Result<i64, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.audius_add(track)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
async fn ia_search(core: CoreState<'_>, query: String, min_seconds: Option<f64>) -> Result<Vec<ia::IaTrack>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.ia_search(&query, 40, min_seconds.unwrap_or(30.0))).await.map_err(err)?.map_err(err)
}

/// Add an Internet Archive file to the library; resolves once it's analyzed (with its library id).
#[tauri::command]
async fn ia_add(core: CoreState<'_>, track: ia::IaTrack) -> Result<i64, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.ia_add(track)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
async fn jam_search(core: CoreState<'_>, query: String, min_seconds: Option<f64>) -> Result<Vec<jam::JamTrack>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.jam_search(&query, 40, min_seconds.unwrap_or(30.0))).await.map_err(err)?.map_err(err)
}

/// Add a Jamendo track to the library; resolves once it's analyzed (with its library id).
#[tauri::command]
async fn jam_add(core: CoreState<'_>, track: jam::JamTrack) -> Result<i64, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.jam_add(track)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
async fn yt_search(core: CoreState<'_>, query: String, min_seconds: Option<f64>) -> Result<Vec<youtube::YtTrack>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.yt_search(&query, 40, min_seconds.unwrap_or(30.0))).await.map_err(err)?.map_err(err)
}

/// Add a YouTube video's audio to the library; resolves once it's analyzed (with its library id).
#[tauri::command]
async fn yt_add(core: CoreState<'_>, track: youtube::YtTrack) -> Result<i64, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.yt_add(track)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
fn ai_cursor_alive(core: CoreState) {
    *core.cursor_alive.lock() = Some(std::time::Instant::now());
}

#[tauri::command]
fn stop_set(core: CoreState) {
    core.stop();
    core.log("dj", "Stopped");
}

#[tauri::command]
async fn quick_transition(core: CoreState<'_>, style: Option<String>, deck: Option<usize>, at_bar: Option<f64>) -> Result<String, String> {
    let style: Option<automix::Style> = match style {
        Some(s) => Some(serde_json::from_value(json!(s)).map_err(|_| format!("unknown style {s}"))?),
        None => None,
    };
    let core = core.inner().clone();
    core.human(None, "quick transition");
    tauri::async_runtime::spawn_blocking(move || core.quick_transition_at(style, deck.zip(at_bar))).await.map_err(err)?.map_err(err)
}

#[tauri::command]
fn cancel_quick(core: CoreState) -> Result<String, String> {
    core.human(None, "called off the mix");
    core.cancel_quick().map_err(err)
}

#[tauri::command]
async fn ai_nudge(core: CoreState<'_>, kind: String) -> Result<String, String> {
    let core = core.inner().clone();
    let kind = match kind.as_str() {
        "more_energy" => copilot::Nudge::MoreEnergy,
        "less_energy" => copilot::Nudge::LessEnergy,
        "surprise" => copilot::Nudge::Surprise,
        _ => return Err(format!("unknown request {kind}")),
    };
    tauri::async_runtime::spawn_blocking(move || core.nudge(kind)).await.map_err(err)?.map_err(err)
}

#[tauri::command]
fn skip(core: CoreState) -> Result<String, String> {
    core.human(None, "mix now");
    core.skip().map_err(err)
}

#[tauri::command]
async fn ai_brief(core: CoreState<'_>, brief: String) -> Result<(), String> {
    let brief = brief.trim().to_string();
    if brief.is_empty() {
        return Err("Describe the set you want".into());
    }
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ai_brief_blocking(core, brief)).await.map_err(err)?
}

fn ai_brief_blocking(core: Arc<Core>, brief: String) -> Result<(), String> {
    core.dj.lock().agent_failures = 0;
    core.log("you", brief.clone());
    // simple requests ("skip", "more energy", "play X next") happen at once, without the AI
    match core.instant(&brief) {
        Some(Ok(msg)) => {
            core.log("dj", msg);
            return Ok(());
        }
        Some(Err(e)) => {
            core.log("error", e.to_string());
            return Ok(());
        }
        None => {}
    }
    if !agent::available(&core) {
        core.dj.lock().brief = Some(brief.clone());
        core.log("system", "No AI CLI found (Claude Code or OpenCode) — using the built-in autopilot (tempo/key/keyword matching). Connect an AI from the plug icon for real DJ planning.");
        let playing = core.engine.status().decks.iter().any(|d| d.playing);
        if !playing {
            let all = core.lib.all();
            if let Some(seed) = automix::pick_seed(&all, &brief) {
                core.queue_tracks(vec![seed], true).map_err(err)?;
                core.request_start();
            }
        }
        return Ok(());
    }
    agent::spawn_set(core, brief);
    Ok(())
}

#[tauri::command]
fn ai_stop(core: CoreState) {
    agent::stop(&core);
}

#[tauri::command]
fn set_track_bpm(core: CoreState, track_id: i64, bpm: f64) -> Result<(), String> {
    core.lib.set_bpm(track_id, bpm).map_err(err)?;
    let _ = core.app.emit("library://changed", ());
    Ok(())
}

#[tauri::command]
fn connection_info(core: CoreState) -> Value {
    let url = core::mcp_url();
    let ai = core.settings.lock().ai.clone();
    json!({
        "mcp_url": url,
        "claude_path": core.claude.lock().as_ref().map(|c| c.path.to_string_lossy().to_string()),
        "command": format!("claude mcp add --transport http waddle {url}"),
        "ai_provider": ai.provider.clone(),
        "opencode_command": format!("opencode mcp add waddle --url {url}"),
        "opencode_path": agent::opencode_path(),
        "openai_configured": !ai.openai.model.trim().is_empty() && !ai.openai.key(true).is_empty(),
        "openai_compatible_configured": !ai.openai_compatible.model.trim().is_empty(),
    })
}

#[tauri::command]
fn redetect_claude(core: CoreState) -> bool {
    let found = agent::detect_claude();
    *core.claude.lock() = found;
    agent::invalidate_opencode_cache();
    agent::available(&core)
}

#[tauri::command]
fn opencode_models() -> Result<Vec<String>, String> {
    agent::opencode_models()
}

/// Model ids offered by an OpenAI-compatible endpoint (`GET {base_url}/models`), for the model picker.
#[tauri::command]
async fn ai_fetch_models(base_url: String, api_key: String) -> Result<Vec<String>, String> {
    let base = base_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return Err("base URL required".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let agent = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(10)).timeout_read(std::time::Duration::from_secs(30)).build();
        let mut req = agent.get(&format!("{base}/models"));
        if !api_key.trim().is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", api_key.trim()));
        }
        let v: serde_json::Value = req.call().map_err(|e| format!("couldn't fetch models: {e}"))?.into_json().map_err(|e| e.to_string())?;
        Ok(v["data"].as_array().cloned().unwrap_or_default().iter().filter_map(|m| m["id"].as_str()).map(|s| s.to_string()).collect())
    })
    .await
    .map_err(err)?
}

// ------------------------------------------------------------ preferences

#[tauri::command]
fn get_settings(core: CoreState) -> settings::Settings {
    core.settings.lock().clone()
}

#[tauri::command]
fn list_audio_devices() -> Vec<engine::DeviceInfo> {
    engine::list_devices()
}

/// Save preferences. Re-opens the audio output only when audio settings changed.
#[tauri::command]
async fn save_settings(core: CoreState<'_>, settings: settings::Settings) -> Result<Option<engine::AudioInfo>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let old = core.settings.lock().clone();
        let mut settings = settings;
        match settings.ai.provider.trim().to_ascii_lowercase().as_str() {
            "opencode" => settings.ai.provider = "opencode".into(),
            "openai" => settings.ai.provider = "openai".into(),
            "openai_compatible" => settings.ai.provider = "openai_compatible".into(),
            "claude" | "" => settings.ai.provider = "claude".into(),
            other => {
                core.log("system", format!("Unknown AI provider \"{other}\" — keeping \"{}\"", old.ai.provider));
                settings.ai.provider = old.ai.provider.clone();
            }
        }
        if settings.ai.provider != old.ai.provider {
            agent::invalidate_opencode_cache();
            core.dj.lock().agent_failures = 0;
        }
        settings.ai.model = None; // legacy field: migrated fields are the source of truth
        *core.settings.lock() = settings.clone();
        core.save_settings().map_err(err)?;
        core.engine.send(Cmd::SetLimiter(settings.mixing.limiter));
        core.engine.send(Cmd::SetCueMix(settings.mixing.cue_mix));
        let ctl_changed = serde_json::to_value(&old.controller).ok() != serde_json::to_value(&settings.controller).ok();
        if ctl_changed && (old.controller.port != settings.controller.port || old.controller.enabled != settings.controller.enabled) {
            if let Some(c) = core.ctl.lock().as_ref() {
                c.send(midi::CtlCmd::Reconnect);
            }
        }
        let audio_changed = serde_json::to_value(&old.audio).ok() != serde_json::to_value(&settings.audio).ok();
        if audio_changed {
            let info = core.engine.reconfigure(settings.audio.clone())?;
            core.log("system", format!("Audio output: {} · {} Hz · {} ch", info.device, info.sample_rate, info.channels));
            return Ok(Some(info));
        }
        Ok(None)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn undo_audio_switch(core: CoreState<'_>) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.undo_audio_switch()).await.map_err(err)?.map_err(err)
}

/// The sidebar's playlists, dragged into a new order.
#[tauri::command]
fn playlists_order(core: CoreState, ids: Vec<i64>) -> Result<(), String> {
    core.lib.playlists_order(&ids).map_err(err)?;
    let _ = core.app.emit("playlists://changed", ());
    Ok(())
}

/// Why a song couldn't be analyzed.
#[tauri::command]
fn track_problem(core: CoreState, id: i64) -> Option<String> {
    core.lib.track_error(id)
}

/// Analyze a song that failed again.
#[tauri::command]
fn retry_track(core: CoreState, id: i64) -> Result<(), String> {
    if !core.lib.retry_failed(id).map_err(err)? {
        return Ok(());
    }
    core.refresh_counts();
    core.start_analysis();
    let _ = core.app.emit("library://changed", ());
    Ok(())
}

#[tauri::command]
fn reanalyze_all(core: CoreState) -> Result<usize, String> {
    let n = core.lib.reanalyze_all().map_err(err)?;
    core.refresh_counts();
    core.start_analysis();
    Ok(n)
}

#[tauri::command]
fn controller_status(core: CoreState) -> midi::ControllerStatus {
    core.controller.lock().clone()
}

#[tauri::command]
fn controller_reconnect(core: CoreState) {
    if let Some(c) = core.ctl.lock().as_ref() {
        c.send(midi::CtlCmd::Reconnect);
    }
}

#[tauri::command]
fn midi_learn(core: CoreState, action: midi::Action, deck: usize, index: u8) {
    if let Some(c) = core.ctl.lock().as_ref() {
        c.send(midi::CtlCmd::Learn(midi::LearnTarget { action: Some(action), deck, index }));
    }
}

#[tauri::command]
fn midi_cancel_learn(core: CoreState) {
    if let Some(c) = core.ctl.lock().as_ref() {
        c.send(midi::CtlCmd::CancelLearn);
    }
}

#[tauri::command]
fn midi_clear_learned(core: CoreState, index: Option<usize>) -> Result<(), String> {
    {
        let mut s = core.settings.lock();
        match index {
            Some(i) if i < s.controller.learned.len() => {
                s.controller.learned.remove(i);
            }
            _ => s.controller.learned.clear(),
        }
    }
    core.save_settings().map_err(err)
}

// ------------------------------------------------------------ hands-on deck actions

#[tauri::command]
fn deck_cue(core: CoreState, deck: usize, down: bool) {
    core.human_seek(deck.min(1), "cue");
    core.deck_cue(deck.min(1), down);
}

#[tauri::command]
fn deck_sync(core: CoreState, deck: usize) {
    core.human(Some(deck.min(1)), "sync");
    core.engine.send(Cmd::Sync { deck: deck.min(1) });
}

#[tauri::command]
fn toggle_pfl(core: CoreState, deck: usize) {
    core.toggle_pfl(deck.min(1));
}

#[tauri::command]
fn set_cue_mix(core: CoreState, value: f32) {
    core.set_cue_mix(value);
}

#[tauri::command]
fn hot_cue(core: CoreState, deck: usize, index: usize, clear: bool) {
    if clear {
        core.human(Some(deck.min(1)), "cleared a hot cue");
    } else {
        core.human_seek(deck.min(1), &format!("hot cue {}", index + 1));
    }
    core.hot_cue(deck.min(1), index, clear);
}

#[tauri::command]
fn hot_cue_meta(core: CoreState, track_id: i64, index: usize, name: Option<String>, color: Option<String>) -> Result<library::TrackCues, String> {
    core.hot_cue_meta(track_id, index, name, color).map_err(err)
}

#[tauri::command]
fn memory_cue(core: CoreState, deck: usize, op: String, index: Option<usize>, name: Option<String>) -> Result<library::TrackCues, String> {
    if op != "add" && op != "delete" && op != "rename" {
        core.human_seek(deck.min(1), "jumped to a memory cue");
    }
    core.memory_cue(deck, &op, index, name).map_err(err)
}

#[tauri::command]
fn get_cues(core: CoreState, track_id: i64) -> library::TrackCues {
    core.track_cues(track_id)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let lib = Library::open(&data_dir.join("library.sqlite"))?;
            let prefs = settings::Settings::load(&data_dir);
            prefs.apply_globals();
            let engine = engine::start(prefs.audio.clone()).map_err(|e| format!("audio output failed: {e}"))?;
            engine.send(Cmd::SetLimiter(prefs.mixing.limiter));
            engine.send(Cmd::SetCueMix(prefs.mixing.cue_mix));
            stems::init(data_dir.clone(), lib.clone());
            if prefs.mixing.auto_stems {
                stems::warm_up();
            }
            let radio = {
                let (tap, sr, now) = (engine.clone(), engine.clone(), engine.clone());
                let tracks = lib.clone();
                radio::Radio::new(
                    data_dir.join("radio"),
                    radio::Hooks {
                        tap: Box::new(move |t| tap.send(Cmd::Broadcast(engine::CAST_RADIO, t))),
                        sample_rate: Box::new(move || sr.status().sample_rate),
                        // the louder deck is the one people hear
                        now_playing: Box::new(move || {
                            let st = now.status();
                            let d = st.decks.iter().filter(|d| d.playing && d.level > 0.01).max_by(|a, b| a.level.total_cmp(&b.level))?;
                            let t = tracks.track(d.track_id?)?;
                            Some(if t.artist.is_empty() { t.title } else { format!("{} – {}", t.artist, t.title) })
                        }),
                        log: Box::new(|k, m| stems::log(k, m)),
                    },
                )
            };
            let stream = {
                let (tap, sr, now) = (engine.clone(), engine.clone(), engine.clone());
                let tracks = lib.clone();
                stream::Stream::new(
                    data_dir.join("stream"),
                    stream::Hooks {
                        tap: Box::new(move |t| tap.send(Cmd::Broadcast(engine::CAST_STREAM, t))),
                        sample_rate: Box::new(move || sr.status().sample_rate),
                        on_air: Arc::new(move || {
                            let st = now.status();
                            let w = [0, 1].map(|i| if st.decks[i].playing { st.decks[i].level } else { 0.0 });
                            let louder = &st.decks[(w[1] > w[0]) as usize];
                            let track = louder.track_id.filter(|_| w[0].max(w[1]) > 0.01).and_then(|id| tracks.track(id));
                            stream::OnAir { balance: if w[0] + w[1] > 0.01 { w[1] / (w[0] + w[1]) } else { 0.5 }, song: track.map(|t| (t.title, t.artist)) }
                        }),
                        log: Box::new(|k, m| stems::log(k, m)),
                    },
                )
            };
            let core = Arc::new(Core {
                app: app.handle().clone(),
                lib,
                engine,
                dj: Mutex::new(DjState::default()),
                data_dir,
                claude: Mutex::new(None),
                lib_counts: Mutex::new((0, 0)),
                settings: Mutex::new(prefs),
                controller: Mutex::new(midi::ControllerStatus::default()),
                ctl: Mutex::new(None),
                cues: Mutex::new(Default::default()),
                gestures: Mutex::new(Default::default()),
                cursor_alive: Mutex::new(None),
                recording: Mutex::new(None),
                video: Mutex::new(None),
                video_job: Mutex::new(None),
                sampler: Mutex::new(Vec::new()),
                radio,
                stream,
                cue_preview: Mutex::new([false; 2]),
                audio_before_controller: Mutex::new(None),
                auto_audio_device: Mutex::new(None),
                auto_audio_declined: Mutex::new(None),
            });
            // CoreMIDI delivers device add/remove notifications on the run loop of the thread
            // that created the process's first MIDI client. setup() runs on the main thread
            // (which has a run loop), so create and keep one here: without it, controllers
            // plugged in after launch are never seen.
            if let Ok(anchor) = midir::MidiInput::new("Waddle (hotplug)") {
                Box::leak(Box::new(anchor));
            }
            {
                let c = core.clone();
                stems::set_logger(Box::new(move |kind, msg| c.log(kind, msg)));
            }
            *core.ctl.lock() = Some(midi::start(core.clone()));
            core.sampler_init();
            let _ = agent::playbook(&core); // creates the listener's playbook.md to edit
            core.refresh_counts();
            core.start_analysis();
            core.spawn_director();
            app.manage(core.clone());

            tauri::async_runtime::spawn(mcp::serve(core.clone()));

            let c = core.clone();
            std::thread::spawn(move || {
                let found = agent::detect_claude();
                if let Some(f) = &found {
                    c.log("system", format!("Found Claude Code at {}", f.path.display()));
                }
                *c.claude.lock() = found;
                if let Some(f) = agent::opencode_path() {
                    c.log("system", format!("Found OpenCode at {f}"));
                }
            });

            let c = core.clone();
            std::thread::Builder::new().name("ui-state".into()).spawn(move || loop {
                let _ = c.app.emit("dj://state", c.ui_state());
                // songs that started playing: count them in the library
                let plays = std::mem::take(&mut c.dj.lock().unrecorded);
                if !plays.is_empty() {
                    for id in plays {
                        let _ = c.lib.mark_played(id);
                    }
                    let _ = c.app.emit("library://changed", ());
                    // "never played" smart playlists change too
                    let _ = c.app.emit("playlists://changed", ());
                }
                std::thread::sleep(Duration::from_millis(33));
            })?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_lyrics,
            deck_perf,
            set_fx,
            record,
            record_video,
            ai_nudge,
            cancel_video,
            grid_edit,
            sampler_bank,
            sampler_play,
            sampler_assign,
            sampler_grab,
            sampler_edit,
            sampler_volume,
            radio_setup,
            radio_start,
            radio_stop,
            radio_remove,
            stream_setup,
            stream_start,
            stream_stop,
            stream_forget,
            get_playlists,
            playlist_create,
            playlist_update,
            playlist_delete,
            set_rating,
            set_ratings,
            set_track_info,
            hot_cue_meta,
            memory_cue,
            reveal_file,
            set_manual_rate,
            exit_loop,
            set_loop_fade,
            mix_to,
            quick_transition,
            cancel_quick,
            set_loop_region,
            find_lyric,
            lyric_loop,
            ai_cursor_alive,
            audius_search,
            audius_add,
            ia_search,
            ia_add,
            jam_search,
            jam_add,
            yt_search,
            yt_add,
            get_artwork,
            deck_queue_add,
            deck_queue_remove,
            deck_queue_move,
            deck_queue_clear,
            set_repeat,
            get_state,
            get_log,
            get_library,
            get_folders,
            import_paths,
            remove_tracks,
            get_waveform,
            get_analysis,
            load_deck,
            deck_play,
            deck_pause,
            deck_eject,
            set_deck_stems,
            deck_skip,
            make_stems,
            deck_seek,
            set_param,
            set_crossfader,
            queue_set,
            queue_add,
            history_clear,
            reveal_track,
            export_m3u,
            import_m3u,
            track_problem,
            retry_track,
            playlists_order,
            start_set,
            stop_set,
            skip,
            ai_brief,
            ai_stop,
            set_track_bpm,
            connection_info,
            redetect_claude,
            opencode_models,
            ai_fetch_models,
            get_settings,
            list_audio_devices,
            save_settings,
            reanalyze_all,
            play_next,
            undo_audio_switch,
            controller_status,
            controller_reconnect,
            midi_learn,
            midi_cancel_learn,
            midi_clear_learned,
            deck_cue,
            deck_sync,
            toggle_pfl,
            set_cue_mix,
            hot_cue,
            get_cues
        ])
        .build(tauri::generate_context!())
        .expect("error while running Waddle")
        .run(|app, e| {
            if let tauri::RunEvent::Exit = e {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    core.radio.quit();
                }
            }
        });
}

#[cfg(test)]
mod m3u_tests {
    use super::*;

    #[test]
    fn decodes_file_urls() {
        assert_eq!(percent_decode("/Music/My%20Song%C3%A9.mp3"), "/Music/My Songé.mp3");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
    }

    #[test]
    fn reads_m3u_entries() {
        let dir = std::env::temp_dir().join(format!("waddle-m3u-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a b.mp3"), b"x").unwrap();
        std::fs::write(dir.join("c.mp3"), b"x").unwrap();
        let abs = dir.join("c.mp3");
        let list = format!(
            "\u{feff}#EXTM3U\n#EXTINF:10,A\nsub/a b.mp3\n\nfile://{}\nmissing.mp3\n",
            abs.to_string_lossy().replace(' ', "%20")
        );
        std::fs::write(dir.join("set.m3u8"), list).unwrap();
        let (files, missing) = m3u_files(&dir.join("set.m3u8")).unwrap();
        assert_eq!(files, vec![dir.join("sub/a b.mp3"), abs]);
        assert_eq!(missing, 1);
        assert_eq!(tidy_path(std::path::Path::new("/a/./b/../c.mp3")), PathBuf::from("/a/c.mp3"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
