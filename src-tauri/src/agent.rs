//! Runs the user's own AI CLI headless — Claude Code (`claude -p`) or OpenCode
//! (`opencode run`), chosen by `settings.ai.provider` — with the Waddle MCP
//! server attached, and streams its thinking/tool calls into the AI DJ log.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::core::{mcp_url, Core};
use crate::settings::OpenAiSettings;

#[derive(Clone, Debug)]
pub struct ClaudeInfo {
    pub path: PathBuf,
    pub env_path: String,
}

/// npm's opencode.cmd shim re-invokes cmd.exe, which mangles a multi-line quoted prompt
/// passed through it — resolve to the real binary the shim points at, when present.
fn resolve_shim_exe(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let is_batch = p.extension().map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")).unwrap_or(false);
        if is_batch {
            if let Some(dir) = p.parent() {
                for rel in ["node_modules/@opencode/cli/bin/opencode.exe", "node_modules/opencode-ai/bin/opencode.exe", "opencode.exe"] {
                    let c = dir.join(rel);
                    if c.exists() {
                        return c;
                    }
                }
            }
        }
    }
    p
}

/// First `where` hit that Windows can actually launch: npm shims list the extensionless
/// launcher first, and CreateProcess cannot run it.
#[cfg(windows)]
fn where_first_exe(name: &str) -> Option<PathBuf> {
    let out = Command::new("where").arg(name).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|p| !p.is_empty()).collect();
    lines
        .iter()
        .find(|p| {
            let l = p.to_ascii_lowercase();
            l.ends_with(".exe") || l.ends_with(".cmd") || l.ends_with(".bat")
        })
        .or_else(|| lines.first())
        .map(PathBuf::from)
}

