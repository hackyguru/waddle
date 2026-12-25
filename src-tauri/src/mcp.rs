//! MCP server (streamable HTTP, JSON responses) on 127.0.0.1 so the user's own
//! Claude Code — or any MCP client — can drive the decks.
//!
//!   claude mcp add --transport http waddle http://127.0.0.1:7337/mcp

use std::collections::BTreeMap;
use tauri::Emitter;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::automix::TransitionPlan;
use crate::core::{Core, MCP_PORT};
use crate::library::{SearchQuery, Track};

const INSTRUCTIONS: &str = "Waddle: you are the DJ. Call get_playbook once first: it's how a pro decides which part of each song to play, when to transition and how. Typical flow: set_brief → library_overview → search_library → get_tracks → queue_tracks → plan_transition for each consecutive pair → start_set. Positions are in bars (bar 0 = first downbeat). The engine beat-matches and executes transitions sample-accurately; it calls a safe default for any pair you don't plan.";

pub async fn serve(core: Arc<Core>) {
    let app = Router::new()
        .route("/mcp", post(handle).get(|| async { StatusCode::METHOD_NOT_ALLOWED }).delete(|| async { StatusCode::METHOD_NOT_ALLOWED }))
        .with_state(core.clone());
    match tokio::net::TcpListener::bind(("127.0.0.1", MCP_PORT)).await {
        Ok(listener) => {
            let _ = axum::serve(listener, app).await;
        }
        Err(e) => core.log("error", format!("Could not start MCP server on port {MCP_PORT}: {e}")),
    }
}

/// DNS-rebinding guard: browsers send Origin; only local origins are allowed.
/// Exact host match — `localhost.evil.com` or `tauri.localhost.evil.com` must fail.
pub(crate) fn origin_allowed(origin: &str) -> bool {
    let rest = if let Some(r) = origin.strip_prefix("tauri://") {
        r // Tauri's custom scheme: only the local app host
        // (allowed hosts are checked below: tauri://localhost is what the macOS webview sends)
    } else if let Some(r) = origin.strip_prefix("http://") {
        r
    } else if let Some(r) = origin.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    let host_port = host_port.rsplit('@').next().unwrap_or(host_port);
    let host = host_port.strip_prefix('[').and_then(|h| h.split(']').next()).unwrap_or_else(|| host_port.split(':').next().unwrap_or(host_port));
    if origin.starts_with("tauri://") {
        host == "localhost"
    } else {
        matches!(host, "localhost" | "127.0.0.1" | "::1" | "tauri.localhost")
    }
}

async fn handle(State(core): State<Arc<Core>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if let Some(origin) = headers.get("origin").and_then(|o| o.to_str().ok()) {
        if !origin_allowed(origin) {
            return (StatusCode::FORBIDDEN, "forbidden origin").into_response();
        }
    }
    if let Some(arr) = body.as_array() {
        let mut out = Vec::new();
        for msg in arr {
            if let Some(r) = handle_message(&core, msg).await {
                out.push(r);
            }
        }
        if out.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return Json(Value::Array(out)).into_response();
    }
    match handle_message(&core, &body).await {
        Some(r) => Json(r).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn handle_message(core: &Arc<Core>, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg["method"].as_str().unwrap_or("");
    let id = id?; // notifications get no response
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "waddle", "version": env!("CARGO_PKG_VERSION")},
            "instructions": INSTRUCTIONS
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"]["arguments"].clone();
            let core = core.clone();
            let res = tokio::task::spawn_blocking(move || call_tool(&core, &name, &args)).await.unwrap_or_else(|e| Err(e.to_string()));
            Ok(match res {
                Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            })
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, m)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}}),
    })
}

