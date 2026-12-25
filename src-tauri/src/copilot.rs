//! The AI as the DJ's copilot. A human can take the decks at any moment, and their moves
//! always win: the autopilot never fires a mix into a deck they started, follows a mix
//! they do by hand and takes over again from where they left it, backs off when they stop
//! or redirect a mix, and the AI's own tools leave alone a deck the DJ is working on.
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};

use crate::automix;
use crate::core::Core;
use crate::engine::{Cmd, EngineStatus};
use crate::library::Track;

/// The notes of a quick transition's plan.
const QUICK: &str = "quick transition";

/// How long a deck counts as "the DJ is working on it" after they touch it.
pub const BUSY: Duration = Duration::from_secs(20);

/// The DJ is mixing a deck in by hand; the autopilot waits and follows.
pub struct Follow {
    pub deck: usize,
    pub track: Option<i64>,
    /// Since when the outgoing deck has been silent (the DJ's mix is done after a moment).
    pub quiet: Option<Instant>,
}

#[derive(Default)]
pub struct Copilot {
    /// When the DJ last touched each deck / anything.
    pub touched: [Option<Instant>; 2],
    pub any: Option<Instant>,
    /// Their recent moves, for the AI.
    pub recent: VecDeque<(Instant, String)>,
    pub follow: Option<Follow>,
    /// The next mix may not start before this bar of the playing track (the DJ moved things).
    pub min_out_bar: Option<f64>,
    pub aborted_seen: u64,
    /// Mixes into a track the DJ called off.
    pub aborts: HashMap<i64, u32>,
    /// The engine transition a quick transition armed by hand (pressing again = mix now).
    pub quick: Option<u64>,
}

/// What a quick request ("more energy", "bring it down", …) asks for.
#[derive(Clone, Copy, PartialEq)]
pub enum Nudge {
    MoreEnergy,
    LessEnergy,
    Surprise,
}

impl Core {
    /// A move by the human DJ (UI or controller). `deck` None = a global control.
    pub fn human(&self, deck: Option<usize>, what: &str) {
        let now = Instant::now();
        let mut dj = self.dj.lock();
        let cp = &mut dj.copilot;
        if let Some(d) = deck {
            cp.touched[d.min(1)] = Some(now);
        }
        cp.any = Some(now);
        let text = match deck {
            Some(d) => format!("deck {}: {what}", d.min(1) + 1),
            None => what.to_string(),
        };
        // a fader drag is one move, not hundreds
        let same = cp.recent.back().map(|(t, s)| *s == text && t.elapsed() < Duration::from_secs(5)).unwrap_or(false);
        if same {
            cp.recent.back_mut().unwrap().0 = now;
        } else {
            cp.recent.push_back((now, text));
            while cp.recent.len() > 12 {
                cp.recent.pop_front();
            }
        }
    }

    /// The DJ moved a deck's playhead (seek, hot cue, beat jump…). If that deck is about to
    /// be mixed out, the planned mix point may now be behind it or just ahead: push the mix
    /// to a phrase at least 8 bars from here instead of firing it at once.
    pub fn human_seek(&self, deck: usize, what: &str) {
        self.human(Some(deck), what);
        let st = self.engine.status();
        let mut dj = self.dj.lock();
        if !dj.autopilot || dj.armed.as_ref().map(|a| a.from_deck != deck).unwrap_or(true) {
            return;
        }
        let bar = (st.decks[deck].beat / 4.0).floor();
        let min = ((bar + 8.0) / 8.0).ceil() * 8.0;
        // the planned point is still comfortably ahead: nothing to change
        let planned = dj.armed.as_ref().map(|a| a.resolved.mix_out_bar).unwrap_or(0.0);
        if planned >= bar + 4.0 {
            return;
        }
        if dj.copilot.min_out_bar != Some(min) {
            dj.copilot.min_out_bar = Some(min);
            dj.rearm = true;
        }
    }

    /// The DJ ejected a deck. If it held the autopilot's next track, they don't want it:
    /// drop it from the set (the autopilot loads the one after).
    pub fn human_eject(&self, deck: usize) {
        self.human(Some(deck), "ejected the track");
        let st = self.engine.status();
        let d = &st.decks[deck.min(1)];
        let dropped = {
            let mut dj = self.dj.lock();
            match (dj.autopilot, d.track_id, dj.queue.front().copied()) {
                (true, Some(id), Some(front)) if id == front && !d.playing && deck != st.master => {
                    dj.queue.pop_front();
                    if dj.armed.as_ref().map(|a| a.to == id).unwrap_or(false) {
                        self.engine.send(Cmd::CancelTransition);
                        dj.armed = None;
                    }
                    Some(id)
                }
                _ => None,
            }
        };
        self.deck_eject(deck);
        if let Some(id) = dropped {
            self.log("dj", format!("Took {} out of the set — lining up something else", self.track_name(id)));
        }
    }