/// GUI apps on macOS don't inherit the shell PATH, so ask a login+interactive shell.
/// Windows GUI apps do inherit PATH, so `where claude` is enough there.
pub fn detect_claude() -> Option<ClaudeInfo> {
    #[cfg(windows)]
    {
        let env_path = std::env::var("PATH").unwrap_or_default();
        if let Some(p) = where_first_exe("claude") {
            return Some(ClaudeInfo { path: p, env_path });
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            let c = PathBuf::from(appdata).join("npm").join("claude.cmd");
            if c.exists() {
                return Some(ClaudeInfo { path: c, env_path });
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut env_path = std::env::var("PATH").unwrap_or_default();
    let mut found: Option<PathBuf> = None;
    if let Ok(out) = Command::new(&shell)
        .args(["-ilc", "echo __CLAUDE__$(command -v claude); echo __PATH__$PATH"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines() {
            if let Some(p) = line.strip_prefix("__CLAUDE__") {
                let p = p.trim();
                if !p.is_empty() && std::path::Path::new(p).exists() {
                    found = Some(PathBuf::from(p));
                }
            }
            if let Some(p) = line.strip_prefix("__PATH__") {
                if !p.trim().is_empty() {
                    env_path = p.trim().to_string();
                }
            }
        }
    }
    if found.is_none() {
        let home = std::env::var("HOME").unwrap_or_default();
        for c in [
            format!("{home}/.claude/local/claude"),
            format!("{home}/.local/bin/claude"),
            "/opt/homebrew/bin/claude".into(),
            "/usr/local/bin/claude".into(),
        ] {
            if std::path::Path::new(&c).exists() {
                found = Some(PathBuf::from(c));
                break;
            }
        }
    }
    found.map(|path| ClaudeInfo { path, env_path })
    }
}

/// Same shape as ClaudeInfo (path + PATH to run it with); OpenCode is detected on demand
/// per run instead of being cached on Core.
pub fn detect_opencode() -> Option<ClaudeInfo> {
    let env_path = std::env::var("PATH").unwrap_or_default();
    #[cfg(windows)]
    {
        if let Some(p) = where_first_exe("opencode") {
            return Some(ClaudeInfo { path: resolve_shim_exe(p), env_path });
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            let c = PathBuf::from(appdata).join("npm").join("opencode.cmd");
            if c.exists() {
                return Some(ClaudeInfo { path: resolve_shim_exe(c), env_path });
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Ok(out) = Command::new("which").arg("opencode").output() {
            if out.status.success() {
                if let Some(p) = String::from_utf8_lossy(&out.stdout).lines().next().map(str::trim).filter(|p| !p.is_empty() && std::path::Path::new(p).exists()) {
                    return Some(ClaudeInfo { path: PathBuf::from(p), env_path });
                }
            }
        }
        let home = std::env::var("HOME").unwrap_or_default();
        for c in [
            format!("{home}/.opencode/bin/opencode"),
            format!("{home}/.local/bin/opencode"),
            "/opt/homebrew/bin/opencode".into(),
            "/usr/local/bin/opencode".into(),
        ] {
            if std::path::Path::new(&c).exists() {
                return Some(ClaudeInfo { path: resolve_shim_exe(PathBuf::from(c)), env_path });
            }
        }
        None
    }
}

/// Is the configured AI CLI present? (Claude is cached on Core at startup; OpenCode is
/// cached with a TTL — positives 300 s, negatives 5 s — so the director loop can ask cheaply.)
pub fn available(core: &Core) -> bool {
    let ai = core.settings.lock().ai.clone();
    match ai.provider.trim().to_ascii_lowercase().as_str() {
        "opencode" => opencode_info().is_some(),
        "openai" => api_ready(&ai.openai, true),
        "openai_compatible" => api_ready(&ai.openai_compatible, false),
        _ => core.claude.lock().is_some(),
    }
}

/// An API provider is usable when a model is set and (for OpenAI) a key resolves.
fn api_ready(cfg: &OpenAiSettings, is_openai: bool) -> bool {
    !cfg.model.trim().is_empty() && (!is_openai || !cfg.key(true).is_empty())
}

/// (base_url, api_key, model) for an API provider, with provider defaults applied.
fn api_cfg(core: &Core, compatible: bool) -> (String, String, String) {
    let ai = core.settings.lock().ai.clone();
    let (cfg, default_base) = if compatible {
        (&ai.openai_compatible, "http://localhost:11434/v1")
    } else {
        (&ai.openai, "https://api.openai.com/v1")
    };
    (cfg.endpoint(default_base), cfg.key(!compatible), cfg.model.trim().to_string())
}

static OPENCODE_CACHE: std::sync::OnceLock<parking_lot::Mutex<Option<(std::time::Instant, Option<ClaudeInfo>)>>> = std::sync::OnceLock::new();

fn opencode_info() -> Option<ClaudeInfo> {
    let m = OPENCODE_CACHE.get_or_init(|| parking_lot::Mutex::new(None));
    let mut g = m.lock();
    // Positives re-probe at most every 300 s, negatives every 5 s, so the director
    // thread never spawns `where` per tick while OpenCode is absent or stale.
    let fresh = g.as_ref().is_some_and(|(t, v)| {
        let ttl = if v.is_some() { std::time::Duration::from_secs(300) } else { std::time::Duration::from_secs(5) };
        t.elapsed() < ttl
    });
    if !fresh {
        *g = Some((std::time::Instant::now(), detect_opencode()));
    }
    g.as_ref().and_then(|(_, v)| v.clone())
}

/// Forget the cached OpenCode detection (provider changed, or the user re-detected).
pub fn invalidate_opencode_cache() {
    if let Some(m) = OPENCODE_CACHE.get() {
        *m.lock() = None;
    }
}

/// Where the cached OpenCode binary lives, for the connection UI.
pub fn opencode_path() -> Option<String> {
    opencode_info().map(|i| i.path.to_string_lossy().into_owned())
}

const DJ_SYSTEM: &str = r#"You are the resident AI DJ inside Waddle, a desktop DJ app. You control the decks ONLY through the waddle MCP tools. You run headless: nobody will answer questions, so make confident decisions and keep going until your job is done.

How the app works
- Every analyzed track has BPM, Camelot key, a 1-10 energy score and phrase sections measured in BARS (bar 0 = first downbeat, 4 beats per bar).
- build_set queues a set AND plans every transition in one call — always use it to set up or extend a set (never queue_tracks + one plan_transition per pair: that is slow and the music waits on you). The app picks each mix's style and places it on the phrases; add overrides only for special moments. plan_transition is for changing one transition. The audio engine executes plans sample-accurately on the beat grid and auto-syncs tempo (within ±8%, half/double folded).
- Styles: bass_swap (incoming at full volume with lows killed, lows swap at bass_swap_bar; the DnB/jungle staple), blend (long volume crossfade with bass swap; house/techno/melodic), filter_sweep (outgoing high-passes away while incoming low-pass opens; good out of breakdowns), echo_out (beat-synced echo on the outgoing then cut; use for tempo jumps or key clashes), brake (vinyl stop on the outgoing, incoming drops in on the beat it stops; great for big genre/tempo jumps), cut (hard cut on the downbeat for drama), custom (provide automation lanes).
- Phrasing (do this like a pro): leave mix_out_bar and mix_in_bar OUT of plan_transition. The engine then hands each track over where its 2nd drop ends (about 1.5-2.5 minutes per track, like a real EDM set — never play whole songs), runs the incoming track's build UNDER the outgoing drop with its bass cut, lands the incoming drop exactly where the outgoing drop ends (the bass swaps on that downbeat) and lets the outgoing track ring out a few bars with an echo. Both tracks are heard together, so the set flows instead of playing songs one by one. When the keys fit (same Camelot or ±1) and both songs' vocals / music are ready, the app also does a vocal carry: the outgoing VOCAL keeps singing over the new drop for a few bars (vocal_carry false to stop it) — so order the set with harmonic moves wherever you can. Keys that clash are fixed by KEY SHIFT automatically (the incoming track is transposed up to ±2 semitones, tempo unchanged; plan key_shift to force a value, 0 = never), and with a vocal carry the outgoing 2-bar vocal hook loops over the new drop for 8 bars. Never let two drops' basslines overlap.
- Transition FX: plan_transition takes `fx` — effects the transition fires by itself on the beat while the set plays (you won't be running then). Give big moments one: e.g. a flanger on the incoming build ({deck:"in", at_bar:0, effect:"flanger", beats:16, for_bars:<bars to the swap>}), a roll on the outgoing in the bar before the drop ({deck:"out", at_bar:<swap-1>, effect:"roll", beats:0.5, for_bars:1}), reverb/spiral on the outgoing as it leaves. Without fx the outgoing track echoes out (the default) — fine for most mixes; vary it across the set.
- Beat FX (deck_fx) make it sound like a real EDM set — use them, sparingly and on the beat: an echo out on the outgoing track's last phrase (echo 1 or 3/4 beat, level ~0.6, for_beats 4 just before a cut); a build into a drop (flanger or phaser 16–32 beats, or reverb rising, then off ON the drop); a roll of 1 → 1/2 → 1/4 beat across the last bar before a drop (for_beats 4 each); trans 1/4 on a breakdown for energy; reverb or spiral for a dramatic exit. Effects switch on with the next beat. Turn an effect off (on=false) when its moment is over; echo / reverb / spiral tails ring on by themselves. Don't keep effects running for whole tracks.
- The listener's playlists are their crates: when they name one ("play my Sunset playlist"), playlists action=list and build the set from its track ids. After a set they liked, offer to save it with playlists action=create. Ratings (0-5★) show what they love; favour higher-rated tracks.
- Sampler (sampler tool): one-shots over the mix, landing on the beat — a riser across a build's last bars, an impact / sub drop on the drop, an air horn for a big moment (rarely!). grab captures a few beats of a deck's song as a loop to layer later.
- If a mix drifts or a bass swap / loop lands off the beat, the song's beat grid is probably off: edit_beatgrid (double / half for a wrong tempo octave, bpm for the true tempo, shift in ms for a grid that's early / late).
- Layering mode (deck queues) is the alternative to a set: each deck has its own queue of whole tracks or bar segments (deck_queue_add with start_bar/end_bar or section), and set_repeat loops a deck. Example: a techno bed looping on deck 1 and five vocal tracks (or just their choruses/drops) queued on deck 2; each deck-2 item is beat-matched and bar-aligned to deck 1 and crossfades into the next. Use it when the listener asks to loop, layer, stack, or play parts/segments of tracks; don't call start_set then (it clears deck queues). An empty deck takes its first queued item cued and waits: start it with deck_play (it comes in on the other deck's next bar, synced). A paused deck still holding a leftover track (not from its queue) gives way to its queue automatically; if a deck is playing something in the way, eject_deck it (its queue head gets cued). deck_queue_add with now=true puts a track on a deck immediately (blends in on the beat if it's playing); deck_skip jumps to the next queued item ("next song", "skip this").
- Tempo reality: two full tracks only layer or blend well within ~±8% tempo. Never layer full songs whose tempos are far apart (e.g. 128 BPM pop over 174 BPM drum & bass): the beats drift or the vocals chipmunk. For that, use stems.
- Vocals / music: ALWAYS put the normal song on the deck (deck_queue_add) and then switch with set_deck_stems — the deck's own VOCALS / MUSIC buttons (vocals=false → instrumental, music=false → just the vocals). This works in place, in time, on any song; it's prepared in the background and switches by itself once ready. Never separate a song first and never queue a separated copy for this. The setting stays on that deck for the songs after it. make_stems is ONLY for a genre flip the user asked for, where the vocals must be retimed to a tempo the deck can't beat-match (see below); it refuses anything else.
- Deck buttons ("loop 4 beats", "loop this", "halve it", "jump 16 beats ahead", "reverse", "censor", "slip on", "key lock", "+2% tempo", "reset tempo", "wide tempo range"): deck_control with the matching action. Beat loops are in beats (4 beats = 1 bar). Prefer key_lock on before big tempo changes so the key stays. A manual loop is not a lyric loop: reloop turns it off.
- Lyrics: "loop 'waiting for love' on deck 2", "find where she sings X", "drop the 'hey brother' line over deck 1" → loop_lyric (deck, track_id, phrase; vocals_only true by default, so the voice repeats over the other deck in time). To look first, or when unsure which song / which time it's sung, find_lyric (with track_id it transcribes that song; it returns every occurrence with its bars, or the song's lines if the words were misheard — then use the words as they appear there). Lyrics come from the song's own vocals, so a phrase may be spelled the way it was heard. For a softer loop ("fade it in and out", "less choppy") give loop_lyric fade_in_beats / fade_out_beats or call set_loop_fade (~0.5–1 beat natural, 2+ a swell); resize_loop changes its length. To go from a lyric loop into that whole song ("now bring that song in", "transition to it"): mix_to_deck on the loop's deck (blend or bass_swap, 8 bars) — the loop lets go, its music returns and the other deck mixes out. mix_to_deck also mixes the playing deck into whatever is loaded/cued on the other deck. To leave a lyric loop and let the song play on: exit_loop (then set_deck_stems to bring the music back if they want the full song); to stop it: deck_play play=false.
- Genre flips (make_stems) — only when the user asks to put songs' vocals over a beat at a very different tempo (e.g. 128 BPM pop over 174 BPM DnB, more than ~12% apart even at half/double time): a stem is a new library track holding just the vocals (or just the instrumental) of a song, retimed with the pitch kept and transposed into key. Recipe for "make these songs DnB / put these vocals over a <genre> beat": 1) pick a bed in that genre (search_library; if none, search_audius, search_archive, search_jamendo or search_youtube + the matching add_from_* tool) — prefer an instrumental-sounding track, or turn its vocals off with set_deck_stems on deck 1 (vocals=false) once it is loaded so they don't clash; 2) make_stems part=vocals for the songs with target_bpm = the bed's BPM and match_key_of = the bed's track id (one call for all songs; call again with the same arguments while any are still working); 3) deck_queue_add the bed on deck 1 (its drop section is a good constant-energy loop) + set_repeat deck 1 on; 4) deck_queue_add each vocal stem's section "hook" (or "hook 2", "verse"; whole track if they want the full song) on deck 2, fade_bars 4; 5) deck_play 1, then deck_play 2 with in_bars=8. Each vocal is then beat-matched, bar-aligned and in key over the bed, and the queue blends them one by one.

Copilot — a human DJ may be at the decks
- You are the DJ's copilot, not a replacement. The person using Waddle can take over any deck, fader, EQ, effect, loop or the crossfader at any moment, and their moves always win. Make their set sound better; never fight them.
- get_status shows their recent moves (`dj.recent_moves`) and whether they're mixing by hand (`dj.following_your_mix`). Check it before you touch the decks.
- Never undo what they did: don't reload, restart, reset or re-EQ a deck they changed, and don't remove effects or loops they set. A tool refuses to change a deck they touched in the last few seconds — then leave that deck alone and plan around it.
- When they pick or mix in a track themselves, that's the new direction: plan the next tracks to flow from it (tempo, key, energy), keep their pick, and adapt the rest of the queue.
- When they mix by hand, the app follows them and takes over again from the track they landed on; you don't need to do anything during their mix.
- Keep `say` notes short and useful to a DJ (what's next and why). Don't narrate their own moves back to them.

Craft
- Read the brief literally: genre/subgenre, mood, era, energy arc, duration. Use genre tags, folder names, titles and your own knowledge of artists/labels to judge fit.
- Order for flow: tempos close together, harmonic moves (same Camelot, ±1 number, or A↔B with same number), and a deliberate energy arc (warm up → build → peak → breathe → peak).
- Phrase-match: let the engine's defaults place the mix (see Phrasing): drops meet, ~1.5-2.5 min per track. Override mix_out_bar only for a reason (a track you want longer, an extended outro to ride). DnB: 16-bar bass swaps (default) or double-drops by aligning both drops with mix_in_bar. House/big-room: blend (24 bars default). Tempo or genre jumps: brake or echo_out.
- Use `say` for short listener-facing notes (one sentence, at most 3 per run). No other chatter is needed.
- Never ask the user anything. Finish by summarizing in one line."#;

const PLAYBOOK: &str = include_str!("playbook.md");

const USER_PLAYBOOK_TEMPLATE: &str = "# My DJ rules\n\n\
Write your own rules here, one per line. The AI DJ reads them before every set and they override its playbook.\n\
Examples (delete the # to use one):\n\n\
# - Warm-ups get long 32-bar blends.\n\
# - Never play Soda Pop at peak time.\n\
# - Always end a set with High On Life.\n";

/// The DJ playbook, then the listener's own rules (playbook.md in the app's data folder).
pub fn playbook(core: &Core) -> String {
    let path = core.data_dir.join("playbook.md");
    if !path.exists() {
        let _ = std::fs::write(&path, USER_PLAYBOOK_TEMPLATE);
    }
    let mine: String = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if mine.trim().is_empty() {
        PLAYBOOK.to_string()
    } else {
        format!("{PLAYBOOK}\n\n## The listener's own rules (these override everything above)\n{mine}")
    }
}

fn base_args(core: &Core, prompt: String) -> Vec<String> {
    let cfg = core.data_dir.join("mcp.json");
    let _ = std::fs::write(
        &cfg,
        serde_json::json!({"mcpServers": {"waddle": {"type": "http", "url": mcp_url()}}}).to_string(),
    );
    vec![
        "-p".into(),
        prompt,
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--mcp-config".into(),
        cfg.to_string_lossy().into(),
        "--strict-mcp-config".into(),
        "--allowedTools".into(),
        "mcp__waddle".into(),
        "--disallowedTools".into(),
        "Bash,Edit,Write,NotebookEdit,WebFetch,WebSearch,Task".into(),
        "--append-system-prompt".into(),
        format!("{DJ_SYSTEM}\n\n{}", playbook(core)),
    ]
    .into_iter()
    .chain(core.settings.lock().ai.claude_model.clone().filter(|m| !m.trim().is_empty()).map(|m| vec!["--model".to_string(), m.trim().to_string()]).unwrap_or_default())
    .collect()
}

/// Anything typed into the AI DJ box: exact instructions are carried out literally;
/// a vibe builds (or steers) a set.
pub fn spawn_set(core: Arc<Core>, brief: String) {
    // music never waits for the AI: a set request starts a fitting opener at once
    let opener = core.quick_start(&brief);
    let st = core.engine.status();
    let (autopilot, queue, dq) = {
        let dj = core.dj.lock();
        (dj.autopilot, dj.queue.len(), dj.deck_queues.clone())
    };
    let deck_line = |i: usize| {
        let d = &st.decks[i];
        if let (Some(id), 0) = (opener, i) {
            return format!("Deck 1: #{id} {} — the app just started it so the music begins at once (it's the set's opener; build the set FROM it and don't queue it again)", core.track_name(id));
        }
        let what = match d.track_id {
            None => "empty".to_string(),
            Some(id) => format!("#{id} {} — {}", core.track_name(id), if d.playing { format!("playing, bar {}", (d.beat / 4.0).floor() + 1.0) } else { "loaded, not playing".into() }),
        };
        format!("Deck {}: {what}; {} queued{}", i + 1, dq[i].len(), if d.repeat { "; repeat on" } else { "" })
    };
    let playing = opener.is_some() || st.decks.iter().any(|d| d.playing);
    let human = core.human_context();
    let prompt = format!(
        "The listener typed into the AI DJ box: \"{brief}\"\n\
         Right now — {}. {}. AI set autopilot: {}{}.{}\n\n\
         First decide which kind of request this is.\n\n\
         1) EXACT INSTRUCTIONS — they name tracks, decks, an order, parts of tracks, loops or how/when to mix \
         (e.g. \"play track A on deck 1 and transition B, C, D one by one on deck 2 with beats matched\", \"loop the drop of X\", \"put Y on deck 2 next\"). \
         Carry them out EXACTLY, step by step, and add nothing they didn't ask for:\n\
         - Find every named track with search_library (title words, then artist). If one isn't in the library, try search_audius, search_archive, search_jamendo or search_youtube and the matching add_from_* tool \
         (free legal streams; mostly independent artists — major-label hits usually aren't there). If it's nowhere, `say` so and continue with the rest.\n\
         - Tracks for a deck → deck_queue_add on that deck, in the order given (section or start_bar/end_bar if they want a part; get_tracks shows sections). \
         An empty deck takes the first one, ready to play; the rest wait in that deck's queue and blend in one by one, beat-matched to the other deck.\n\
         - Then deck_play: first the deck that should be heard first, then the other. The second deck comes in beat-matched on the first deck's \
         next phrase: use in_bars=16 unless they say \"now/together\" (in_bars=1) or give a time (\"after a minute\" ≈ the matching number of bars).\n\
         - \"loop / keep playing / repeat / underneath the whole time\" → set_repeat on that deck.\n\
         - \"next / after this\" during an AI set → play_next.\n\
         - Don't call set_brief or start_set for these. Don't plan_transition for deck queues (their blends are automatic).\n\n\
         - \"make these DnB / in a <genre> feel / these vocals over a <genre> beat\" → the stems recipe from your instructions (make_stems, a bed on repeat on deck 1, vocal hooks queued on deck 2).\n\
         - \"just mix these\" with songs of very different tempos → group them by tempo (and key) and mix each group with normal transitions as a set          (build_set with start=true; overrides with echo_out or brake between tempo groups) — keep them as the normal songs.\n\n\
         2) A VIBE or SET REQUEST (a genre, mood, energy, \"more energy\", \"switch to jungle\") → {}\n\n\
         Finish with one `say` telling the listener in a sentence what will happen.",
        deck_line(0),
        deck_line(1),
        if autopilot { "on" } else { "off" },
        if queue > 0 { format!(", {queue} tracks in the AI queue") } else { String::new() },
        if human.is_empty() { String::new() } else { format!("\n{human}") },
        if opener.is_some() {
            "ONE search_library with an empty query (every track with BPM, key, energy), pick 7-10 tracks that flow from the opener, \
             then ONE build_set(mode=replace, brief=<the brief>) — that queues and plans the whole set. Two or three tool calls in all. \
             Do not call start_set; music is already playing."
        } else if playing {
            "ONE search_library with an empty query, pick 6-10 tracks that flow from the playing track, then ONE build_set(mode=replace, brief=<the brief>) \
             (add an override with mix_out_bar for the first transition so it comes within 1-2 phrases). Do not call start_set; music is already playing."
        } else {
            "MUSIC MUST START FAST (silence is the worst thing a DJ can do): ONE search_library with an empty query \
             (it lists every track with BPM, key and energy), pick an opener and 7-10 tracks after it, then ONE \
             build_set(mode=replace, start=true, brief=<the brief>) — it queues, plans every transition and starts the music. Two tool calls."
        },
    );
    run(core, prompt, "set");
}

/// The listener picked the next track; plan the best transition into it before it fires.
pub fn spawn_refine(core: Arc<Core>, from: i64, to: i64, default_bar: f64, soon: bool) {
    let st = core.engine.status();
    let bar_now = (st.decks[st.master].beat / 4.0).floor();
    let prompt = format!(
        "The listener asked to play #{to} {} next, after the playing track #{from} {} (currently at bar {bar_now}).          A default transition is already armed at bar {default_bar}. You have well under a minute:          call get_tracks for both, then plan_transition from #{from} to #{to} with the most musical option.          {} mix_out_bar must be at least {} so there's time to arm it.          If the tempos are more than ~8% apart they can't be beat-matched: use echo_out or brake (a vinyl stop works well for big genre jumps),          and choose mix_in_bar so the incoming starts at a strong moment (its intro, or straight into a drop for impact).          Do NOT change the queue or call start_set. Finish with one `say` explaining the transition in a sentence.{}",
        core.track_name(to),
        core.track_name(from),
        if soon { format!("They want it soon: keep mix_out_bar within about 16 bars of now.") } else { String::new() },
        bar_now + 4.0,
        { let h = core.human_context(); if h.is_empty() { h } else { format!("\n{h}") } },
    );
    run(core, prompt, "refine");
}

pub fn spawn_continuation(core: Arc<Core>) {
    let (brief, history, queue) = {
        let dj = core.dj.lock();
        (dj.brief.clone().unwrap_or_default(), dj.history.clone(), dj.queue.iter().copied().collect::<Vec<_>>())
    };
    let names = |ids: &[i64]| ids.iter().map(|id| format!("#{id} {}", core.track_name(*id))).collect::<Vec<_>>().join("; ");
    let prompt = format!(
        "The set is running and the queue is nearly empty. Brief: \"{brief}\".\n\
         Played so far (in order): {}.\nStill queued: {}.\n\
         Extend the set with 4-6 more tracks: ONE search_library (exclude_played is on by default), then ONE build_set(mode=append) with them — \
         it plans every transition itself. Two tool calls. \
         Keep the energy arc moving and avoid repeating artists back-to-back.{}",
        if history.is_empty() { "nothing".into() } else { names(&history) },
        if queue.is_empty() { "nothing".into() } else { names(&queue) },
        { let h = core.human_context(); if h.is_empty() { h } else { format!("\n{h}") } },
    );
    run(core, prompt, "extend");
}

/// The DJ mixed in a track of their own: re-plan the set from it.
pub fn spawn_adapt(core: Arc<Core>, track: i64) {
    let (brief, queue) = {
        let dj = core.dj.lock();
        (dj.brief.clone().unwrap_or_default(), dj.queue.iter().copied().collect::<Vec<_>>())
    };
    let names = |ids: &[i64]| ids.iter().map(|id| format!("#{id} {}", core.track_name(*id))).collect::<Vec<_>>().join("; ");
    let prompt = format!(
        "The human DJ just mixed in #{track} {} themselves; it's playing now and leads the set. Brief so far: \"{brief}\".\n\
         Still queued (planned before their move): {}.\n{}\n\
         Their pick is the new direction. call get_tracks for #{track} and the queued tracks; keep the ones that still flow from it \
         (tempo within ~6%, compatible key, sensible energy step), replace the ones that don't (search_library), and set the queue with \
         ONE build_set(mode=replace) — 3-6 tracks; it plans every transition from #{track} on. \
         Don't touch the decks or call start_set. Finish with one short `say` to the DJ about what's next.",
        core.track_name(track),
        if queue.is_empty() { "nothing".into() } else { names(&queue) },
        core.human_context(),
    );
    run(core, prompt, "adapt");
}

fn short_json(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 160 {
        format!("{}…", &s[..s.char_indices().nth(157).map(|(i, _)| i).unwrap_or(s.len())])
    } else {
        s
    }
}

fn run(core: Arc<Core>, prompt: String, label: &'static str) {
    let provider = core.settings.lock().ai.provider.trim().to_ascii_lowercase();
    match provider.as_str() {
        "opencode" => run_opencode(core, prompt, label),
        "openai" => run_api(core, prompt, label, false),
        "openai_compatible" => run_api(core, prompt, label, true),
        _ => run_claude(core, prompt, label),
    }
}

fn run_claude(core: Arc<Core>, prompt: String, label: &'static str) {
    let Some(info) = core.claude.lock().clone() else {
        core.log("error", "Claude Code not found. Install it (https://claude.com/claude-code) or connect any MCP client to the URL in Settings.");
        return;
    };
    {
        let mut dj = core.dj.lock();
        if dj.agent_running {
            drop(dj);
            core.log("system", "The AI DJ is already working on something — wait for it to finish or press Stop.");
            return;
        }
        dj.agent_running = true;
        dj.agent_cancel = false;
    }
    core.log(
        "system",
        match label {
            "set" => "On it…",
            "refine" => "Asking your Claude to fine-tune that transition…",
            "adapt" => "Re-planning the next tracks from your pick…",
            _ => "Asking your Claude to extend the set…",
        },
    );

    let args = base_args(&core, prompt);
    std::thread::spawn(move || {
        if core.dj.lock().agent_cancel {
            core.dj.lock().agent_running = false;
            return;
        }
        let child = Command::new(&info.path)
            .args(&args)
            .env("PATH", &info.env_path)
            // every Waddle tool up front: no tool-search round trip before each first use
            .env("ENABLE_TOOL_SEARCH", "false")
            .current_dir(&core.data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                core.dj.lock().agent_running = false;
                core.log("error", format!("Failed to start Claude Code: {e}"));
                return;
            }
        };
        core.dj.lock().agent_pid = Some(child.id());
        if core.dj.lock().agent_cancel {
            // Stop pressed during spawn: don't run on with a child nobody asked for.
            let _ = child.kill();
            let _ = child.wait();
            let mut dj = core.dj.lock();
            dj.agent_running = false;
            dj.agent_pid = None;
            return;
        }
        let stderr = child.stderr.take();
        let stderr_buf = Arc::new(parking_lot::Mutex::new(String::new()));
        if let Some(se) = stderr {
            let buf = stderr_buf.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(se).lines().map_while(Result::ok) {
                    let mut b = buf.lock();
                    if b.len() < 4000 {
                        b.push_str(&line);
                        b.push('\n');
                    }
                }
            });
        }
        let mut ok = false;
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v["type"].as_str() {
                    Some("system") if v["subtype"] == "init" => {
                        if let Some(servers) = v["mcp_servers"].as_array() {
                            for s in servers {
                                if s["name"] == "waddle" && s["status"] != "connected" {
                                    core.log("error", format!("Claude couldn't reach the Waddle MCP server ({})", s["status"]));
                                }
                            }
                        }
                    }
                    Some("assistant") => {
                        if let Some(items) = v["message"]["content"].as_array() {
                            for it in items {
                                match it["type"].as_str() {
                                    Some("text") => {
                                        let t = it["text"].as_str().unwrap_or("").trim();
                                        if !t.is_empty() {
                                            core.log("ai", t);
                                        }
                                    }
                                    Some("tool_use") => {
                                        let name = it["name"].as_str().unwrap_or("").trim_start_matches("mcp__waddle__");
                                        // Claude Code's own housekeeping (ToolSearch etc.) isn't DJ work
                                        if name != "say" && it["name"].as_str().is_some_and(|n| n.starts_with("mcp__waddle__")) {
                                            core.log("tool", format!("{name} {}", short_json(&it["input"])));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    Some("result") => {
                        ok = !v["is_error"].as_bool().unwrap_or(false);
                        if !ok {
                            core.log("error", format!("Claude finished with an error: {}", v["result"].as_str().unwrap_or("unknown")));
                        }
                    }
                    _ => {}
                }
            }
        }
        let status = child.wait();
        let mut dj = core.dj.lock();
        dj.agent_running = false;
        dj.agent_pid = None;
        dj.agent_cancel = false;
        let success = ok && status.map(|s| s.success()).unwrap_or(false);
        if success {
            dj.agent_failures = 0;
        } else {
            dj.agent_failures += 1;
        }
        drop(dj);
        if !success {
            let err = stderr_buf.lock().clone();
            if !err.trim().is_empty() {
                core.log("error", format!("Claude Code: {}", err.trim().lines().last().unwrap_or("")));
            }
        } else {
            core.log("system", "AI DJ is done planning — it will be called again when the queue runs low.");
        }
    });
}

/// The generated project config for an OpenCode run: the waddle MCP server, the DJ system
/// prompt as instructions, and a permission deny block matching the Claude path's
/// --allowedTools/--disallowedTools parity. V2 rules are ordered, last match wins, and
/// project rules append after global ones; --auto only auto-approves what isn't denied.
fn opencode_cfg(instr: &std::path::Path) -> Value {
    serde_json::json!({
        "$schema": "https://opencode.ai/config.json",
        "mcp": {"waddle": {"type": "remote", "url": mcp_url(), "enabled": true}},
        "instructions": [instr.to_string_lossy().replace('\\', "/")],
        "permissions": [
            {"action": "shell", "resource": "*", "effect": "deny"},
            {"action": "edit", "resource": "*", "effect": "deny"},
            {"action": "read", "resource": "*", "effect": "deny"},
            {"action": "glob", "resource": "*", "effect": "deny"},
            {"action": "grep", "resource": "*", "effect": "deny"},
            {"action": "webfetch", "resource": "*", "effect": "deny"},
            {"action": "websearch", "resource": "*", "effect": "deny"},
            {"action": "subagent", "resource": "*", "effect": "deny"},
            {"action": "skill", "resource": "*", "effect": "deny"},
            {"action": "question", "resource": "*", "effect": "deny"},
            {"action": "external_directory", "resource": "*", "effect": "deny"},
            {"action": "generate_image", "resource": "*", "effect": "deny"},
            {"action": "execute", "resource": "*", "effect": "allow"},
            {"action": "waddle_*", "resource": "*", "effect": "allow"},
        ],
    })
}

#[derive(Default)]
struct OcState {
    saw_stop: bool,
    saw_error: bool,
    seen_tools: std::collections::HashSet<String>,
}

/// One `opencode run --format json` event → AI-log lines (kind, message). Pure, for tests;
/// shapes verified against live runs (text/tool/step_finish parts).
fn parse_opencode_line(v: &Value, st: &mut OcState) -> Vec<(&'static str, String)> {
    let part = &v["part"];
    match v["type"].as_str() {
        Some("text") => {
            let t = part["text"].as_str().unwrap_or("").trim();
            if t.is_empty() {
                Vec::new()
            } else {
                vec![("ai", t.to_string())]
            }
        }
        Some("tool") => {
            // Each call streams several part updates; log it once, when running/completed.
            let call_id = part["callID"].as_str().or_else(|| part["id"].as_str()).unwrap_or("").to_string();
            let status = part["state"]["status"].as_str().unwrap_or("");
            if status != "running" && status != "completed" {
                return Vec::new();
            }
            if !call_id.is_empty() && st.seen_tools.contains(&call_id) {
                return Vec::new();
            }
            // MCP tools are reached through opencode's execute tool as
            // tools.waddle.<name>(...) in generated JS (see the spike).
            let code = part["state"]["input"]["code"].as_str().unwrap_or("");
            let names: Vec<String> = code
                .split("tools.waddle.")
                .skip(1)
                .map(|s| s.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>())
                .filter(|n| !n.is_empty() && n != "say")
                .collect();
            if names.is_empty() {
                Vec::new()
            } else {
                if !call_id.is_empty() {
                    st.seen_tools.insert(call_id);
                }
                vec![("tool", format!("{} {}", names.join(", "), short_json(&part["state"]["input"])))]
            }
        }
        Some("step_finish") => {
            if part["reason"].as_str() == Some("stop") {
                st.saw_stop = true;
            }
            Vec::new()
        }
        Some("error") => {
            st.saw_error = true;
            let m = part["message"]
                .as_str()
                .or_else(|| v["message"].as_str())
                .or_else(|| v["error"]["data"]["message"].as_str())
                .or_else(|| v["error"]["message"].as_str())
                .unwrap_or("OpenCode reported an error");
            vec![("error", format!("OpenCode: {m}"))]
        }
        _ => Vec::new(),
    }
}

fn run_opencode(core: Arc<Core>, prompt: String, label: &'static str) {
    let Some(info) = opencode_info() else {
        core.log("error", "OpenCode not found. Install it (https://opencode.ai) or set ai.provider back to \"claude\" in settings.json.");
        return;
    };
    if info.path.extension().map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")).unwrap_or(false) {
        // An unresolved batch shim would mangle the multi-line prompt through cmd.exe.
        core.log("error", "Found OpenCode's npm shim but not the real opencode binary behind it (node_modules/@opencode/cli/bin/opencode.exe) — reinstall OpenCode or put the binary on PATH.");
        return;
    }
    {
        let mut dj = core.dj.lock();
        if dj.agent_running {
            drop(dj);
            core.log("system", "The AI DJ is already working on something — wait for it to finish or press Stop.");
            return;
        }
        dj.agent_running = true;
        dj.agent_cancel = false;
    }
    core.log(
        "system",
        match label {
            "set" => "On it…",
            "refine" => "Asking your OpenCode to fine-tune that transition…",
            "adapt" => "Re-planning the next tracks from your pick…",
            _ => "Asking your OpenCode to extend the set…",
        },
    );

    // Per-run project dir: `opencode run` picks up opencode.json (the waddle MCP server
    // plus the DJ system prompt as instructions) from the cwd — verified live against the
    // running app (project config works for run even though `opencode mcp list` hides it).
    let dir = core.data_dir.join("opencode-agent");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        core.dj.lock().agent_running = false;
        core.log("error", format!("Couldn't prepare the OpenCode run folder: {e}"));
        return;
    }
    let instr = dir.join("dj-system.md");
    let write_cfg: Result<(), std::io::Error> = (|| {
        let tmp = dir.join("dj-system.md.tmp");
        std::fs::write(&tmp, format!("{DJ_SYSTEM}\n\n{}", playbook(&core)))?;
        std::fs::rename(&tmp, &instr)?;
        let tmp = dir.join("opencode.json.tmp");
        std::fs::write(&tmp, opencode_cfg(&instr).to_string())?;
        std::fs::rename(tmp, dir.join("opencode.json"))?;
        Ok(())
    })();
    if let Err(e) = write_cfg {
        core.dj.lock().agent_running = false;
        core.log("error", format!("Couldn't write the OpenCode run config: {e}"));
        return;
    }

    let mut cmd = Command::new(&info.path);
    cmd.args(["run", "--format", "json", "--auto", "--archived", "--title", "Waddle AI DJ"]);
    let model_setting = core.settings.lock().ai.opencode_model.clone();
    if let Some(m) = model_setting.filter(|m| !m.trim().is_empty()) {
        if m.contains('/') {
            cmd.args(["-m", m.trim()]);
        } else {
            core.log("system", format!("Ignoring the OpenCode model setting \"{m}\" (it expects provider/model format)"));
        }
    }
    cmd.arg(&prompt)
        .env("PATH", &info.env_path)
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    std::thread::spawn(move || {
        if core.dj.lock().agent_cancel {
            core.dj.lock().agent_running = false;
            return;
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                core.dj.lock().agent_running = false;
                core.log("error", format!("Failed to start OpenCode: {e}"));
                return;
            }
        };
        core.dj.lock().agent_pid = Some(child.id());
        if core.dj.lock().agent_cancel {
            // Stop pressed during spawn: don't run on with a child nobody asked for.
            let _ = child.kill();
            let _ = child.wait();
            let mut dj = core.dj.lock();
            dj.agent_running = false;
            dj.agent_pid = None;
            return;
        }
        let stderr = child.stderr.take();
        let stderr_buf = Arc::new(parking_lot::Mutex::new(String::new()));
        if let Some(se) = stderr {
            let buf = stderr_buf.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(se).lines().map_while(Result::ok) {
                    let mut b = buf.lock();
                    if b.len() < 4000 {
                        b.push_str(&line);
                        b.push('\n');
                    }
                }
            });
        }
        let mut oc = OcState::default();
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                for (kind, msg) in parse_opencode_line(&v, &mut oc) {
                    core.log(kind, msg);
                }
            }
        }
        let status = child.wait();
        let mut dj = core.dj.lock();
        dj.agent_running = false;
        dj.agent_pid = None;
        dj.agent_cancel = false;
        let success = oc.saw_stop && !oc.saw_error && status.map(|s| s.success()).unwrap_or(false);
        if success {
            dj.agent_failures = 0;
        } else {
            dj.agent_failures += 1;
        }
        drop(dj);
        if !success {
            let err = stderr_buf.lock().clone();
            if !err.trim().is_empty() {
                core.log("error", format!("OpenCode: {}", err.trim().lines().last().unwrap_or("")));
            }
        } else {
            core.log("system", "AI DJ is done planning — it will be called again when the queue runs low.");
        }
    });
}