pub(crate) fn tool_defs() -> Value {
    let plan_props = json!({
        "from_track_id": {"type": "integer"},
        "to_track_id": {"type": "integer"},
        "style": {"type": "string", "enum": ["bass_swap", "blend", "filter_sweep", "echo_out", "brake", "cut", "custom"]},
        "length_bars": {"type": "number", "description": "Transition length in bars, including the outgoing track's tail after the bass swap (a quarter of the length, up to 8 bars). Defaults: blend 24, bass_swap 16, filter_sweep 8, echo_out 1, cut 0.25"},
        "mix_out_bar": {"type": "number", "description": "Bar of the OUTGOING track where the transition starts (incoming begins here). Leave it out: the default hands over where the outgoing track's 2nd drop ends (its 1st if that runs past ~2.5 min), so each track plays ~1.5-2.5 min and the drops meet like a pro mix. Give it only to play a track longer/shorter on purpose"},
        "mix_in_bar": {"type": "number", "description": "Bar of the INCOMING track that plays at the transition start. Default: chosen so its first drop lands on the bass swap, right where the outgoing drop ends (its build plays under the outgoing drop)"},
        "bass_swap_bar": {"type": "number", "description": "Bars after the transition start when the lows swap. Default: on the incoming drop if one comes during the transition, else length minus the tail"},
        "automation": {
            "type": "array",
            "description": "Optional extra/override lanes. param = out|in . volume|eq_low|eq_mid|eq_high|filter|echo|speed; values 0..1 (filter -1 LPF .. 0 off .. 1 HPF). points = [[bar_offset, value], ...] relative to the transition start.",
            "items": {"type": "object", "properties": {
                "param": {"type": "string"},
                "points": {"type": "array", "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}}
            }, "required": ["param", "points"]}
        },
        "fx": {
            "type": "array",
            "description": "Beat FX this transition fires by itself, on the beat, while the set plays (you don't need to be running). Leave it out for the default (the outgoing track echoes out over its last 2 bars); [] for none. Ideas: a flanger/phaser on the incoming build (deck in, at_bar 0, for_bars up to the swap), a roll on the outgoing in the bar before the swap (beats 0.5), reverb or spiral on the outgoing as it leaves.",
            "items": {"type": "object", "properties": {
                "deck": {"type": "string", "enum": ["out", "in"]},
                "at_bar": {"type": "number", "description": "Bars from the transition start"},
                "effect": {"type": "string", "enum": ["echo", "delay", "ping_pong", "spiral", "reverb", "flanger", "phaser", "trans", "roll"]},
                "beats": {"type": "number", "description": "Effect timing in beats (echo 0.75, roll 0.5, flanger 16...)"},
                "level": {"type": "number", "description": "0..1, default 0.6"},
                "for_bars": {"type": "number", "description": "Switch off after this many bars"}
            }, "required": ["deck", "at_bar", "effect"]}
        },
        "vocal_carry": {"type": "boolean", "description": "Default true: when both songs' vocals / music are ready and the keys fit, the incoming build comes in without its vocals and, on the drop, the outgoing track's music drops out while its VOCAL keeps singing over the new drop for the last bars — a mashup moment that makes the set flow. false to switch it off for this mix"},
        "notes": {"type": "string", "description": "One line on why — shown in the app"}
    });
    json!([
        {"name": "get_status", "description": "What's playing (deck, bar position, BPM), the armed transition, queue, history and brief.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "library_overview", "description": "Library size, genres, folders, BPM and energy distribution. Call first to know what's available.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "search_library", "description": "Search analyzed tracks. Words match title, artist, album, genre, comment and folder path (all words must match). Returns id, title, artist, genre, bpm, camelot, energy (1-10), duration.", "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string"},
            "bpm_min": {"type": "number"}, "bpm_max": {"type": "number"},
            "camelot": {"type": "array", "items": {"type": "string"}, "description": "e.g. [\"8A\",\"9A\"]"},
            "energy_min": {"type": "number"}, "energy_max": {"type": "number"},
            "exclude_played": {"type": "boolean", "description": "default true"},
            "limit": {"type": "integer", "description": "default 40, max 200"}
        }}},
        {"name": "get_playbook", "description": "The DJ playbook (how a pro picks which part of each song to play, when and how to transition, set arcs, FX) plus the listener's own rules. Read it once before DJing.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "get_tracks", "description": "Detailed analysis for tracks: sections (intro/drop/breakdown/outro) in bars, per-phrase energy, suggested mix points, total bars, and a song_map: 8-bar parts labelled verse / chorus / hook / instrumental with the words sung there, and the hooks (repeated lines) with the bars each time they're sung.", "inputSchema": {"type": "object", "properties": {"track_ids": {"type": "array", "items": {"type": "integer"}}}, "required": ["track_ids"]}},
        {"name": "set_brief", "description": "Record the listener's request / vibe for this set (used when the set is extended later).", "inputSchema": {"type": "object", "properties": {"brief": {"type": "string"}}, "required": ["brief"]}},
        {"name": "build_set", "description": "THE way to set up a set: queue tracks in play order AND plan every transition in ONE call (the app picks each mix's style from tempo/genre/energy — blend for house/pop, bass_swap for DnB, echo_out/brake across tempo gaps — and places the mixes on the songs' phrases: drops meet, ~1.5-2.5 min per track, keys matched, vocals handed over). The first track mixes out of the playing track (mode=replace) or the last queued one (append). Only add `overrides` for a transition that needs something special (a brake, a double drop, fx, a longer blend): objects with to_track_id plus any plan_transition fields. start=true starts the set when nothing is playing. Returns one line per transition.", "inputSchema": {"type": "object", "properties": {"track_ids": {"type": "array", "items": {"type": "integer"}}, "mode": {"type": "string", "enum": ["replace", "append"]}, "overrides": {"type": "array", "items": {"type": "object"}}, "start": {"type": "boolean"}, "brief": {"type": "string", "description": "the set's brief, if it changed"}}, "required": ["track_ids"]}},
        {"name": "queue_tracks", "description": "Queue tracks to play after the current one, in order. mode=append (default) or replace.", "inputSchema": {"type": "object", "properties": {"track_ids": {"type": "array", "items": {"type": "integer"}}, "mode": {"type": "string", "enum": ["append", "replace"]}}, "required": ["track_ids"]}},
        {"name": "plan_transition", "description": "Plan how to mix from one track into the next. Returns the resolved plan the engine will use (with any adjustments).", "inputSchema": {"type": "object", "properties": plan_props, "required": ["from_track_id", "to_track_id", "style"]}},
        {"name": "play_next", "description": "Make a track the very next one (front of the queue) and arm a transition into it immediately. when=\"next\" (default) mixes at the playing track's outro; when=\"soon\" mixes at the next 8-bar phrase. Picks echo_out automatically if the tempo gap is too big to beat-match; follow up with plan_transition to customize.", "inputSchema": {"type": "object", "properties": {"track_id": {"type": "integer"}, "when": {"type": "string", "enum": ["next", "soon"]}}, "required": ["track_id"]}},
        {"name": "start_set", "description": "Start playing the first queued track and enable autopilot.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "skip", "description": "Fire the armed transition at the next bar (shortened to ≤4 bars).", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "set_tempo", "description": "Glide the set's master tempo to a new BPM over N bars (max ±8% from the playing track's native tempo).", "inputSchema": {"type": "object", "properties": {"bpm": {"type": "number"}, "over_bars": {"type": "number"}}, "required": ["bpm"]}},
        {"name": "say", "description": "Show a short DJ note to the listener in the app.", "inputSchema": {"type": "object", "properties": {"message": {"type": "string"}}, "required": ["message"]}},
        {"name": "import_music", "description": "Import music into the library: audio files (mp3, m4a, flac, wav, aiff, ogg), mp4 videos (audio is used) or whole folders (scanned recursively). Analysis runs in the background. Absolute paths; ~ is expanded.", "inputSchema": {"type": "object", "properties": {"paths": {"type": "array", "items": {"type": "string"}}}, "required": ["paths"]}},
        {"name": "stop_set", "description": "Stop playback and autopilot.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "deck_queue_add", "description": "Layering mode: add a whole track, or just a segment of it, to ONE deck's own queue. Each deck plays its queue in order: when an item ends, the next one crossfades in on the same deck, beat-matched and bar-aligned to the other deck. Typical use: a looping bed on deck 1 (set_repeat) and vocal tracks / segments queued on deck 2. Choose a segment with start_bar/end_bar (0-based bars from get_tracks) or section (\"drop\", \"drop 2\", \"breakdown\", \"intro\", \"outro\"; vocal stems: \"hook\", \"hook 2\", \"verse\"). Using deck queues pauses the autopilot set.", "inputSchema": {"type": "object", "properties": {
            "deck": {"type": "integer", "enum": [1, 2]},
            "track_id": {"type": "integer"},
            "start_bar": {"type": "number"}, "end_bar": {"type": "number"},
            "section": {"type": "string"},
            "fade_bars": {"type": "number", "description": "crossfade length in bars (default 4, capped at half the segment)"},
            "position": {"type": "integer", "description": "insert position in the deck's queue (0 = next); default end"},
            "now": {"type": "boolean", "description": "put it on the deck NOW instead of queueing: if the deck is playing it blends in on the beat right away (2 bars), else it replaces what's loaded, ready for deck_play"}
        }, "required": ["deck", "track_id"]}},
        {"name": "deck_queue_remove", "description": "Remove an item (by item_id from get_status) from a deck's queue, or clear the whole queue with all=true.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "item_id": {"type": "integer"}, "all": {"type": "boolean"}}, "required": ["deck"]}},
        {"name": "search_audius", "description": "Search Audius (free, legal streaming from independent artists) for tracks that aren't in the local library. Returns audius_id, title, artist, genre, duration, license, the BPM tagged on Audius (often half/double — trust our analysis after adding) and track_id if already added. Major-label releases are usually NOT on Audius.", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["query"]}},
        {"name": "add_from_audius", "description": "Add an Audius track (audius_id from search_audius) to the library: it's streamed and analyzed (takes a few seconds), then usable everywhere by its returned track_id (deck_queue_add, queue_tracks, play_next…).", "inputSchema": {"type": "object", "properties": {"audius_id": {"type": "string"}}, "required": ["audius_id"]}},
        {"name": "search_archive", "description": "Search the Internet Archive (free, legal streaming: netlabel releases and open collections). Items are releases — each result is one audio file of an item. Returns archive_id (ia:<item>/<file>), title, artist, genre, duration, license and track_id if already added. Our analysis after adding decides BPM/key.", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}, "min_seconds": {"type": "number", "description": "Minimum length in seconds (default 30; set to 1 to include short samples and sounds)"}}, "required": ["query"]}},
        {"name": "add_from_archive", "description": "Add an Internet Archive file (archive_id from search_archive) to the library: fetched into memory and analyzed, then usable everywhere by its returned track_id (deck_queue_add, queue_tracks, play_next…).", "inputSchema": {"type": "object", "properties": {"archive_id": {"type": "string"}}, "required": ["archive_id"]}},
        {"name": "search_jamendo", "description": "Search Jamendo (independent artists, CC licences). Needs a free JAMENDO_CLIENT_ID in Waddle's environment (devportal.jamendo.com); errors with instructions if unset. Returns jamendo_id, title, artist, genre, duration, license and track_id if already added.", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}, "min_seconds": {"type": "number", "description": "Minimum length in seconds (default 30; set to 1 to include short samples and sounds)"}}, "required": ["query"]}},
        {"name": "add_from_jamendo", "description": "Add a Jamendo track (jamendo_id from search_jamendo) to the library: streamed into memory and analyzed, then usable everywhere by its returned track_id.", "inputSchema": {"type": "object", "properties": {"jamendo_id": {"type": "string"}}, "required": ["jamendo_id"]}},
        {"name": "search_youtube", "description": "Search YouTube by keyword (via yt-dlp; no API key needed, yt-dlp must be installed). Returns youtube_id (yt:<videoId>), title, artist/channel, duration, views and track_id if already added.", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}, "min_seconds": {"type": "number", "description": "Minimum length in seconds (default 30; set to 1 to include short clips and sounds)"}}, "required": ["query"]}},
        {"name": "add_from_youtube", "description": "Add a YouTube video's audio to the library: the audio is extracted with yt-dlp (mp3) into memory, analyzed, then usable everywhere by its returned track_id (deck_queue_add, queue_tracks, play_next…).", "inputSchema": {"type": "object", "properties": {"youtube_id": {"type": "string"}}, "required": ["youtube_id"]}},
        {"name": "deck_play", "description": "Press PLAY or PAUSE on a deck. An empty deck takes the first item of its queue, cued; PLAY then brings it in beat-matched on the other deck's next bar — or, with in_bars (e.g. 8, 16, 32), on the other deck's next in_bars-bar phrase, so the first track plays alone for a while. With nothing else playing it starts right away.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "play": {"type": "boolean"}, "in_bars": {"type": "number"}}, "required": ["deck"]}},
        {"name": "make_stems", "description": "ONLY for genre flips the user asked for: the vocals (or instrumental) of songs retimed to a tempo a deck can't beat-match, and/or re-keyed, as NEW hidden library tracks to queue with deck_queue_add. Refused without target_bpm / semitones / match_key_of, or when the song already beat-matches the target: for vocals-only or instrumental, put the normal song on a deck and use set_deck_stems (its VOCALS / MUSIC buttons). part=vocals (a cappella) or instrumental. target_bpm retimes WITH THE PITCH KEPT (key lock) — e.g. 174 to put 125-128 BPM pop vocals over drum & bass; feel auto picks full-, half- or double-time, whichever stretches least (or force full/half). match_key_of=a track id transposes the stem (±3 semitones, formants kept) into a compatible key with that track (e.g. the bed); or give semitones. Vocal stems get sections from where the singing is: intro, verse, hook (the chorus), break, outro — use section \"hook\" / \"hook 2\" with deck_queue_add. Separation takes a few seconds per song (GPU) the first time; the call waits up to ~100 s; if something is still 'working', call again with the same arguments (nothing is redone).", "inputSchema": {"type": "object", "properties": {
            "track_ids": {"type": "array", "items": {"type": "integer"}},
            "part": {"type": "string", "enum": ["vocals", "instrumental"]},
            "target_bpm": {"type": "number"},
            "feel": {"type": "string", "enum": ["auto", "full", "half"]},
            "match_key_of": {"type": "integer"},
            "semitones": {"type": "integer"}
        }, "required": ["track_ids", "part"]}},
        {"name": "resize_loop", "description": "Change the loop (or part) playing on a deck — e.g. \"make the loop 4 bars\", \"start it a bar earlier\". Give bars (new length, keeping its start) and/or start_shift_beats (move the start; negative = earlier). Snapped to beats; the loop keeps playing in time.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "bars": {"type": "number"}, "start_shift_beats": {"type": "number"}}, "required": ["deck"]}},
        {"name": "mix_to_deck", "description": "Mix from the deck that's playing into `deck`, starting on the playing deck's next bar: style blend / bass_swap / filter_sweep / echo_out / cut / brake over `bars` (default per style). If `deck` isn't playing its song comes in from where it's cued (deck_queue_add or a cue), beat-matched. If it's already playing — e.g. a lyric loop over the other deck — it keeps going: as the mix starts it lets go of the loop and its music comes back, so that song carries on as the main track while the other deck mixes out and stops.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "style": {"type": "string", "enum": ["blend", "bass_swap", "filter_sweep", "echo_out", "cut", "brake"]}, "bars": {"type": "number"}}, "required": ["deck", "style"]}},
        {"name": "set_loop_fade", "description": "Fades on every repeat of a deck's loop (e.g. a lyric loop), in beats: fade_in rises from the loop's start, fade_out falls to its end; 0 = hard cut. Softens a vocal phrase so it breathes instead of chopping; ~0.5–1 beat sounds natural, 2+ is a swell. The deck keeps the setting for later loops; changes apply live.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "fade_in": {"type": "number"}, "fade_out": {"type": "number"}}, "required": ["deck", "fade_in", "fade_out"]}},
        {"name": "deck_control", "description": "A deck's performance controls, like the buttons on a DJ deck. action: auto_loop (value = beats: 1/32…32, e.g. 0.5, 1, 2, 4, 8, 16; the same size again turns it off), loop_in then loop_out (loop from the IN point to here), reloop (turn the loop off, or back on), loop_halve, loop_double, loop_move (value = beats, negative = back; 0 = one loop length forward), beat_jump (value = beats, ±; e.g. 16 or -32), reverse, censor (plays backwards while on, then back where the song would be), slip (loops / reverse / scratches then return to where the song would have been), key_lock (tempo changes keep the key), key_up / key_down / key_reset / key_shift (KEY SHIFT: transpose the deck a semitone up / down / back, or value = semitones; tempo unchanged — transitions already shift the incoming track automatically when keys clash), tempo (value = % change, 0 = reset to the original tempo), tempo_range (value = 6, 10, 16 or 100 for wide). For on/off controls, value 1 = on, 0 = off, none = toggle. Loops and jumps snap to the beat when quantize is on. Use loop_lyric for loops of sung words.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "action": {"type": "string", "enum": ["auto_loop", "loop_in", "loop_out", "reloop", "loop_halve", "loop_double", "loop_move", "beat_jump", "reverse", "censor", "slip", "key_lock", "key_up", "key_down", "key_reset", "key_shift", "tempo", "tempo_range"]}, "value": {"type": "number"}}, "required": ["deck", "action"]}},
        {"name": "deck_fx", "description": "Beat FX on a deck, in time with its beat (like a DJ mixer's beat FX). effect: echo (repeats every `beats`; tail rings on after it's off — echo outs), delay (single slap), ping_pong (repeats bouncing left/right), spiral (long, darkening repeats — builds), reverb (beats = size: 1 room … 16 huge hall; tail rings on), flanger / phaser (sweep over `beats`, e.g. 16 or 32 for a build), trans (chops the sound on/off every `beats`, e.g. 1/4 or 1/8), roll (repeats the last `beats` slice, e.g. 1 → 1/2 → 1/4 into a drop; the song carries on underneath). level 0..1 (amount / depth). on true/false (omit = toggle). for_beats: switch itself off after that many beats (e.g. echo 1 beat for_beats 4 on the outgoing track as its last bar plays, then it rings out). Omitted values keep the current ones; a new effect starts with its usual length. It starts on the next beat (quantize).", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "effect": {"type": "string", "enum": ["echo", "delay", "ping_pong", "spiral", "reverb", "flanger", "phaser", "trans", "roll"]}, "beats": {"type": "number"}, "level": {"type": "number"}, "on": {"type": "boolean"}, "for_beats": {"type": "number"}}, "required": ["deck"]}},
        {"name": "edit_beatgrid", "description": "Fix the beat grid of the song on a deck when its beats or bars are off (mixes drift, the bass swap or loops land off the beat, the downbeat is wrong). op: shift (value = ms, e.g. -10 moves the grid 10 ms earlier), downbeat_here (the playhead is on beat 1 of a bar), beat_here (snap the nearest beat line to the playhead), bpm (value = the true BPM), bpm_nudge (value = ±BPM), double / half (wrong tempo octave, e.g. 87 → 174), reset (back to the analyzed grid). Saved to the library.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "op": {"type": "string", "enum": ["shift", "downbeat_here", "beat_here", "bpm", "bpm_nudge", "double", "half", "reset"]}, "value": {"type": "number"}}, "required": ["deck", "op"]}},
        {"name": "playlists", "description": "The listener's playlists (their own crates — prefer them when they name one: 'play my Peak Time playlist'). action: list (every playlist with its track ids), create (name + track_ids, e.g. save the set you just played; or name + rules for an intelligent playlist), add (id + track_ids appended), rate (track_ids + stars 0-5). rules: {text, genre, artist, bpm_min, bpm_max, energy_min, energy_max, keys: [camelot], compatible_with: camelot, rating_min, limit}.", "inputSchema": {"type": "object", "properties": {"action": {"type": "string", "enum": ["list", "create", "add", "rate"]}, "id": {"type": "integer"}, "name": {"type": "string"}, "track_ids": {"type": "array", "items": {"type": "integer"}}, "rules": {"type": "object"}, "stars": {"type": "integer"}}, "required": ["action"]}},
        {"name": "sampler", "description": "The 16-slot sampler, played over the mix (pads start on the next beat; loops on the next bar, in the mix's tempo). action: list (the slots), play (slot 1-16 — a one-shot like an air horn, riser, impact, kick, clap, snare roll, sub drop, laser…; a playing loop stops), stop (slot), grab (slot + deck + beats: capture that many beats of the song on a deck, from the beat it's on, as a loop — e.g. grab 4 beats of a vocal or drum break and layer it later), assign (slot + builtin name, or slot + file = absolute path to an audio file to load as the pad's sound, or slot + clear=true to empty it). Built-ins: Air horn, Siren, Riser, Impact, Kick, Clap, Snare roll, Laser, Downlifter, Rewind, Hi-hat, Sub drop, Vox hey, Noise sweep, Gunshot, Scratch. Use one-shots sparingly — a riser over a build's last 4 bars, an impact or sub drop ON the drop, a snare roll into it.", "inputSchema": {"type": "object", "properties": {"action": {"type": "string", "enum": ["list", "play", "stop", "grab", "assign"]}, "slot": {"type": "integer", "minimum": 1, "maximum": 16}, "deck": {"type": "integer", "enum": [1, 2]}, "beats": {"type": "number"}, "builtin": {"type": "string"}, "file": {"type": "string", "description": "absolute path to an audio file to load into the slot"}, "clear": {"type": "boolean"}}, "required": ["action"]}},
        {"name": "record_mix", "description": "Record the mix (the master output, as heard) to a WAV file in ~/Music/Waddle/Recordings. on=true starts, on=false stops and returns the file. video=true makes it a video instead: an MP4 with visuals that follow the music and the track titles, rendered after it stops (when the listener asks for a video of the set). Use when the listener asks to record / save the set.", "inputSchema": {"type": "object", "properties": {"on": {"type": "boolean"}, "video": {"type": "boolean"}}, "required": ["on"]}},
        {"name": "exit_loop", "description": "Leave a loop or part on a deck (e.g. a lyric loop) and keep playing the whole song from where it is; the deck's queue carries on after it. Its vocals / music setting stays — use set_deck_stems to bring the music back.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}}, "required": ["deck"]}},
        {"name": "find_lyric", "description": "Where a lyric is sung, from the song's own vocals (Whisper, word-timed; the first time for a song takes a few seconds — the very first use sets up and downloads the model, ~1.6 GB, a few minutes). With track_id: every place the phrase is sung in that song, with its time, the line around it and the whole bars a loop of it takes (start_bar/end_bar, 0-based from the first downbeat, for deck_queue_add). Without track_id: searches every song whose lyrics are already known. Matching ignores case and punctuation and allows small mis-hearings. If nothing matches, the song's lines are returned so you can pick the right words.", "inputSchema": {"type": "object", "properties": {"phrase": {"type": "string"}, "track_id": {"type": "integer"}, "bars": {"type": "number", "description": "loop length in bars (default: the shortest of 1, 2, 4, 8, 16 that holds the phrase)"}}, "required": ["phrase"]}},
        {"name": "loop_lyric", "description": "Loop a sung phrase on a deck — e.g. \"keep repeating 'waiting for love' on deck 2 over deck 1\". Finds the phrase (see find_lyric), puts that whole-bar loop on the deck now (front of its queue), turns repeat on, and — if the deck wasn't playing — starts it on the other deck's next bar, beat-matched. vocals_only (default true) turns the deck's music off so only the voice repeats over the other deck; false = the full song. occurrence picks which time it's sung (1 = first; default 1). Leave the loop with exit_loop (the song plays on from there), or stop with deck_play play=false.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "track_id": {"type": "integer"}, "phrase": {"type": "string"}, "occurrence": {"type": "integer"}, "bars": {"type": "number"}, "vocals_only": {"type": "boolean"}, "fade_in_beats": {"type": "number"}, "fade_out_beats": {"type": "number"}}, "required": ["deck", "track_id", "phrase"]}},
        {"name": "set_deck_stems", "description": "The VOCALS / MUSIC toggles of a deck, on the song playing there, in place and in time: vocals=false removes the singing (instrumental), music=false leaves only the vocals (a cappella), both true = the full song. The first time for a song it's separated in the background (~1 min) and switches by itself when ready; songs loaded on decks are usually prepared already.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "vocals": {"type": "boolean"}, "music": {"type": "boolean"}}, "required": ["deck", "vocals", "music"]}},
        {"name": "deck_skip", "description": "Go to the next track in a deck's queue (the Next button): if the deck is playing it blends in on the beat right away (2 bars); otherwise it's cued for deck_play.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}}, "required": ["deck"]}},
        {"name": "eject_deck", "description": "Take the track off a deck (stops it). If that deck has a queue, its next item is cued right away, ready for deck_play. Use it to clear a leftover track that is in the way.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}}, "required": ["deck"]}},
        {"name": "set_repeat", "description": "Loop what a deck is playing (a whole track from its first to last full bar, or the current segment) seamlessly, e.g. a techno bed under queued vocals. While repeat is on, that deck's queue waits.", "inputSchema": {"type": "object", "properties": {"deck": {"type": "integer", "enum": [1, 2]}, "on": {"type": "boolean"}}, "required": ["deck", "on"]}}
    ])
}

fn fmt_dur(s: f64) -> String {
    format!("{}:{:02}", (s / 60.0) as u64, (s % 60.0) as u64)
}

fn compact(t: &Track) -> Value {
    let folder = std::path::Path::new(&t.path).parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("");
    json!({
        "id": t.id, "title": t.title, "artist": t.artist, "genre": t.genre,
        "bpm": t.bpm.map(|b| (b * 10.0).round() / 10.0), "camelot": t.camelot, "energy": t.energy.map(|e| (e as f64 * 10.0).round() / 10.0),
        "duration": fmt_dur(t.duration), "folder": folder
    })
}

fn arg_i64(a: &Value, k: &str) -> Result<i64, String> {
    a[k].as_i64().or_else(|| a[k].as_f64().map(|f| f as i64)).ok_or_else(|| format!("missing integer '{k}'"))
}

/// Deck argument: 1/2 (or "A"/"B") → 0/1.
fn arg_deck(a: &Value) -> Result<usize, String> {
    match &a["deck"] {
        Value::Number(n) => match n.as_u64() {
            Some(1) => Ok(0),
            Some(2) => Ok(1),
            _ => Err("deck must be 1 or 2".into()),
        },
        Value::String(s) => match s.to_uppercase().as_str() {
            "1" | "A" => Ok(0),
            "2" | "B" => Ok(1),
            _ => Err("deck must be 1 or 2".into()),
        },
        _ => Err("deck required (1 or 2)".into()),
    }
}

fn item_json(core: &Core, x: &crate::core::DeckQueueItem) -> Value {
    json!({
        "item_id": x.uid, "track_id": x.track_id, "name": core.track_name(x.track_id),
        "start_bar": x.start_bar, "end_bar": x.end_bar, "label": x.label, "fade_bars": x.fade_bars,
    })
}

/// What the AI cursor acts out on screen before a tool changes anything.
fn gesture(core: &Arc<Core>, name: &str, a: &Value) {
    let title = |id: i64| core.lib.track(id).map(|t| t.title).unwrap_or_else(|| format!("#{id}"));
    let deck_n = |a: &Value| arg_deck(a).ok();
    let g = match name {
        "search_library" => match a["query"].as_str() {
            Some(q) if !q.trim().is_empty() => json!({"kind": "search", "query": q.trim(), "label": format!("Searching “{}”", q.trim())}),
            _ => return,
        },
        "search_audius" => match a["query"].as_str() {
            Some(q) if !q.trim().is_empty() => json!({"kind": "audius_search", "query": q.trim(), "label": format!("Searching Audius for “{}”", q.trim())}),
            _ => return,
        },
        "add_from_audius" => {
            let Some(aid) = a["audius_id"].as_str() else { return };
            json!({"kind": "audius_add", "audius_id": aid, "label": "Add from Audius"})
        }
        "search_archive" => match a["query"].as_str() {
            Some(q) if !q.trim().is_empty() => json!({"kind": "archive_search", "query": q.trim(), "label": format!("Searching the Internet Archive for “{}”", q.trim())}),
            _ => return,
        },
        "add_from_archive" => {
            let Some(aid) = a["archive_id"].as_str() else { return };
            json!({"kind": "archive_add", "archive_id": aid, "label": "Add from the Internet Archive"})
        }
        "search_jamendo" => match a["query"].as_str() {
            Some(q) if !q.trim().is_empty() => json!({"kind": "jamendo_search", "query": q.trim(), "label": format!("Searching Jamendo for “{}”", q.trim())}),
            _ => return,
        },
        "add_from_jamendo" => {
            let Some(jid) = a["jamendo_id"].as_str() else { return };
            json!({"kind": "jamendo_add", "jamendo_id": jid, "label": "Add from Jamendo"})
        }
        "search_youtube" => match a["query"].as_str() {
            Some(q) if !q.trim().is_empty() => json!({"kind": "youtube_search", "query": q.trim(), "label": format!("Searching YouTube for “{}”", q.trim())}),
            _ => return,
        },
        "add_from_youtube" => {
            let Some(yid) = a["youtube_id"].as_str() else { return };
            json!({"kind": "youtube_add", "youtube_id": yid, "label": "Add from YouTube"})
        }
        "deck_queue_add" => {
            let (Some(d), Some(id)) = (deck_n(a), a["track_id"].as_i64()) else { return };
            let part = a["section"].as_str().map(|s| format!(" ({s})")).or_else(|| {
                a["start_bar"].as_f64().map(|sb| format!(" (bars {}–{})", sb as i64 + 1, a["end_bar"].as_f64().map(|e| e as i64).unwrap_or(0)))
            });
            let now = a["now"].as_bool() == Some(true);
            json!({"kind": "drag", "track_id": id, "title": title(id), "deck": d, "now": now, "label": format!("{}{} → Deck {}{}", title(id), part.unwrap_or_default(), d + 1, if now { " (now)" } else { "" })})
        }
        "play_next" => {
            let Some(id) = a["track_id"].as_i64() else { return };
            let st = core.engine.status();
            let d = 1 - st.master;
            json!({"kind": "drag", "track_id": id, "title": title(id), "deck": d, "label": format!("Next: {}", title(id))})
        }
        "queue_tracks" | "build_set" => {
            let ids: Vec<i64> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            let Some(first) = ids.first().copied() else { return };
            let label = if ids.len() == 1 { title(first) } else { format!("{} + {} more", title(first), ids.len() - 1) };
            json!({"kind": "drag", "track_id": first, "title": label, "target": "ai-queue", "label": format!("Queue: {label}")})
        }
        "deck_play" => {
            let Some(d) = deck_n(a) else { return };
            let play = a["play"].as_bool().unwrap_or(true);
            json!({"kind": "click", "target": format!("play:{d}"), "label": if play { format!("Play deck {}", d + 1) } else { format!("Pause deck {}", d + 1) }})
        }
        "make_stems" => {
            let ids: Vec<i64> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            let Some(&first) = ids.first() else { return };
            let part = a["part"].as_str().unwrap_or("vocals");
            let more = if ids.len() > 1 { format!(" +{}", ids.len() - 1) } else { String::new() };
            let bpm = a["target_bpm"].as_f64().map(|b| format!(" → {b:.0} BPM")).unwrap_or_default();
            json!({"kind": "stems", "track_id": first, "title": title(first), "label": format!("Separating {part}: {}{more}{bpm}", title(first))})
        }
        "loop_lyric" => {
            let Some(d) = deck_n(a) else { return };
            json!({"kind": "click", "target": format!("lyrics:{d}"), "label": format!("Loop “{}” on deck {}", a["phrase"].as_str().unwrap_or(""), d + 1)})
        }
        "set_deck_stems" => {
            let Some(d) = deck_n(a) else { return };
            let cur = core.engine.status().decks[d].stem_mix;
            let v = a["vocals"].as_bool().unwrap_or(true);
            let target = if (cur[0] >= 0.5) != v { "vocals" } else { "music" };
            json!({"kind": "click", "target": format!("{target}:{d}"), "label": format!("Deck {}: {}", d + 1, match (v, a["music"].as_bool().unwrap_or(true)) {
                (true, true) => "full song", (false, true) => "vocals off", (true, false) => "vocals only", _ => "mute",
            })})
        }
        "deck_skip" => {
            let Some(d) = deck_n(a) else { return };
            json!({"kind": "click", "target": format!("skip:{d}"), "label": format!("Next on deck {}", d + 1)})
        }
        "eject_deck" => {
            let Some(d) = deck_n(a) else { return };
            json!({"kind": "click", "target": format!("eject:{d}"), "label": format!("Eject deck {}", d + 1)})
        }
        "sampler" if matches!(a["action"].as_str(), Some("play") | Some("stop")) => {
            let Some(s) = a["slot"].as_u64() else { return };
            json!({"kind": "click", "target": format!("sampler:{}", s.saturating_sub(1)), "label": format!("Sampler pad {s}")})
        }
        "deck_fx" => {
            let Some(d) = deck_n(a) else { return };
            let label = format!("Deck {}: {} {}", d + 1, a["effect"].as_str().unwrap_or("fx").replace('_', " "), match a["on"].as_bool() { Some(false) => "off", _ => "on" });
            json!({"kind": "click", "target": format!("fx:{d}"), "label": label})
        }
        "deck_control" => {
            let Some(d) = deck_n(a) else { return };
            let act = a["action"].as_str().unwrap_or("");
            let v = a["value"].as_f64();
            let target = match act {
                "auto_loop" => format!("autoloop:{d}"),
                "loop_halve" => format!("loop-halve:{d}"),
                "loop_double" => format!("loop-double:{d}"),
                "loop_move" | "beat_jump" => format!("{}:{d}", if v.unwrap_or(1.0) < 0.0 { "jump-back" } else { "jump-fwd" }),
                "tempo" | "tempo_range" => format!("tempo:{d}"),
                other => format!("{}:{d}", other.replace('_', "-")),
            };
            let label = format!("Deck {}: {}{}", d + 1, act.replace('_', " "), v.map(|v| format!(" {v}")).unwrap_or_default());
            json!({"kind": "click", "target": target, "label": label})
        }
        "set_repeat" => {
            let Some(d) = deck_n(a) else { return };
            json!({"kind": "click", "target": format!("repeat:{d}"), "label": format!("Repeat {} on deck {}", if a["on"].as_bool() == Some(true) { "on" } else { "off" }, d + 1)})
        }
        "deck_queue_remove" => {
            let Some(d) = deck_n(a) else { return };
            json!({"kind": "click", "target": format!("dq-clear:{d}"), "label": format!("Edit deck {} queue", d + 1)})
        }
        "start_set" => json!({"kind": "click", "target": "start", "label": "Start the set"}),
        "skip" => json!({"kind": "click", "target": "mixnow", "label": "Mix now"}),
        "stop_set" => json!({"kind": "click", "target": "stop", "label": "Stop"}),
        "plan_transition" => {
            let style = a["style"].as_str().unwrap_or("mix").replace('_', " ");
            let bars = a["length_bars"].as_f64().map(|b| format!(" · {b} bars")).unwrap_or_default();
            let to = a["to_track_id"].as_i64().map(title).unwrap_or_default();
            json!({"kind": "point", "target": "mixer", "label": format!("Plan: {style}{bars} into {to}")})
        }
        "set_tempo" => {
            let st = core.engine.status();
            json!({"kind": "point", "target": format!("bpm:{}", st.master), "label": format!("Tempo → {} BPM", a["bpm"].as_f64().unwrap_or(0.0))})
        }
        _ => return,
    };
    core.ai_gesture(g);
}

/// The human DJ's moves win: the AI may not change a deck they're working on, or take
/// over the mix while they're mixing by hand.
fn human_guard(core: &Arc<Core>, name: &str, a: &Value) -> Option<String> {
    const DECK_TOOLS: &[&str] = &[
        "deck_play", "deck_fx", "deck_control", "set_deck_stems", "loop_lyric", "eject_deck", "deck_skip", "mix_to_deck", "exit_loop", "set_loop_fade",
        "set_repeat", "edit_beatgrid",
    ];
    let deck_touched = |d: usize| {
        core.human_busy(d).map(|s| {
            format!(
                "The DJ is working on deck {} right now (they touched it {s} s ago) — leave that deck alone. Plan around it, or tell them your idea with `say`.",
                d + 1
            )
        })
    };
    let deck_tool = DECK_TOOLS.contains(&name) || (name == "deck_queue_add" && a["now"].as_bool() == Some(true));
    if deck_tool {
        if let Ok(d) = arg_deck(a) {
            return deck_touched(d);
        }
    }
    if matches!(name, "skip" | "set_tempo" | "stop_set" | "start_set" | "play_next") {
        if core.dj.lock().copilot.follow.is_some() {
            return Some("The DJ is mixing by hand right now — the app follows their mix and hands back to you afterwards. Queue and plan instead.".into());
        }
        if matches!(name, "skip" | "set_tempo" | "stop_set") {
            return deck_touched(0).or_else(|| deck_touched(1));
        }
    }
    None
}

pub(crate) fn call_tool(core: &Arc<Core>, name: &str, a: &Value) -> Result<Value, String> {
    let e = |e: anyhow::Error| e.to_string();
    if let Some(msg) = human_guard(core, name, a) {
        return Err(msg);
    }
    gesture(core, name, a);
    match name {
        "get_status" => {
            let st = core.engine.status();
            let stems = [0, 1].map(|i| core.deck_stems_state(&st.decks[i]));
            let moves = core.human_moves(std::time::Duration::from_secs(300));
            let working: Vec<usize> = (0..2).filter(|i| core.human_busy(*i).is_some()).map(|i| i + 1).collect();
            let dj = core.dj.lock();
            let deck = |i: usize| {
                let d = &st.decks[i];
                let sx = &stems[i];
                let bar = (d.beat / 4.0).floor();
                json!({
                    "deck": if i == 0 { "A" } else { "B" },
                    "track": d.track_id.map(|id| json!({"id": id, "name": core.track_name(id)})),
                    "playing": d.playing, "bar": bar, "beat": (d.beat * 1000.0).round() / 1000.0, "rate": (d.rate * 10000.0).round() / 10000.0, "blending": d.xfading, "region_sec": d.region, "bpm": (d.bpm * 100.0).round() / 100.0,
                    "remaining": fmt_dur(((d.duration - d.pos) / d.rate.max(0.01)).max(0.0)),
                    "repeat": d.repeat,
                    "manual_loop_sec": d.mloop, "manual_loop_on": d.mloop_on, "loop_in_sec": d.loop_in,
                    "fx": {"effect": d.fx.kind, "beats": d.fx.beats, "level": d.fx.level, "on": d.fx.on},
                    "reverse": d.reverse, "censor": d.censor, "slip": d.slip, "key_lock": d.keylock, "key_shift": d.semis,
                    "vocals_on": d.stem_mix[0] >= 0.5, "music_on": d.stem_mix[1] >= 0.5,
                    "stems": {"state": sx.state, "progress": (sx.progress * 100.0).round() / 100.0, "loaded_on_deck": d.stems},
                    "now_from_deck_queue": dj.deck_now[i].as_ref().map(|x| item_json(core, x)),
                    "deck_queue": dj.deck_queues[i].iter().map(|x| item_json(core, x)).collect::<Vec<_>>(),
                })
            };
            Ok(json!({
                "autopilot": dj.autopilot, "brief": dj.brief, "set_bpm": dj.set_bpm,
                "master_deck": if st.master == 0 { "A" } else { "B" },
                "decks": [deck(0), deck(1)],
                "transition": st.transition,
                "armed_plan": dj.armed.as_ref().map(|x| json!({"from": x.from, "to": x.to, "plan": x.resolved, "source": x.source})),
                "queue": dj.queue.iter().map(|id| json!({"id": id, "name": core.track_name(*id)})).collect::<Vec<_>>(),
                "history": dj.history.iter().map(|id| json!({"id": id, "name": core.track_name(*id)})).collect::<Vec<_>>(),
                "ai_planning": dj.agent_running,
                "dj": {
                    "recent_moves": moves,
                    "following_your_mix": dj.copilot.follow.is_some(),
                    "working_on_deck": working,
                },
                "controller": {
                    "connected": core.controller.lock().connected.clone(),
                    "midi_inputs": core.controller.lock().inputs.clone(),
                },
            }))
        }
        "library_overview" => {
            let all = core.lib.all();
            let analyzed: Vec<&Track> = all.iter().filter(|t| t.status == "ok").collect();
            let mut genres: BTreeMap<String, usize> = BTreeMap::new();
            let mut folders: BTreeMap<String, usize> = BTreeMap::new();
            let mut bpm: BTreeMap<String, usize> = BTreeMap::new();
            let mut energy: BTreeMap<String, usize> = BTreeMap::new();
            for t in &analyzed {
                let g = if t.genre.trim().is_empty() { "(untagged)".to_string() } else { t.genre.trim().to_string() };
                *genres.entry(g).or_default() += 1;
                let folder = std::path::Path::new(&t.path).parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("").to_string();
                *folders.entry(folder).or_default() += 1;
                if let Some(b) = t.bpm {
                    let lo = (b / 10.0).floor() * 10.0;
                    *bpm.entry(format!("{}-{}", lo, lo + 9.0)).or_default() += 1;
                }
                if let Some(en) = t.energy {
                    *energy.entry(format!("{}", en.round() as i32)).or_default() += 1;
                }
            }
            let top = |m: BTreeMap<String, usize>| {
                let mut v: Vec<_> = m.into_iter().collect();
                v.sort_by(|a, b| b.1.cmp(&a.1));
                v.truncate(40);
                v.into_iter().map(|(k, n)| json!([k, n])).collect::<Vec<_>>()
            };
            let structured = analyzed.iter().filter(|t| core.lib.analysis(t.id).is_some_and(|a| !a.phrase_group.is_empty())).count();
            let originals: Vec<&&Track> = analyzed.iter().filter(|t| !t.path.starts_with(crate::stems::SCHEME)).collect();
            let separated = originals.iter().filter(|t| crate::stems::is_separated(t.id)).count();
            let with_lyrics = originals.iter().filter(|t| crate::lyrics::state(t.id).0 == "ready").count();
            Ok(json!({
                "tracks_total": all.len(), "analyzed": analyzed.len(),
                "song_maps": {"structure_from_audio": structured, "vocals_separated": separated, "lyrics": with_lyrics, "of": originals.len(),
                    "note": "every analysed song has a structure map; vocals and lyrics are added in the background, newest imports first"},
                "genres": top(genres), "folders": top(folders), "bpm_ranges": bpm, "energy": energy,
            }))
        }
        "search_library" => {
            let q = SearchQuery {
                text: a["query"].as_str().map(String::from),
                bpm_min: a["bpm_min"].as_f64(),
                bpm_max: a["bpm_max"].as_f64(),
                camelot: a["camelot"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()),
                energy_min: a["energy_min"].as_f64().map(|x| x as f32),
                energy_max: a["energy_max"].as_f64().map(|x| x as f32),
                limit: Some(500),
                only_analyzed: true,
            };
            let limit = a["limit"].as_u64().unwrap_or(40).min(200) as usize;
            let exclude = a["exclude_played"].as_bool().unwrap_or(true);
            let played = core.dj.lock().history.clone();
            let res: Vec<Value> = core.lib.search(&q).iter().filter(|t| !exclude || !played.contains(&t.id)).take(limit).map(compact).collect();
            Ok(json!({"count": res.len(), "tracks": res}))
        }
        "get_tracks" => {
            let ids: Vec<i64> = a["track_ids"].as_array().ok_or("track_ids required")?.iter().filter_map(|v| v.as_i64()).collect();
            let mut out = Vec::new();
            for id in ids.into_iter().take(30) {
                let t = core.lib.track(id).ok_or(format!("unknown track {id}"))?;
                let an = core.analysis_of(id).map_err(e)?;
                let phrase_energy: Vec<f32> = an
                    .bar_energy
                    .chunks(8)
                    .zip(an.bar_bass.chunks(8))
                    .map(|(en, b)| {
                        let v = 0.5 * en.iter().sum::<f32>() / en.len() as f32 + 0.5 * b.iter().sum::<f32>() / b.len() as f32;
                        (v * 100.0).round() / 100.0
                    })
                    .collect();
                out.push(json!({
                    "id": id, "title": t.title, "artist": t.artist, "genre": t.genre,
                    "bpm": an.bpm, "key": an.key, "camelot": an.camelot, "energy": an.energy,
                    "duration": fmt_dur(an.duration), "total_bars": an.bars,
                    "sections": an.sections,
                    "phrase_energy_per_8_bars": phrase_energy,
                    "suggested_mix_in_bar": an.mix_in_bar, "suggested_mix_out_bar": an.mix_out_bar,
                    "song_map": core.song_map(id).map(|m| match m.source {
                        "lyrics" => json!({"source": m.source, "parts": m.parts, "hooks": m.hooks, "themes": m.themes}),
                        s => json!({"source": s, "parts": m.parts, "themes": m.themes,
                            "note": format!("lyrics {} — labels come from the {s}; use sounds_like / times / themes (the signature part is themes[0])", crate::lyrics::state(id).0)}),
                    }),
                }));
            }
            Ok(json!(out))
        }
        "get_playbook" => Ok(json!({"playbook": crate::agent::playbook(core)})),
        "set_brief" => {
            let b = a["brief"].as_str().ok_or("brief required")?.to_string();
            core.dj.lock().brief = Some(b.clone());
            core.log("user", format!("Brief: {b}"));
            Ok(json!({"ok": true}))
        }
        "build_set" => {
            let ids: Vec<i64> = a["track_ids"].as_array().ok_or("track_ids required")?.iter().filter_map(|v| v.as_i64()).collect();
            let replace = a["mode"].as_str() != Some("append");
            if let Some(b) = a["brief"].as_str().filter(|b| !b.trim().is_empty()) {
                core.dj.lock().brief = Some(b.to_string());
            }
            let overrides = a["overrides"].as_array().cloned().unwrap_or_default();
            let lines = core.build_set(ids.clone(), replace, &overrides, a["start"].as_bool().unwrap_or(false)).map_err(e)?;
            core.log("dj", format!("Set planned: {} track{}{}", ids.len(), if ids.len() == 1 { "" } else { "s" }, if replace { "" } else { " added" }));
            Ok(json!({"transitions": lines, "queue": core.dj.lock().queue.iter().copied().collect::<Vec<_>>()}))
        }
        "queue_tracks" => {
            let ids: Vec<i64> = a["track_ids"].as_array().ok_or("track_ids required")?.iter().filter_map(|v| v.as_i64()).collect();
            let replace = a["mode"].as_str() == Some("replace");
            let q = core.queue_tracks(ids.clone(), replace).map_err(e)?;
            core.log("dj", format!("Queued {} track{}{}", ids.len(), if ids.len() == 1 { "" } else { "s" }, if replace { " (replaced queue)" } else { "" }));
            Ok(json!({"queue": q}))
        }
        "plan_transition" => {
            let plan: TransitionPlan = serde_json::from_value({
                let mut v = a.clone();
                v["source"] = json!("ai");
                v
            })
            .map_err(|x| format!("invalid plan: {x}"))?;
            let _ = arg_i64(a, "from_track_id")?;
            let resolved = core.plan_transition(plan).map_err(e)?;
            Ok(json!({"ok": true, "resolved": resolved}))
        }
        "start_set" => {
            if core.dj.lock().queue.is_empty() && !core.engine.status().decks.iter().any(|d| d.playing) {
                return Err("queue is empty — queue_tracks first".into());
            }
            core.request_start();
            Ok(json!({"ok": true, "message": "starting"}))
        }
        "play_next" => {
            let id = arg_i64(a, "track_id")?;
            let soon = a["when"].as_str() == Some("soon");
            // avoid recursively spawning a refine agent from inside an agent run
            let was = core.dj.lock().agent_running;
            core.dj.lock().agent_running = true;
            let r = core.play_next(id, soon);
            core.dj.lock().agent_running = was;
            r.map(|m| json!({"ok": true, "message": m})).map_err(e)
        }
        "deck_queue_add" => {
            let deck = arg_deck(a)?;
            let id = arg_i64(a, "track_id")?;
            let (mut sb, mut eb) = (a["start_bar"].as_f64(), a["end_bar"].as_f64());
            let mut label = None;
            if let Some(sec) = a["section"].as_str() {
                let an = core.analysis_of(id).map_err(e)?;
                let mut words = sec.split_whitespace();
                let kind = words.next().unwrap_or("").to_lowercase();
                let nth = words.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(1).max(1);
                let s = an
                    .sections
                    .iter()
                    .filter(|s| s.kind == kind)
                    .nth(nth - 1)
                    .ok_or(format!("no section '{sec}' — sections are {:?}", an.sections.iter().map(|s| format!("{} {}-{}", s.kind, s.start_bar, s.end_bar)).collect::<Vec<_>>()))?;
                sb = Some(s.start_bar as f64);
                eb = Some(s.end_bar as f64);
                let mut l = kind.clone();
                l[..1].make_ascii_uppercase();
                label = Some(if nth > 1 { format!("{l} {nth}") } else { l });
            }
            let at = a["position"].as_u64().map(|x| x as usize);
            let m = if a["now"].as_bool() == Some(true) {
                core.deck_play_now(deck, id, sb, eb, label, a["fade_bars"].as_f64(), true).map_err(e)?
            } else {
                core.deck_queue_add(deck, id, sb, eb, label, a["fade_bars"].as_f64(), at, true).map_err(e)?
            };
            Ok(json!({"ok": true, "message": m}))
        }
        "deck_queue_remove" => {
            let deck = arg_deck(a)?;
            if a["all"].as_bool() == Some(true) {
                core.deck_queue_clear(deck);
            } else {
                core.deck_queue_remove(deck, a["item_id"].as_u64().ok_or("item_id or all=true required")?).map_err(e)?;
            }
            Ok(json!({"ok": true}))
        }
        "search_audius" => {
            let q = a["query"].as_str().ok_or("query required")?;
            let limit = a["limit"].as_u64().unwrap_or(15).min(40) as usize;
            let res = core.audius_search(q, limit).map_err(e)?;
            let list: Vec<Value> = res
                .iter()
                .map(|t| json!({"audius_id": t.id, "title": t.title, "artist": t.artist, "genre": t.genre, "mood": t.mood, "duration": fmt_dur(t.duration), "audius_bpm": t.bpm, "key": t.key, "license": t.license, "plays": t.plays, "track_id": t.track_id}))
                .collect();
            Ok(json!({"count": list.len(), "tracks": list}))
        }
        "add_from_audius" => {
            let aid = a["audius_id"].as_str().ok_or("audius_id required")?;
            let t = crate::audius::track(aid).map_err(e)?;
            let name = format!("{} – {}", t.artist, t.title);
            let id = core.audius_add(t).map_err(e)?;
            let an = core.analysis_of(id).map_err(e)?;
            core.log("dj", format!("Added from Audius: {name}"));
            Ok(json!({"ok": true, "track_id": id, "name": name, "bpm": an.bpm, "camelot": an.camelot, "total_bars": an.bars, "sections": an.sections}))
        }
        "search_archive" => {
            let q = a["query"].as_str().ok_or("query required")?;
            let limit = a["limit"].as_u64().unwrap_or(15).min(40) as usize;
            let res = core.ia_search(q, limit, a["min_seconds"].as_f64().unwrap_or(30.0)).map_err(e)?;
            let list: Vec<Value> = res
                .iter()
                .map(|t| json!({"archive_id": t.id, "title": t.title, "artist": t.artist, "genre": t.genre, "duration": fmt_dur(t.duration), "license": t.license, "track_id": t.track_id}))
                .collect();
            Ok(json!({"count": list.len(), "tracks": list}))
        }
        "add_from_archive" => {
            let aid = a["archive_id"].as_str().ok_or("archive_id required")?;
            let t = crate::ia::track(aid).map_err(e)?;
            let name = format!("{} – {}", t.artist, t.title);
            let id = core.ia_add(t).map_err(e)?;
            let an = core.analysis_of(id).map_err(e)?;
            core.log("dj", format!("Added from the Internet Archive: {name}"));
            Ok(json!({"ok": true, "track_id": id, "name": name, "bpm": an.bpm, "camelot": an.camelot, "total_bars": an.bars, "sections": an.sections}))
        }
        "search_jamendo" => {
            let q = a["query"].as_str().ok_or("query required")?;
            let limit = a["limit"].as_u64().unwrap_or(15).min(40) as usize;
            let res = core.jam_search(q, limit, a["min_seconds"].as_f64().unwrap_or(30.0)).map_err(e)?;
            let list: Vec<Value> = res
                .iter()
                .map(|t| json!({"jamendo_id": t.id, "title": t.title, "artist": t.artist, "genre": t.genre, "duration": fmt_dur(t.duration), "license": t.license, "track_id": t.track_id}))
                .collect();
            Ok(json!({"count": list.len(), "tracks": list}))
        }
        "add_from_jamendo" => {
            let jid = a["jamendo_id"].as_str().ok_or("jamendo_id required")?;
            let t = crate::jam::track(jid).map_err(e)?;
            let name = format!("{} – {}", t.artist, t.title);
            let id = core.jam_add(t).map_err(e)?;
            let an = core.analysis_of(id).map_err(e)?;
            core.log("dj", format!("Added from Jamendo: {name}"));
            Ok(json!({"ok": true, "track_id": id, "name": name, "bpm": an.bpm, "camelot": an.camelot, "total_bars": an.bars, "sections": an.sections}))
        }
        "search_youtube" => {
            let q = a["query"].as_str().ok_or("query required")?;
            let limit = a["limit"].as_u64().unwrap_or(15).min(40) as usize;
            let res = core.yt_search(q, limit, a["min_seconds"].as_f64().unwrap_or(30.0)).map_err(e)?;
            let list: Vec<Value> = res
                .iter()
                .map(|t| json!({"youtube_id": t.id, "title": t.title, "artist": t.artist, "genre": t.genre, "duration": fmt_dur(t.duration), "views": t.plays, "track_id": t.track_id}))
                .collect();
            Ok(json!({"count": list.len(), "tracks": list}))
        }
        "add_from_youtube" => {
            let yid = a["youtube_id"].as_str().ok_or("youtube_id required")?;
            let t = crate::youtube::track(yid).map_err(e)?;
            let name = format!("{} – {}", t.artist, t.title);
            let id = core.yt_add(t).map_err(e)?;
            let an = core.analysis_of(id).map_err(e)?;
            core.log("dj", format!("Added from YouTube: {name}"));
            Ok(json!({"ok": true, "track_id": id, "name": name, "bpm": an.bpm, "camelot": an.camelot, "total_bars": an.bars, "sections": an.sections}))
        }
        "make_stems" => {
            let ids: Vec<i64> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            if ids.is_empty() {
                return Err("track_ids required".into());
            }
            let part = crate::stems::Part::parse(a["part"].as_str().unwrap_or("vocals")).ok_or("part must be vocals or instrumental")?;
            // vocals-only / instrumental is the deck's VOCALS / MUSIC buttons on the normal song:
            // a separated copy only when it has to be retimed or re-keyed (a genre flip)
            const USE_DECK: &str = "put the normal song on a deck (deck_queue_add) and switch its VOCALS / MUSIC with set_deck_stems (vocals=false → instrumental, music=false → just the vocals)";
            let rekey = a["semitones"].as_i64().is_some_and(|s| s != 0) || a["match_key_of"].is_i64();
            match a["target_bpm"].as_f64() {
                None if !rekey => return Err(format!("No separate copy needed: {USE_DECK}.")),
                Some(target) if !rekey => {
                    for id in &ids {
                        let Some(src) = core.lib.track(*id) else { continue };
                        let Some(bpm) = src.bpm.filter(|b| *b > 0.0) else { continue };
                        let (_, synced) = crate::automix::sync_rate(target, bpm);
                        if synced {
                            return Err(format!("{} ({bpm:.0} BPM) beat-matches {target:.0} BPM on a deck by itself — no copy needed: {USE_DECK}.", src.title));
                        }
                    }
                }
                _ => {}
            }
            let made = core
                .make_stems(
                    &ids,
                    part,
                    a["target_bpm"].as_f64(),
                    a["feel"].as_str().unwrap_or("auto"),
                    a["semitones"].as_i64().map(|s| s as i32),
                    a["match_key_of"].as_i64(),
                    true,
                )
                .map_err(e)?;
            let t0 = std::time::Instant::now();
            loop {
                let pending = made.iter().any(|(_, id, _)| core.lib.track(*id).is_some_and(|t| t.status != "ok" && t.status != "error"));
                if !pending || t0.elapsed() > std::time::Duration::from_secs(100) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            let items: Vec<Value> = made
                .iter()
                .map(|(src, id, note)| {
                    let t = core.lib.track(*id);
                    let status = t.as_ref().map(|t| t.status.clone()).unwrap_or_default();
                    match (status.as_str(), core.lib.analysis(*id)) {
                        ("ok", Some(an)) => json!({"source_track_id": src, "track_id": id, "status": "ready", "what": note, "bpm": an.bpm, "camelot": an.camelot, "total_bars": an.bars, "sections": an.sections}),
                        ("error", _) => json!({"source_track_id": src, "track_id": id, "status": "error", "what": note, "error": core.lib.track_error(*id)}),
                        _ => json!({"source_track_id": src, "track_id": id, "status": "working", "what": note}),
                    }
                })
                .collect();
            let working = items.iter().any(|i| i["status"] == "working");
            Ok(json!({"stems": items, "note": if working { "Some stems are still separating — call make_stems again with the same arguments to keep waiting." } else { "" }}))
        }
        "find_lyric" => {
            let phrase = a["phrase"].as_str().unwrap_or("").to_string();
            let bars = a["bars"].as_f64();
            if let Some(tid) = a["track_id"].as_i64() {
                let hits = core.lyric_hits(tid, &phrase, bars).map_err(e)?;
                if hits.is_empty() {
                    let lines: Vec<Value> = crate::lyrics::get(tid)
                        .map(|l| l.lines.iter().map(|x| json!({"start_sec": (x.s * 10.0).round() / 10.0, "text": x.text})).collect())
                        .unwrap_or_default();
                    return Ok(json!({"hits": [], "note": "Not sung as typed — here are the song's lines (as heard)", "lines": lines}));
                }
                return Ok(json!({"track_id": tid, "hits": hits}));
            }
            let mut out = vec![];
            let mut unknown = 0;
            for t in core.lib.all() {
                if t.path.starts_with(crate::stems::SCHEME) || t.status != "ok" {
                    continue;
                }
                if crate::lyrics::get(t.id).is_none() {
                    unknown += 1;
                    continue;
                }
                for h in core.lyric_hits(t.id, &phrase, bars).unwrap_or_default() {
                    out.push(json!({"track_id": t.id, "name": format!("{} – {}", t.artist, t.title), "hit": h}));
                }
            }
            Ok(json!({"hits": out, "songs_without_lyrics_yet": unknown, "note": if unknown > 0 { "Songs not transcribed yet weren't searched: call find_lyric with their track_id." } else { "" }}))
        }
        "resize_loop" => {
            let deck = arg_deck(a)?;
            let ds = core.engine.status().decks[deck].clone();
            let tid = ds.track_id.ok_or("deck is empty")?;
            let [s, en] = ds.region.ok_or("no loop on that deck")?;
            let an = core.analysis_of(tid).map_err(e)?;
            let beat = 60.0 / an.bpm;
            let s2 = s + a["start_shift_beats"].as_f64().unwrap_or(0.0) * beat;
            let e2 = match a["bars"].as_f64() { Some(b) => s2 + b * 4.0 * beat, None => en + (s2 - s) };
            let (ns, ne) = core.set_loop_region(deck, s2, e2).map_err(e)?;
            Ok(json!({"ok": true, "message": format!("Deck {}: loop is now {:.2} bars ({:.2}–{:.2} s)", deck + 1, (ne - ns) / (4.0 * beat), ns, ne)}))
        }
        "playlists" => {
            let ids: Vec<i64> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            let changed = || {
                let _ = core.app.emit("playlists://changed", ());
            };
            match a["action"].as_str().unwrap_or("list") {
                "list" => Ok(json!({"ok": true, "playlists": core.lib.playlists().iter().map(|p| json!({"id": p.id, "name": p.name, "intelligent": p.smart.is_some(), "track_ids": p.tracks})).collect::<Vec<_>>()})),
                "create" => {
                    let name = a["name"].as_str().filter(|n| !n.trim().is_empty()).ok_or("name required")?;
                    let rules: Option<crate::library::SmartRules> = if a["rules"].is_object() { Some(serde_json::from_value(a["rules"].clone()).map_err(|x| format!("rules: {x}"))?) } else { None };
                    let id = core.lib.playlist_create(name, rules.as_ref()).map_err(e)?;
                    if rules.is_none() {
                        core.lib.playlist_set_tracks(id, &ids).map_err(e)?;
                    }
                    changed();
                    core.log("dj", format!("Made the playlist “{name}”"));
                    Ok(json!({"ok": true, "id": id, "message": format!("Created playlist {name}")}))
                }
                "add" => {
                    let id = a["id"].as_i64().ok_or("id required")?;
                    let p = core.lib.playlists().into_iter().find(|p| p.id == id).ok_or("no such playlist")?;
                    let mut t = p.tracks;
                    t.extend(ids.iter().filter(|x| !t.contains(x)).copied().collect::<Vec<_>>());
                    core.lib.playlist_set_tracks(id, &t).map_err(e)?;
                    changed();
                    Ok(json!({"ok": true, "message": format!("{} now has {} tracks", p.name, t.len())}))
                }
                "rate" => {
                    let stars = a["stars"].as_u64().unwrap_or(0).min(5) as u8;
                    for id in &ids {
                        core.lib.set_rating(*id, stars).map_err(e)?;
                    }
                    let _ = core.app.emit("library://changed", ());
                    changed();
                    Ok(json!({"ok": true, "message": format!("Rated {} track(s) {stars} stars", ids.len())}))
                }
                other => Err(format!("unknown action {other}")),
            }
        }
        "sampler" => {
            let slot = a["slot"].as_u64().map(|x| (x as usize).saturating_sub(1));
            let need = || slot.filter(|s| *s < crate::sampler::SLOTS).ok_or_else(|| "slot 1-16 required".to_string());
            match a["action"].as_str().unwrap_or("list") {
                "list" => {
                    let st = core.engine.status().sampler;
                    let bank = core.sampler.lock().clone();
                    Ok(json!({"ok": true, "slots": bank.iter().enumerate().map(|(k, s)| json!({"slot": k + 1, "name": s.as_ref().map(|s| s.name.clone()), "loop": s.as_ref().map(|s| s.looped), "state": (["empty", "ready", "playing", "starting"][st[k].min(3) as usize])})).collect::<Vec<_>>()}))
                }
                "play" | "stop" => {
                    let s = need()?;
                    core.sampler_play(s, a["action"] == "stop");
                    let name = core.sampler.lock()[s].as_ref().map(|x| x.name.clone()).unwrap_or_default();
                    let m = format!("Sampler {}: {} {}", s + 1, name, if a["action"] == "stop" { "stopped" } else { "on the next beat" });
                    core.log("dj", m.clone());
                    Ok(json!({"ok": true, "message": m}))
                }
                "grab" => {
                    let s = need()?;
                    let deck = arg_deck(a)?;
                    Ok(json!({"ok": true, "message": core.sampler_grab(s, deck, a["beats"].as_f64().unwrap_or(4.0), true).map_err(e)?}))
                }
                "assign" => {
                    let s = need()?;
                    let builtin = a["builtin"].as_str().map(String::from);
                    let file = a["file"].as_str().map(String::from);
                    Ok(json!({"ok": true, "message": core.sampler_assign(s, builtin, file, a["clear"].as_bool().unwrap_or(false)).map_err(e)?}))
                }
                other => Err(format!("unknown action {other}")),
            }
        }
        "edit_beatgrid" => {
            let deck = arg_deck(a)?;
            let (m, _) = core.grid_edit(deck, a["op"].as_str().ok_or("op required")?, a["value"].as_f64(), true).map_err(e)?;
            Ok(json!({"ok": true, "message": m}))
        }
        "record_mix" => {
            let on = a["on"].as_bool().unwrap_or(true);
            let m = match (a["video"].as_bool().unwrap_or(false) || (!on && core.video.lock().is_some()), on) {
                (true, true) => core.start_video(true),
                (true, false) => {
                    // rendering takes a while: do it in the background
                    let c = core.clone();
                    std::thread::spawn(move || c.stop_video(true));
                    Ok("Stopped — the video is being rendered and will be in ~/Music/Waddle/Recordings".into())
                }
                (false, true) => core.start_recording(true),
                (false, false) => core.stop_recording(true).map(|p| format!("Saved the mix to {p}")),
            };
            Ok(json!({"ok": true, "message": m.map_err(e)?}))
        }
        "deck_fx" => {
            let deck = arg_deck(a)?;
            let kind = match a["effect"].as_str() {
                Some(k) => Some(serde_json::from_value::<crate::fx::FxKind>(json!(k)).map_err(|_| format!("unknown effect {k}"))?),
                None => None,
            };
            let m = core
                .deck_fx(deck, kind, a["beats"].as_f64().map(|x| x as f32), a["level"].as_f64().map(|x| x as f32), a["on"].as_bool(), a["for_beats"].as_f64(), true)
                .map_err(e)?;
            Ok(json!({"ok": true, "message": m}))
        }
        "deck_control" => {
            let deck = arg_deck(a)?;
            let action = a["action"].as_str().ok_or("action required")?;
            Ok(json!({"ok": true, "message": core.deck_perf(deck, action, a["value"].as_f64(), true).map_err(e)?}))
        }
        "exit_loop" => {
            let deck = arg_deck(a)?;
            Ok(json!({"ok": true, "message": core.exit_loop(deck, true).map_err(e)?}))
        }
        "mix_to_deck" => {
            let deck = arg_deck(a)?;
            let style: crate::automix::Style = serde_json::from_value(a["style"].clone()).map_err(|_| "unknown style".to_string())?;
            Ok(json!({"ok": true, "message": core.mix_to(deck, style, a["bars"].as_f64(), true).map_err(e)?}))
        }
        "set_loop_fade" => {
            let deck = arg_deck(a)?;
            Ok(json!({"ok": true, "message": core.set_loop_fade(deck, a["fade_in"].as_f64().unwrap_or(0.0) as f32, a["fade_out"].as_f64().unwrap_or(0.0) as f32, true)}))
        }
        "loop_lyric" => {
            let deck = arg_deck(a)?;
            if a["fade_in_beats"].is_number() || a["fade_out_beats"].is_number() {
                let cur = core.engine.status().decks[deck].loop_fade;
                core.set_loop_fade(deck, a["fade_in_beats"].as_f64().map(|x| x as f32).unwrap_or(cur[0]), a["fade_out_beats"].as_f64().map(|x| x as f32).unwrap_or(cur[1]), true);
            }
            let tid = a["track_id"].as_i64().ok_or("track_id required")?;
            let m = core
                .lyric_loop(deck, tid, a["phrase"].as_str(), None, a["occurrence"].as_u64().map(|x| x as usize), a["bars"].as_f64(), Some(a["vocals_only"].as_bool().unwrap_or(true)), true)
                .map_err(e)?;
            Ok(json!({"ok": true, "message": m}))
        }
        "set_deck_stems" => {
            let deck = arg_deck(a)?;
            let m = core.set_deck_stems(deck, a["vocals"].as_bool().unwrap_or(true), a["music"].as_bool().unwrap_or(true), true).map_err(e)?;
            Ok(json!({"ok": true, "message": m}))
        }
        "deck_skip" => {
            let deck = arg_deck(a)?;
            Ok(json!({"ok": true, "message": core.deck_skip(deck).map_err(e)?}))
        }
        "eject_deck" => {
            let deck = arg_deck(a)?;
            core.deck_eject(deck);
            let next = core.dj.lock().deck_queues[deck].first().map(|it| core.describe_item(it));
            Ok(json!({"ok": true, "message": match next {
                Some(n) => format!("Deck {} ejected; cueing {n} from its queue", deck + 1),
                None => format!("Deck {} is empty", deck + 1),
            }}))
        }
        "deck_play" => {
            let deck = arg_deck(a)?;
            let play = a["play"].as_bool().unwrap_or(true);
            // a just-queued item may still be decoding onto the deck
            let t0 = std::time::Instant::now();
            while core.engine.status().decks[deck].track_id.is_none()
                && !core.dj.lock().deck_queues[deck].is_empty()
                && t0.elapsed() < std::time::Duration::from_secs(8)
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if core.engine.status().decks[deck].track_id.is_none() {
                return Err(format!("deck {} is empty — deck_queue_add something first", deck + 1));
            }
            if play {
                core.deck_play_at(deck, a["in_bars"].as_f64().unwrap_or(1.0));
            } else {
                core.engine.send(crate::engine::Cmd::Pause(deck));
            }
            Ok(json!({"ok": true}))
        }
        "set_repeat" => {
            let deck = arg_deck(a)?;
            let on = a["on"].as_bool().ok_or("on required")?;
            core.set_repeat(deck, on);
            core.log("dj", format!("Deck {} repeat {}", deck + 1, if on { "on" } else { "off" }));
            Ok(json!({"ok": true}))
        }
        "skip" => core.skip().map(|m| json!({"ok": true, "message": m})).map_err(e),
        "set_tempo" => {
            let bpm = a["bpm"].as_f64().ok_or("bpm required")?;
            core.set_tempo(bpm, a["over_bars"].as_f64().unwrap_or(8.0)).map_err(e)?;
            Ok(json!({"ok": true}))
        }
        "say" => {
            let m = a["message"].as_str().ok_or("message required")?;
            core.log("say", m);
            Ok(json!({"ok": true}))
        }
        "import_music" => {
            let home = if cfg!(target_os = "windows") {
                std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
            } else {
                std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
            }
            .unwrap_or_default();
            let paths: Vec<std::path::PathBuf> = a["paths"]
                .as_array()
                .ok_or("paths required")?
                .iter()
                .filter_map(|v| v.as_str())
                .map(|raw| match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
                    Some(rest) => std::path::Path::new(&home).join(rest),
                    None => std::path::PathBuf::from(raw),
                })
                .collect();
            if let Some(missing) = paths.iter().find(|p| !p.exists()) {
                return Err(format!("not found: {}", missing.display()));
            }
            let n = core.add_paths(&paths).map_err(e)?;
            core.log("system", format!("Imported {n} track{}", if n == 1 { "" } else { "s" }));
            Ok(json!({"added": n, "note": "analysis runs in the background; library_overview shows progress"}))
        }
        "stop_set" => {
            core.stop();
            core.log("dj", "Stopped by the AI");
            Ok(json!({"ok": true}))
        }
        _ => Err(format!("unknown tool {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_guard_allows_only_exact_local_hosts() {
        for ok in [
            "http://localhost",
            "http://localhost:1420",
            "https://localhost:8443",
            "http://127.0.0.1:7337",
            "http://[::1]:7337",
            "http://tauri.localhost",
            "tauri://localhost",
        ] {
            assert!(origin_allowed(ok), "{ok} should be allowed");
        }
        for bad in [
            "http://localhost.evil.com",
            "http://tauri.localhost.evil.com",
            "http://evil.com",
            "https://127.0.0.1.evil.com",
            "file:///etc/passwd",
            "http://evil.com@localhost.evil.com",
            "tauri://evil.com",
            "",
        ] {
            assert!(!origin_allowed(bad), "{bad} must be refused");
        }
    }
}