    /// Seconds since the DJ touched this deck, if within `BUSY`.
    pub fn human_busy(&self, deck: usize) -> Option<u64> {
        self.dj.lock().copilot.touched[deck.min(1)].filter(|t| t.elapsed() < BUSY).map(|t| t.elapsed().as_secs())
    }

    /// The DJ's recent moves, newest last ("12 s ago: deck 2: play"), within `within`.
    pub fn human_moves(&self, within: Duration) -> Vec<String> {
        self.dj
            .lock()
            .copilot
            .recent
            .iter()
            .filter(|(t, _)| t.elapsed() < within)
            .map(|(t, s)| format!("{} s ago: {s}", t.elapsed().as_secs()))
            .collect()
    }

    /// For the AI's prompts: what the DJ has been doing, if anything.
    pub fn human_context(&self) -> String {
        let moves = self.human_moves(Duration::from_secs(300));
        let following = self.dj.lock().copilot.follow.as_ref().and_then(|f| f.track).map(|id| self.track_name(id));
        let mut s = String::new();
        if let Some(name) = following {
            s.push_str(&format!("The DJ is mixing {name} in by hand right now — the autopilot is following them. "));
        }
        if !moves.is_empty() {
            s.push_str(&format!("The DJ's own recent moves (newest last): {}. ", moves.join("; ")));
        }
        if !s.is_empty() {
            s.push_str("Work with these: build from what they chose and never undo it.");
        }
        s
    }

    /// Copilot part of the director tick (autopilot on). Returns true while the DJ is
    /// mixing by hand: the director then doesn't load or arm anything.
    pub(crate) fn copilot_tick(self: &Arc<Self>, st: &EngineStatus) -> bool {
        let m = st.master;
        let o = 1 - m;
        let running = st.transition.as_ref().map(|t| t.state == "running").unwrap_or(false);

        // 1. the DJ stopped the incoming track mid-mix: the engine called the mix off
        let aborted = {
            let mut dj = self.dj.lock();
            if st.last_aborted_transition > dj.copilot.aborted_seen {
                dj.copilot.aborted_seen = st.last_aborted_transition;
                match dj.armed.take() {
                    Some(a) if a.id == st.last_aborted_transition => {
                        let n = {
                            let c = dj.copilot.aborts.entry(a.to).or_insert(0);
                            *c += 1;
                            *c
                        };
                        let bar = (st.decks[m].beat / 4.0).floor();
                        if n >= 2 {
                            dj.queue.retain(|x| *x != a.to);
                        } else {
                            dj.copilot.min_out_bar = Some(((bar + 16.0) / 8.0).ceil() * 8.0);
                        }
                        Some((a.to, n))
                    }
                    other => {
                        dj.armed = other;
                        None
                    }
                }
            } else {
                None
            }
        };
        if let Some((to, n)) = aborted {
            let cur = st.decks[m].track_id.map(|id| self.track_name(id)).unwrap_or_default();
            self.log(
                "dj",
                if n >= 2 {
                    format!("You stopped {} again — dropping it from the set", self.track_name(to))
                } else {
                    format!("Mix called off — staying on {cur}; I'll try {} again later in the track", self.track_name(to))
                },
            );
        }

        // 2. the DJ started the other deck themselves: stand down and follow
        let od = &st.decks[o];
        let human_mix = !running && (od.playing || od.starting) && od.track_id.is_some() && od.track_id != st.decks[m].track_id;
        let start_follow = {
            let mut dj = self.dj.lock();
            if dj.copilot.follow.is_none() && human_mix && dj.deck_now[o].is_none() {
                if dj.armed.take().is_some() {
                    self.engine.send(Cmd::CancelTransition);
                }
                dj.copilot.follow = Some(Follow { deck: o, track: od.track_id, quiet: None });
                true
            } else {
                false
            }
        };
        if start_follow && st.decks[m].playing {
            let name = self.track_name(od.track_id.unwrap_or_default());
            let by_dj = self.human_busy(o).is_some();
            self.log("dj", if by_dj { format!("You're mixing in {name} — I'll follow your lead") } else { format!("{name} came in by hand — following") });
        }

        // 3. follow the DJ's mix until the old deck has gone quiet, then take over from there
        let (deck, track, quiet) = {
            let dj = self.dj.lock();
            match &dj.copilot.follow {
                Some(f) => (f.deck, f.track, f.quiet),
                None => return false,
            }
        };
        let fd = &st.decks[deck];
        let old = 1 - deck;
        let od = &st.decks[old];
        if !fd.playing && !fd.starting {
            // they pulled it back out: carry on as before
            self.dj.lock().copilot.follow = None;
            if od.playing {
                self.log("dj", format!("OK — staying on {}", od.track_id.map(|id| self.track_name(id)).unwrap_or_default()));
            }
            return false;
        }
        let xf_off = if old == 0 { st.crossfader > 0.95 } else { st.crossfader < -0.95 };
        let silent = !od.playing || od.volume < 0.05 || xf_off;
        if !silent {
            self.dj.lock().copilot.follow.as_mut().map(|f| f.quiet = None);
            return true;
        }
        let since = quiet.unwrap_or_else(Instant::now);
        if quiet.is_none() {
            self.dj.lock().copilot.follow.as_mut().map(|f| f.quiet = Some(since));
        }
        if since.elapsed() < Duration::from_millis(2500) {
            return true;
        }
        // their mix is done: the new deck leads; the old one is free for the next track
        self.engine.send(Cmd::SetMaster(deck));
        if od.playing {
            self.engine.send(Cmd::Pause(old));
        }
        if xf_off {
            // the next mix comes in on the old deck: it has to be audible (centre is full
            // volume for both, so the playing deck doesn't change)
            self.engine.send(Cmd::SetCrossfader(0.0));
        }
        let name = track.map(|id| self.track_name(id)).unwrap_or_default();
        {
            let mut dj = self.dj.lock();
            dj.copilot.follow = None;
            dj.copilot.min_out_bar = None;
            if let Some(id) = track {
                dj.queue.retain(|x| *x != id);
                if dj.history.last() != Some(&id) {
                    dj.played(id);
                }
            }
        }
        self.log("dj", format!("Now playing {name} — your mix. I'll line up the next one from here"));
        if let Some(id) = track {
            self.adapt_to_human_pick(id);
        }
        true
    }