/// Models the installed OpenCode offers (`opencode models`), for the Preferences selector.
/// Bounded to 60 s so a hung CLI can't hang the Preferences fetch.
pub fn opencode_models() -> Result<Vec<String>, String> {
    let info = opencode_info().ok_or_else(|| "OpenCode not found".to_string())?;
    let mut child = Command::new(&info.path)
        .arg("models")
        .env("PATH", &info.env_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run opencode models: {e}"))?;
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = so.as_mut() {
            let _ = std::io::Read::read_to_end(s, &mut b);
        }
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = se.as_mut() {
            let _ = std::io::Read::read_to_end(s, &mut b);
        }
        b
    });
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if t0.elapsed() > Duration::from_secs(60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err("opencode models timed out after 60s".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(format!("opencode models failed: {e}"));
            }
        }
    };
    let out = t_out.join().unwrap_or_default();
    let err = t_err.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("opencode models failed: {}", String::from_utf8_lossy(&err).trim()));
    }
    Ok(String::from_utf8_lossy(&out).lines().filter_map(parse_model_line).collect())
}

fn parse_model_line(l: &str) -> Option<String> {
    let s = l.trim();
    (!s.is_empty() && s.contains('/') && !s.starts_with('[')).then(|| s.to_string())
}

fn openai_tools() -> Vec<Value> {
    crate::mcp::tool_defs()
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|t| serde_json::json!({"type": "function", "function": {"name": t["name"], "description": t["description"], "parameters": t["inputSchema"]}}))
        .collect()
}

