//! Runs the user's own Claude Code headless (`claude -p`) with the Waddle MCP
//! server attached, and streams its thinking/tool calls into the AI DJ log.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde_json::Value;

use crate::core::{mcp_url, Core};

#[derive(Clone, Debug)]
pub struct ClaudeInfo {
    pub path: PathBuf,
    pub env_path: String,
}

/// GUI apps on macOS don't inherit the shell PATH, so ask a login+interactive shell.
/// Windows GUI apps do inherit PATH, so `where claude` is enough there.
pub fn detect_claude() -> Option<ClaudeInfo> {
    #[cfg(windows)]
    {
        let env_path = std::env::var("PATH").unwrap_or_default();
        // First `where` hit that Windows can actually launch: npm shims list the
        // extensionless launcher first, and CreateProcess cannot run it.
        if let Ok(out) = Command::new("where").arg("claude").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = s.lines().map(str::trim).filter(|p| !p.is_empty()).collect();
                let hit = lines
                    .iter()
                    .find(|p| {
                        let l = p.to_ascii_lowercase();
                        l.ends_with(".exe") || l.ends_with(".cmd") || l.ends_with(".bat")
                    })
                    .or_else(|| lines.first());
                if let Some(p) = hit {
                    return Some(ClaudeInfo { path: PathBuf::from(p), env_path });
                }
            }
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
- Genre flips (make_stems) — only when the user asks to put songs' vocals over a beat at a very different tempo (e.g. 128 BPM pop over 174 BPM DnB, more than ~12% apart even at half/double time): a stem is a new library track holding just the vocals (or just the instrumental) of a song, retimed with the pitch kept and transposed into key. Recipe for "make these songs DnB / put these vocals over a <genre> beat": 1) pick a bed in that genre (search_library; if none, search_audius + add_from_audius) — prefer an instrumental-sounding track, or turn its vocals off with set_deck_stems on deck 1 (vocals=false) once it is loaded so they don't clash; 2) make_stems part=vocals for the songs with target_bpm = the bed's BPM and match_key_of = the bed's track id (one call for all songs; call again with the same arguments while any are still working); 3) deck_queue_add the bed on deck 1 (its drop section is a good constant-energy loop) + set_repeat deck 1 on; 4) deck_queue_add each vocal stem's section "hook" (or "hook 2", "verse"; whole track if they want the full song) on deck 2, fade_bars 4; 5) deck_play 1, then deck_play 2 with in_bars=8. Each vocal is then beat-matched, bar-aligned and in key over the bed, and the queue blends them one by one.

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
    .chain(core.settings.lock().ai.model.clone().filter(|m| !m.trim().is_empty()).map(|m| vec!["--model".to_string(), m.trim().to_string()]).unwrap_or_default())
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
         - Find every named track with search_library (title words, then artist). If one isn't in the library, try search_audius and add_from_audius \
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

pub fn stop(core: &Core) {
    let pid = core.dj.lock().agent_pid;
    if let Some(pid) = pid {
        let _ = Command::new("kill").arg(pid.to_string()).status();
        core.log("system", "Stopped the AI DJ.");
    }
}