    /// The DJ chose a track themselves: the queued plan was made for another one. Let the AI
    /// re-plan from it (their pick says where they want the set to go); without the AI, make
    /// sure at least the next track still mixes from it.
    fn adapt_to_human_pick(self: &Arc<Self>, id: i64) {
        let agent_free = crate::agent::available(self) && !self.dj.lock().agent_running && self.settings.lock().ai.auto_extend;
        if agent_free {
            crate::agent::spawn_adapt(self.clone(), id);
            return;
        }
        let Some(cur) = self.lib.track(id) else { return };
        let front = self.dj.lock().queue.front().copied();
        let fits = front.and_then(|f| self.lib.track(f)).map(|t| fits_after(&cur, &t)).unwrap_or(false);
        if !fits {
            let exclude = self.dj.lock().history.clone();
            let brief = self.dj.lock().brief.clone().unwrap_or_default();
            if let Some(next) = automix::pick_next(&cur, &self.lib.all(), &brief, &exclude) {
                let mut dj = self.dj.lock();
                dj.queue.retain(|x| *x != next);
                dj.queue.push_front(next);
                drop(dj);
                self.log("system", format!("Next: {} (fits after your pick)", self.track_name(next)));
            }
        }
    }

    /// Quick transition — one tap hands the music from the playing deck to the other one:
    /// beat-matched, on the playing song's next phrase, basses swapped, the old deck faded
    /// out and stopped. If the other deck has nothing ready, a track that fits is loaded on it
    /// first. Under the autopilot it brings the planned next mix in now.
    pub fn quick_transition(self: &Arc<Self>, kind: Option<automix::Style>) -> Result<String> {
        self.quick_transition_at(kind, None)
    }