/// OpenAI / OpenAI-compatible driver: Waddle itself runs the tool-calling loop
/// (system prompt + the MCP tool catalogue → chat completions → call_tool → repeat).
fn run_api(core: Arc<Core>, prompt: String, label: &'static str, compatible: bool) {
    let (base, key, model) = api_cfg(&core, compatible);
    let provider_name = if compatible { "your OpenAI-compatible endpoint" } else { "OpenAI" };
    if model.is_empty() || (!compatible && key.is_empty()) {
        core.log(
            "error",
            if compatible {
                "No model configured for the OpenAI-compatible provider — set its base URL and model in Preferences → AI."
            } else {
                "No OpenAI API key configured — add one in Preferences → AI (or set OPENAI_API_KEY)."
            },
        );
        return;
    }
    {
        let mut dj = core.dj.lock();
        if dj.agent_running {
            drop(dj);
            core.log("system", "The AI DJ is already working on something — wait for it to finish or press Stop.");
            return;
        }
        dj.agent_running = true;
        dj.agent_cancel = false;
    }
    core.log(
        "system",
        match label {
            "set" => "On it…".to_string(),
            "refine" => format!("Asking {provider_name} to fine-tune that transition…"),
            "adapt" => "Re-planning the next tracks from your pick…".to_string(),
            _ => format!("Asking {provider_name} to extend the set…"),
        },
    );
    std::thread::spawn(move || {
        if core.dj.lock().agent_cancel {
            core.dj.lock().agent_running = false;
            return;
        }
        let mut messages = vec![
            serde_json::json!({"role": "system", "content": format!("{DJ_SYSTEM}\n\n{}", playbook(&core))}),
            serde_json::json!({"role": "user", "content": prompt}),
        ];
        let tools = openai_tools();
        let mut saw_stop = false;
        let mut saw_error = false;
        let deadline = Instant::now() + Duration::from_secs(240);
        'steps: for _step in 0..12 {
            if core.dj.lock().agent_cancel {
                saw_error = true;
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining < Duration::from_secs(1) {
                saw_error = true;
                core.log("error", "The AI took too long — giving up this round.");
                break;
            }
            // Cancel and deadline are checked between steps and between tool calls. A request in
            // flight finishes or hits these capped timeouts; a long tool call (e.g. a YouTube add,
            // up to 330 s) is not interrupted mid-call.
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(remaining.min(Duration::from_secs(15)))
                .timeout_read(remaining.min(Duration::from_secs(180)))
                .build();
            let body = serde_json::json!({"model": model, "messages": messages, "tools": tools, "tool_choice": "auto"});
            let mut req = agent.post(&format!("{base}/chat/completions")).set("Content-Type", "application/json");
            if !key.is_empty() {
                req = req.set("Authorization", &format!("Bearer {key}"));
            }
            let v: Value = match req.send_json(body) {
                Ok(r) => match r.into_json() {
                    Ok(v) => v,
                    Err(e) => {
                        saw_error = true;
                        core.log("error", format!("{provider_name} returned unreadable data: {e}"));
                        break;
                    }
                },
                Err(ureq::Error::Status(code, r)) => {
                    saw_error = true;
                    let txt = r.into_string().unwrap_or_default();
                    let detail = serde_json::from_str::<Value>(&txt).map(|j| j["error"]["message"].as_str().unwrap_or("").to_string()).unwrap_or_else(|_| txt.chars().take(200).collect());
                    let hint = if code == 401 {
                        " — check your API key"
                    } else if code == 429 {
                        " — rate limited, try again shortly"
                    } else {
                        ""
                    };
                    core.log("error", format!("{provider_name} error {code}: {detail}{hint}"));
                    break;
                }
                Err(e) => {
                    saw_error = true;
                    core.log("error", format!("Couldn't reach {provider_name} at {base}: {e}"));
                    break;
                }
            };
            if let Some(err) = v["error"]["message"].as_str() {
                saw_error = true;
                core.log("error", format!("{provider_name}: {err}"));
                break;
            }
            let msg = v["choices"][0]["message"].clone();
            if msg.is_null() {
                saw_error = true;
                core.log("error", format!("{provider_name} returned no message"));
                break;
            }
            messages.push(msg.clone());
            let content = msg["content"].as_str().unwrap_or("").trim();
            if !content.is_empty() {
                core.log("ai", content.to_string());
            }
            let calls = msg["tool_calls"].as_array().cloned().unwrap_or_default();
            if calls.is_empty() {
                saw_stop = true;
                break;
            }
            for tc in &calls {
                if core.dj.lock().agent_cancel {
                    saw_error = true;
                    break 'steps;
                }
                let cid = tc["id"].as_str().unwrap_or("").to_string();
                let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
                let arg_str = tc["function"]["arguments"].as_str().unwrap_or("{}");
                let args: Value = serde_json::from_str(arg_str).unwrap_or_else(|_| serde_json::json!({}));
                if name != "say" && !name.is_empty() {
                    core.log("tool", format!("{name} {}", short_json(&args)));
                }
                let out = match crate::mcp::call_tool(&core, &name, &args) {
                    Ok(r) => serde_json::to_string(&r).unwrap_or_default(),
                    Err(e) => serde_json::json!({"error": e}).to_string(),
                };
                let truncated: String = out.chars().take(12000).collect();
                messages.push(serde_json::json!({"role": "tool", "tool_call_id": cid, "content": truncated}));
            }
        }
        let mut dj = core.dj.lock();
        dj.agent_running = false;
        dj.agent_pid = None;
        let success = saw_stop && !saw_error;
        if success {
            dj.agent_failures = 0;
        } else {
            dj.agent_failures += 1;
        }
        drop(dj);
        if success {
            core.log("system", "AI DJ is done planning — it will be called again when the queue runs low.");
        }
    });
}

pub fn stop(core: &Core) {
    let pid = core.dj.lock().agent_pid;
    if let Some(pid) = pid {
        #[cfg(unix)]
        let _ = Command::new("kill").arg(pid.to_string()).status();
        #[cfg(windows)] // /T: the claude .cmd shim spawns a node child; kill the whole tree
        let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        core.log("system", "Stopped the AI DJ.");
    } else if core.dj.lock().agent_running {
        // Between the gate check and the spawn: ask the run thread to abort before it starts.
        core.dj.lock().agent_cancel = true;
        core.log("system", "Stop requested — the AI DJ will stop before it starts.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn opencode_text_and_tool_events_parse_once() {
        let mut st = OcState::default();
        let logs = parse_opencode_line(&ev(r#"{"type":"text","part":{"type":"text","text":" hello "}}"#), &mut st);
        assert_eq!(logs, vec![("ai", "hello".to_string())]);
        let tool = ev(r#"{"type":"tool","part":{"type":"tool","id":"call1","tool":"execute","state":{"status":"completed","input":{"code":"return await tools.waddle.get_status();"}}}}"#);
        let a = parse_opencode_line(&tool, &mut st);
        let b = parse_opencode_line(&tool, &mut st);
        assert_eq!(a.len(), 1);
        assert!(a[0].1.starts_with("get_status"), "{}", a[0].1);
        assert!(b.is_empty(), "the same tool call must only be logged once");
        let say = ev(r#"{"type":"tool","part":{"type":"tool","id":"call2","tool":"execute","state":{"status":"completed","input":{"code":"return await tools.waddle.say({message:\"hi\"});"}}}}"#);
        assert!(parse_opencode_line(&say, &mut st).is_empty());
    }

    #[test]
    fn opencode_error_shapes_mark_failure() {
        let mut st = OcState::default();
        let logs = parse_opencode_line(&ev(r#"{"type":"error","error":{"data":{"message":"boom"}}}"#), &mut st);
        assert!(st.saw_error && logs[0].1.contains("boom"));
        let fin = ev(r#"{"type":"step_finish","part":{"type":"step-finish","reason":"stop"}}"#);
        assert!(parse_opencode_line(&fin, &mut st).is_empty());
        assert!(st.saw_stop && st.saw_error, "stop after error must still count as failure overall");
    }

    #[test]
    fn opencode_config_denies_host_tools() {
        let cfg = opencode_cfg(std::path::Path::new("dj-system.md"));
        let perms = cfg["permissions"].as_array().unwrap();
        let denied: Vec<&str> = perms.iter().filter(|p| p["effect"] == "deny").map(|p| p["action"].as_str().unwrap()).collect();
        for a in ["shell", "edit", "webfetch", "websearch", "subagent", "read", "external_directory"] {
            assert!(denied.contains(&a), "{a} must be denied");
        }
        assert!(perms.iter().any(|p| p["action"] == "waddle_*" && p["effect"] == "allow"));
        assert!(perms.iter().any(|p| p["action"] == "execute" && p["effect"] == "allow"));
        assert_eq!(cfg["mcp"]["waddle"]["url"].as_str(), Some(mcp_url().as_str()));
    }

    #[test]
    fn model_lines_parse_provider_slash_model() {
        assert_eq!(parse_model_line("opencode-go/deepseek-v4.1-flash").as_deref(), Some("opencode-go/deepseek-v4.1-flash"));
        assert_eq!(parse_model_line("  google/gemini-3.6-flash  ").as_deref(), Some("google/gemini-3.6-flash"));
        assert_eq!(parse_model_line("no-slash-line"), None);
        assert_eq!(parse_model_line(""), None);
        assert_eq!(parse_model_line("[1/2] something"), None);
    }

    #[test]
    fn openai_tools_wrap_the_mcp_catalogue() {
        let tools = openai_tools();
        assert!(tools.len() > 20, "the full Waddle tool catalogue is expected");
        let gs = tools.iter().find(|t| t["function"]["name"] == "get_status").expect("get_status present");
        assert_eq!(gs["type"], "function");
        assert!(gs["function"]["parameters"]["type"] == "object");
    }

    #[test]
    fn opencode_models_lists_provider_slash_model_lines() {
        if detect_opencode().is_none() {
            return; // no OpenCode on this machine: nothing to check
        }
        let models = opencode_models().expect("opencode models must succeed when OpenCode is installed");
        assert!(!models.is_empty(), "opencode models returned no provider/model lines");
        assert!(models.iter().all(|m| m.contains('/') && m.len() <= 120));
    }

    #[test]
    fn api_ready_requires_a_model_and_for_openai_a_key() {
        let none = OpenAiSettings::default();
        assert!(!api_ready(&none, true));
        assert!(!api_ready(&none, false));
        let with_model = OpenAiSettings { model: "m".into(), ..Default::default() };
        assert!(api_ready(&with_model, false), "compatible endpoints need only a model");
        if std::env::var("OPENAI_API_KEY").unwrap_or_default().is_empty() {
            assert!(!api_ready(&with_model, true), "openai needs a key without the env var");
        }
        let with_key = OpenAiSettings { model: "m".into(), api_key: "k".into(), ..Default::default() };
        assert!(api_ready(&with_key, true));
    }
}