    /// `quick_transition`, starting on a bar the DJ picked: `at` = (deck, bar of its song).
    pub fn quick_transition_at(self: &Arc<Self>, kind: Option<automix::Style>, at: Option<(usize, f64)>) -> Result<String> {
        let style = kind.unwrap_or(automix::Style::Blend);
        let st = self.engine.status();
        if st.transition.as_ref().is_some_and(|t| t.state == "running") {
            return Err(anyhow!("already mixing"));
        }
        let (a, b) = (&st.decks[0], &st.decks[1]);
        let from = match (a.playing && a.track_id.is_some(), b.playing && b.track_id.is_some()) {
            (true, true) => st.master,
            (true, false) => 0,
            (false, true) => 1,
            (false, false) => return Err(anyhow!("nothing is playing")),
        };
        let from = match at {
            Some((d, _)) if !st.decks[d.min(1)].playing => return Err(anyhow!("Deck {} isn't playing", d.min(1) + 1)),
            Some((d, _)) if d.min(1) != from && self.dj.lock().autopilot => return Err(anyhow!("Deck {} isn't leading the mix", d.min(1) + 1)),
            Some((d, _)) => d.min(1),
            None => from,
        };
        let ft = st.decks[from].track_id.unwrap();
        let fd = st.decks[from].clone();
        let fa = self.analysis_of(ft)?;
        let master = if fd.bpm > 0.0 { fd.bpm } else { fa.bpm };
        // pressed again while it waits for its moment: go on the next phrase instead
        let armed_id = st.transition.as_ref().filter(|t| t.state == "armed").map(|t| t.id);
        let again = armed_id.is_some_and(|id| {
            let dj = self.dj.lock();
            dj.copilot.quick == Some(id) || dj.armed.as_ref().is_some_and(|a| a.id == id && a.notes == QUICK)
        });
        // long blends wait up to ~a minute (32 bars) for the right moment; the short, dramatic
        // exits (echo out, brake, cut) go within a phrase or two
        let (lengths, wait_for): (&[f64], f64) = match style {
            automix::Style::Blend => (&[24.0, 16.0, 8.0], 32.0),
            automix::Style::BassSwap => (&[16.0, 8.0], 32.0),
            automix::Style::FilterSweep => (&[8.0, 4.0], 16.0),
            automix::Style::EchoOut => (&[1.0], 16.0),
            automix::Style::Brake => (&[1.0], 16.0),
            _ => (&[0.25], 16.0),
        };
        let max_wait = if again { 8.0 } else { (60.0 * master / 240.0).min(wait_for).max(8.0) };
        let bar = (fd.beat / 4.0).floor().max(0.0);
        let (exit, early_swap) = match at {
            Some((_, b)) => {
                if b * 4.0 < fd.beat + 0.1 {
                    return Err(anyhow!("the song is already past that point"));
                }
                let (length, swap) = automix::from_point(style, b, fa.bars as f64).ok_or_else(|| anyhow!("that point is too close to the end of the song"))?;
                (automix::Exit { bar: b, length, why: "your point" }, swap)
            }
            None => (automix::pick_exit(&fa, self.vocal_levels(ft).as_deref(), bar, max_wait, lengths), None),
        };
        // from the DJ's own point the old song stops singing and fades: nothing carries over
        let place = |plan: &mut automix::TransitionPlan| {
            if at.is_some() {
                plan.bass_swap_bar = early_swap;
                plan.vocal_carry = Some(false);
                plan.vocal_out = true;
            }
        };
        let wait = ((exit.bar * 4.0 - fd.beat).max(0.0) * 60.0 / master).round();

        if self.dj.lock().autopilot {
            // the set's next track, re-planned to come in at that moment (the autopilot then
            // arms it with everything it does for its own mixes)
            let next = match self.dj.lock().armed.as_ref() {
                Some(a) if a.from == ft => Some(a.to),
                _ => None,
            };
            let next = match next {
                Some(n) => n,
                None => self.next_fitting(ft, &[])?,
            };
            let mut plan = self.lib.track(next).map(|t| automix::auto_plan(&self.lib.track(ft).unwrap_or_default(), &t, style)).ok_or_else(|| anyhow!("unknown track"))?;
            plan.mix_out_bar = Some(exit.bar);
            plan.length_bars = Some(exit.length);
            plan.source = "user".into();
            plan.notes = QUICK.into();
            place(&mut plan);
            {
                let mut dj = self.dj.lock();
                if at.is_some() {
                    dj.copilot.min_out_bar = None;
                }
                dj.queue.retain(|x| *x != next);
                dj.queue.push_front(next);
                dj.rearm = true;
            }
            let r = self.plan_transition(plan)?;
            let msg = self.quick_msg(ft, next, &exit, wait, &r);
            self.log("user", format!("Quick transition: {msg}"));
            return Ok(msg);
        }

        let to = 1 - from;
        let td = st.decks[to].clone();
        if td.playing && td.track_id.is_some_and(|t| t != ft) {
            // already audible (a lyric loop over this deck): blend it in as it is
            return self.mix_to_at(to, style, None, true, at.map(|a| a.1), false);
        }
        let ready = td.track_id.is_some_and(|t| t != ft) && !td.ended && td.duration - td.pos > 30.0;
        let (tt, cued) = if ready {
            let tt = td.track_id.unwrap();
            // the DJ set a start point (a cue past the intro): come in from there
            let fb = self.analysis_of(tt).map(|a| a.first_beat).unwrap_or(0.0);
            let bar = 240.0 / td.bpm.max(1.0);
            (tt, td.pos > 0.5 && (td.pos - fb).abs() > bar)
        } else {
            let next = self.next_fitting(ft, &td.track_id.into_iter().collect::<Vec<_>>())?;
            self.load_to_deck(to, next, 0.0)?;
            // the engine picks the load up on its next tick
            for _ in 0..80 {
                if self.engine.status().decks[to].track_id == Some(next) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            (next, false)
        };

        // the same planning as the autopilot's own mixes (the new song's drop lands on the
        // bass swap, keys matched, the vocal carried over), starting at that moment
        let (from_t, to_t) = (self.lib.track(ft).ok_or_else(|| anyhow!("unknown track"))?, self.lib.track(tt).ok_or_else(|| anyhow!("unknown track"))?);
        let ta = self.analysis_of(tt)?;
        let mut plan = automix::auto_plan(&from_t, &to_t, style);
        plan.source = "user".into();
        plan.notes = QUICK.into();
        if cued {
            plan.mix_in_bar = Some(((td.pos - ta.first_beat) * ta.bpm / 240.0).max(0.0));
        }
        plan.mix_out_bar = Some(exit.bar);
        plan.length_bars = Some(exit.length);
        place(&mut plan);
        let mut r = automix::resolve(&plan, &fa, &ta, master);
        self.harmonize(&st, &plan, &mut r, ft, &fa, &ta, from, to);
        let id = {
            let mut dj = self.dj.lock();
            dj.next_trans_id += 1;
            dj.armed = None;
            dj.copilot.quick = Some(dj.next_trans_id);
            dj.next_trans_id
        };
        let c = automix::compile(id, &plan, &r, &ta, from, to);
        self.engine.send(Cmd::CancelTransition);
        self.engine.send(Cmd::Arm(Box::new(c)));
        let msg = self.quick_msg(ft, tt, &exit, wait, &r);
        self.log("user", format!("Quick transition: {msg}"));
        Ok(msg)
    }

    /// Call off a mix the DJ lined up (not started yet). Under the autopilot the set carries
    /// on with its own plan for that pair, a little later in the song.
    pub fn cancel_quick(&self) -> Result<String> {
        let st = self.engine.status();
        if !st.transition.as_ref().is_some_and(|t| t.state == "armed") {
            return Err(anyhow!("no mix is waiting"));
        }
        let mut dj = self.dj.lock();
        if let Some(a) = dj.armed.take() {
            dj.plans.remove(&(a.from, a.to));
            let bar = (st.decks[a.from_deck].beat / 4.0).floor();
            dj.copilot.min_out_bar = Some(((bar + 16.0) / 8.0).ceil() * 8.0);
        }
        dj.copilot.quick = None;
        drop(dj);
        self.engine.send(Cmd::CancelTransition);
        self.log("user", "Mix called off".to_string());
        Ok("Mix called off".into())
    }

    fn quick_msg(&self, ft: i64, tt: i64, exit: &automix::Exit, wait: f64, r: &automix::ResolvedPlan) -> String {
        let mut how = vec![format!("{} over {} bars", r.style.name().replace('_', " "), r.length_bars)];
        if r.key_shift != 0 {
            how.push(format!("key {:+}", r.key_shift));
        }
        if r.vocal_carry {
            how.push("vocal carried over".into());
        }
        let when = if wait >= 3.0 { format!("at {}, in {wait:.0} s", exit.why) } else { format!("at {}", exit.why) };
        format!("{} → {} {when} ({}){}", self.track_name(ft), self.track_name(tt), how.join(", "), if wait >= 8.0 { " — press again to mix sooner" } else { "" })
    }

    /// Typed requests the app can carry out itself, at once, without asking the AI: "skip",
    /// "more energy", "bring it down", "surprise me", "play <song> (next / now)". None = not
    /// one of those (or the song isn't clearly named): the AI handles it.
    pub fn instant(self: &Arc<Self>, text: &str) -> Option<Result<String>> {
        let playing = self.engine.status().decks.iter().any(|d| d.playing);
        match parse_instant(text)? {
            Instant_::Skip(k) if playing => Some(self.quick_transition(k)),
            Instant_::Nudge(k) if playing => Some(self.nudge(k)),
            Instant_::Play { query, soon } => {
                let id = match_track(&self.lib.all(), &query)?;
                Some(self.play_now_or_next(id, soon))
            }
            _ => None,
        }
    }

    /// "play X": start with it, make it the set's next track, or (decks played by hand)
    /// cue it on the free deck and mix it in.
    fn play_now_or_next(self: &Arc<Self>, id: i64, soon: bool) -> Result<String> {
        let st = self.engine.status();
        let autopilot = self.dj.lock().autopilot;
        if autopilot || !st.decks.iter().any(|d| d.playing) {
            return self.play_next(id, soon);
        }
        let from = if st.decks[0].playing && st.decks[1].playing { st.master } else if st.decks[0].playing { 0 } else { 1 };
        let to = 1 - from;
        if st.decks[to].playing {
            return Err(anyhow!("both decks are playing — free one up first"));
        }
        self.load_to_deck(to, id, 0.0)?;
        for _ in 0..80 {
            if self.engine.status().decks[to].track_id == Some(id) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if soon {
            self.quick_transition(None)
        } else {
            Ok(format!("{} is cued on deck {} — press T to mix it in", self.track_name(id), to + 1))
        }
    }

    /// The set's planned next track if it fits after `cur`, otherwise the best match.
    fn next_fitting(&self, cur: i64, also_exclude: &[i64]) -> Result<i64> {
        let ct = self.lib.track(cur).ok_or_else(|| anyhow!("unknown track"))?;
        let (front, mut exclude, brief) = {
            let dj = self.dj.lock();
            (dj.queue.iter().copied().find(|&t| t != cur), dj.history.iter().copied().collect::<Vec<_>>(), dj.brief.clone().unwrap_or_default())
        };
        exclude.push(cur);
        exclude.extend_from_slice(also_exclude);
        if let Some(f) = front.filter(|f| !exclude.contains(f)) {
            if self.lib.track(f).is_some_and(|t| fits_after(&ct, &t)) {
                return Ok(f);
            }
        }
        automix::pick_next(&ct, &self.lib.all(), &brief, &exclude).ok_or_else(|| anyhow!("nothing in the library mixes from this track"))
    }

    /// Quick requests that need no AI round trip: pick a fitting track now and mix it in
    /// soon (the AI, when free, then polishes that transition).
    pub fn nudge(self: &Arc<Self>, kind: Nudge) -> Result<String> {
        let st = self.engine.status();
        let cur_id = st.decks[st.master].track_id.filter(|_| st.decks[st.master].playing).ok_or_else(|| anyhow!("nothing is playing"))?;
        if self.dj.lock().copilot.follow.is_some() {
            return Err(anyhow!("you're mixing right now — I'll pick up after your mix"));
        }
        let cur = self.lib.track(cur_id).ok_or_else(|| anyhow!("unknown track"))?;
        let exclude: Vec<i64> = {
            let dj = self.dj.lock();
            dj.history.iter().copied().chain(std::iter::once(cur_id)).collect()
        };
        let pick = pick_nudge(&cur, &self.lib.all(), &exclude, kind).ok_or_else(|| anyhow!("nothing in the library fits that from here"))?;
        let what = match kind {
            Nudge::MoreEnergy => "more energy",
            Nudge::LessEnergy => "bring it down",
            Nudge::Surprise => "surprise me",
        };
        {
            // later picks keep going that way
            let mut dj = self.dj.lock();
            let b = dj.brief.clone().unwrap_or_default();
            dj.brief = Some(if b.is_empty() { what.to_string() } else { format!("{b} (then: {what})") });
        }
        self.log("user", what.to_string());
        self.play_next(pick, true)
    }
}

/// Can `next` follow `cur` in a mix (tempo within sync range, key close)?
fn fits_after(cur: &Track, next: &Track) -> bool {
    let (_, synced) = automix::sync_rate(cur.bpm.unwrap_or(0.0), next.bpm.unwrap_or(0.0));
    synced && automix::key_distance(cur.camelot.as_deref().unwrap_or(""), next.camelot.as_deref().unwrap_or("")) <= 2
}

/// The best track for a quick request: mixable from the current one (tempo, key), with the
/// energy moving the asked way; "surprise" takes a less obvious one of the good fits.
pub fn pick_nudge(cur: &Track, all: &[Track], exclude: &[i64], kind: Nudge) -> Option<i64> {
    let ce = cur.energy.unwrap_or(5.0);
    let cur_key = cur.camelot.clone().unwrap_or_default();
    let mut scored: Vec<(i64, f32)> = all
        .iter()
        .filter(|t| t.status == "ok" && !exclude.contains(&t.id))
        .filter_map(|t| {
            let (_, synced) = automix::sync_rate(cur.bpm.unwrap_or(0.0), t.bpm.unwrap_or(0.0));
            let e = t.energy.unwrap_or(5.0);
            let de = e - ce;
            let energy = match kind {
                Nudge::MoreEnergy if de < 0.5 => return None,
                Nudge::LessEnergy if de > -0.5 => return None,
                // a clear step, not a jump to the extreme
                Nudge::MoreEnergy | Nudge::LessEnergy => -(de.abs() - 2.0).abs(),
                Nudge::Surprise => -(de.abs() - 1.0).abs() * 0.3,
            };
            let mut s = energy;
            if synced {
                s += 4.0;
            }
            s -= automix::key_distance(&cur_key, t.camelot.as_deref().unwrap_or("")) as f32 * 1.2;
            if !t.genre.is_empty() && t.genre == cur.genre {
                s += 0.8;
            }
            s += t.rating as f32 * 0.2;
            Some((t.id, s))
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if kind == Nudge::Surprise {
        // somewhere in the top few, not always the same one
        let n = scored.len().min(6);
        if n == 0 {
            return None;
        }
        let i = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) as usize) % n;
        return Some(scored[i].0);
    }
    scored.first().map(|s| s.0)
}

/// A typed request the app handles by itself.
#[derive(Debug, PartialEq)]
enum Instant_ {
    /// A quick transition, of this kind (None = the smooth default).
    Skip(Option<automix::Style>),
    Nudge(Nudge),
    Play { query: String, soon: bool },
}

impl std::fmt::Debug for Nudge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Nudge::MoreEnergy => "MoreEnergy",
            Nudge::LessEnergy => "LessEnergy",
            Nudge::Surprise => "Surprise",
        })
    }
}

fn parse_instant(text: &str) -> Option<Instant_> {
    let mut t: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == '\'' || c == ' ' { c } else { ' ' }).collect();
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    for p in ["please ", "can you ", "could you ", "yo ", "hey "] {
        if let Some(r) = t.strip_prefix(p) {
            t = r.to_string();
        }
    }
    for p in [" please", " thanks", " now please"] {
        if let Some(r) = t.strip_suffix(p) {
            t = r.to_string();
        }
    }
    let is = |set: &[&str]| set.contains(&t.as_str());
    if is(&["skip", "skip it", "skip this", "skip this one", "skip this song", "skip this track", "next", "next song", "next track", "next one", "mix now", "change the song", "change song", "switch it up", "something else"]) {
        return Some(Instant_::Skip(None));
    }
    let kind = |set: &[&str]| set.iter().any(|w| t == *w || t == format!("{w} out") || t == format!("{w} it") || t == format!("{w} to the next one") || t == format!("{w} into the next one"));
    if kind(&["echo", "echo out"]) {
        return Some(Instant_::Skip(Some(automix::Style::EchoOut)));
    }
    if kind(&["brake", "spinback", "spin back", "vinyl stop", "stop it like vinyl"]) {
        return Some(Instant_::Skip(Some(automix::Style::Brake)));
    }
    if kind(&["cut", "hard cut", "cut to the next", "slam it", "drop it"]) {
        return Some(Instant_::Skip(Some(automix::Style::Cut)));
    }
    if kind(&["filter", "filter sweep", "sweep"]) {
        return Some(Instant_::Skip(Some(automix::Style::FilterSweep)));
    }
    if kind(&["bass swap", "swap the bass"]) {
        return Some(Instant_::Skip(Some(automix::Style::BassSwap)));
    }
    if kind(&["blend", "smooth", "blend it", "smooth transition", "blend into the next one"]) {
        return Some(Instant_::Skip(Some(automix::Style::Blend)));
    }
    if is(&["more energy", "pump it up", "turn it up", "energy up", "go harder", "harder", "hype it up", "bring the energy", "lift it", "lift it up", "faster", "more hype", "build it up"]) {
        return Some(Instant_::Nudge(Nudge::MoreEnergy));
    }
    if is(&["bring it down", "less energy", "calm it down", "chill", "chill out", "cool it down", "take it down", "energy down", "slow it down", "calmer", "softer", "something chill", "something calmer"]) {
        return Some(Instant_::Nudge(Nudge::LessEnergy));
    }
    if is(&["surprise me", "random", "play something random", "anything", "dealer's choice"]) {
        return Some(Instant_::Nudge(Nudge::Surprise));
    }
    // play / queue <song>
    let (rest, queue) = if let Some(r) = t.strip_prefix("play ") {
        (r, false)
    } else if let Some(r) = t.strip_prefix("queue ") {
        (r, true)
    } else if let Some(r) = t.strip_prefix("put on ") {
        (r, false)
    } else {
        return None;
    };
    let mut q = rest.to_string();
    let mut next = queue;
    let mut now = false;
    for (suf, n, w) in [(" next", true, false), (" after this", true, false), (" after this one", true, false), (" up next", true, false), (" right now", false, true), (" now", false, true)] {
        if let Some(r) = q.strip_suffix(suf) {
            q = r.to_string();
            next |= n;
            now |= w;
        }
    }
    // anything more than naming a song is for the AI (decks, loops, sets, genres…)
    let words: Vec<&str> = q.split_whitespace().collect();
    let complex = ["deck", "loop", "lyric", "lyrics", "vocal", "vocals", "then", "and", "stem", "stems", "set", "mix", "playlist", "some", "something", "songs", "tracks", "music", "genre", "vibe", "with", "over", "under", "into", "acapella", "instrumental", "part", "drop", "chorus"];
    if words.is_empty() || words.iter().any(|w| complex.contains(w)) {
        return None;
    }
    Some(Instant_::Play { query: q, soon: now || !next })
}

fn tokens(s: &str) -> Vec<String> {
    const STOP: [&str; 8] = ["the", "a", "an", "by", "feat", "ft", "song", "track"];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|w| w.trim_matches('\'').to_string())
        .filter(|w| !w.is_empty() && !STOP.contains(&w.as_str()))
        .collect()
}

/// The library track a typed name clearly means: every word of it in the title / artist,
/// and most of the title named. None when nothing fits or it's ambiguous.
fn match_track(all: &[Track], query: &str) -> Option<i64> {
    let q = tokens(query);
    if q.is_empty() {
        return None;
    }
    let mut scored: Vec<(i64, f64)> = all
        .iter()
        .filter(|t| t.status == "ok" && !t.path.starts_with(crate::stems::SCHEME))
        .filter_map(|t| {
            // the title without "(… Remix)" / "[…]" tails
            let core_title: String = t.title.split(['(', '[']).next().unwrap_or(&t.title).to_string();
            let (title, full, artist) = (tokens(&core_title), tokens(&t.title), tokens(&t.artist));
            if !q.iter().all(|w| full.contains(w) || artist.contains(w)) {
                return None;
            }
            let named = title.iter().filter(|w| q.contains(w)).count() as f64 / title.len().max(1) as f64;
            // most of the title named (half of it only with two words or more)
            if named < 0.6 && !(named >= 0.5 && q.len() >= 2) {
                return None;
            }
            let by = q.iter().filter(|w| artist.contains(w)).count() as f64;
            Some((t.id, named + 0.1 * by + 0.02 * t.rating as f64))
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    match scored.as_slice() {
        [] => None,
        [one] => Some(one.0),
        [a, b, ..] => (a.1 - b.1 >= 0.15).then_some(a.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: i64, bpm: f64, key: &str, energy: f32) -> Track {
        Track { id, bpm: Some(bpm), camelot: Some(key.into()), energy: Some(energy), status: "ok".into(), ..Default::default() }
    }

    #[test]
    fn nudges_move_energy_the_right_way_and_stay_mixable() {
        let cur = t(1, 128.0, "8A", 5.0);
        let all = vec![cur.clone(), t(2, 128.0, "8A", 7.0), t(3, 128.0, "8A", 3.0), t(4, 174.0, "8A", 7.5), t(5, 127.0, "9A", 9.5), t(6, 128.0, "8A", 5.2)];
        assert_eq!(pick_nudge(&cur, &all, &[1], Nudge::MoreEnergy), Some(2));
        assert_eq!(pick_nudge(&cur, &all, &[1], Nudge::LessEnergy), Some(3));
        assert_eq!(pick_nudge(&cur, &all, &[1, 3], Nudge::LessEnergy), None);
        assert!(pick_nudge(&cur, &all, &[1], Nudge::Surprise).is_some());
    }
    #[test]
    fn typed_requests_the_app_handles_itself() {
        assert_eq!(parse_instant("Skip this one!"), Some(Instant_::Skip(None)));
        assert_eq!(parse_instant("echo out"), Some(Instant_::Skip(Some(automix::Style::EchoOut))));
        assert_eq!(parse_instant("spinback"), Some(Instant_::Skip(Some(automix::Style::Brake))));
        assert_eq!(parse_instant("cut to the next one"), Some(Instant_::Skip(Some(automix::Style::Cut))));
        assert_eq!(parse_instant("more energy please"), Some(Instant_::Nudge(Nudge::MoreEnergy)));
        assert_eq!(parse_instant("bring it down"), Some(Instant_::Nudge(Nudge::LessEnergy)));
        assert_eq!(parse_instant("play waiting for love next"), Some(Instant_::Play { query: "waiting for love".into(), soon: false }));
        assert_eq!(parse_instant("Play Eternity"), Some(Instant_::Play { query: "eternity".into(), soon: true }));
        assert_eq!(parse_instant("queue hysteria"), Some(Instant_::Play { query: "hysteria".into(), soon: false }));
        // everything else goes to the AI
        for t in ["play some deep house", "play X on deck 2", "loop the drop of eternity", "play liquid dnb then switch to jungle", "a sunset set", "play my sunset playlist"] {
            assert_eq!(parse_instant(t), None, "{t}");
        }
    }

    #[test]
    fn a_typed_name_picks_the_one_song_it_clearly_means() {
        let mk = |id: i64, title: &str, artist: &str| Track { id, title: title.into(), artist: artist.into(), status: "ok".into(), ..Default::default() };
        let all = vec![
            mk(1, "Waiting For Love", "Avicii"),
            mk(2, "hold me back (Audius Exclusive First)", "Broey."),
            mk(3, "Think About It", "Broey."),
            mk(4, "Love Again", "Someone"),
            mk(5, "Demo Track 1", "Loopmasters"),
            mk(6, "Demo Track 2", "Loopmasters"),
        ];
        assert_eq!(match_track(&all, "waiting for love"), Some(1));
        assert_eq!(match_track(&all, "waiting for love by avicii"), Some(1));
        assert_eq!(match_track(&all, "hold me back"), Some(2));
        assert_eq!(match_track(&all, "demo track 2"), Some(6));
        assert_eq!(match_track(&all, "love"), None, "half a title of two songs");
        assert_eq!(match_track(&all, "demo"), None);
        assert_eq!(match_track(&all, "broey"), None, "an artist alone isn't a song");
        assert_eq!(match_track(&all, "levels"), None);
    }

}
