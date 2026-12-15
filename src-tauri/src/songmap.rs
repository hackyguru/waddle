//! A song's map for the DJ: its 8-bar phrases labelled the way a DJ thinks about them —
//! intro / verse / chorus (hook) / instrumental, on top of the energy sections (build,
//! drop, breakdown) — with the words sung there and the lines that repeat (the hooks).
//!
//! Works for any song, in three layers (the best available is used):
//! - audio (every analysed track): which 8-bar phrases sound the same (`sounds_like`, `times`)
//!   and the song's repeated themes — a phrase heard 4× in the drops is its signature part;
//! - vocals (once separated): where someone sings (`vocal` / `instrumental`);
//! - lyrics (once transcribed, any language): verse / chorus / hook and the words.

use serde::Serialize;

use crate::analysis::Analysis;
use crate::lyrics::Lyrics;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Part {
    pub start_bar: usize,
    pub end_bar: usize,
    /// Energy section: intro / drop / breakdown / outro (from the audio).
    pub energy: String,
    /// verse / chorus / hook (the main repeated line) / instrumental from the lyrics; vocal /
    /// instrumental from the vocals; empty when neither is known yet.
    pub part: String,
    /// Phrases that sound the same share a letter (A = the first new phrase, B = the next…).
    pub sounds_like: String,
    /// How many 8-bar phrases of the song sound like this (2+ = a repeated part).
    pub times: usize,
    /// The first line sung here (shortened).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyric: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Hook {
    pub text: String,
    /// How many times it's sung.
    pub times: usize,
    /// Where each time starts and ends, in bars.
    pub at_bars: Vec<[f64; 2]>,
}

/// A part of the song that comes back (from the audio alone).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Theme {
    pub sounds_like: String,
    /// 8-bar phrases of it.
    pub times: usize,
    /// Where it mostly sits: drop / breakdown / intro / outro.
    pub energy: String,
    /// Start bar of each phrase of it.
    pub at_bars: Vec<usize>,
}

#[derive(Serialize, Clone, Debug)]
pub struct SongMap {
    /// What the labels come from: "lyrics", "vocals" or "audio".
    pub source: &'static str,
    /// false = no lyrics yet: parts are energy sections only.
    pub has_lyrics: bool,
    pub parts: Vec<Part>,
    /// The repeated lines, the main hook first.
    pub hooks: Vec<Hook>,
    /// Repeated parts from the audio, the signature one first (most repeated in the drops).
    pub themes: Vec<Theme>,
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|w| w.trim_matches('\'').to_string())
        .filter(|w| w.len() > 1)
        .collect()
}

/// Two sung lines are "the same line" (allowing transcription slips).
fn same_line(a: &[String], b: &[String]) -> bool {
    if a.len() < 3 || b.len() < 3 {
        return a.len() >= 2 && a == b;
    }
    let sa: std::collections::HashSet<&String> = a.iter().collect();
    let sb: std::collections::HashSet<&String> = b.iter().collect();
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    inter / union >= 0.5 || inter / sa.len().min(sb.len()) as f64 >= 0.8
}

fn short(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(59).collect::<String>())
    } else {
        s.to_string()
    }
}

/// `vocal`: vocal loudness per bar, once the song's vocals are separated.
pub fn build(a: &Analysis, title: &str, lyrics: Option<&Lyrics>, vocal: Option<&[f32]>) -> SongMap {
    let bar_of = |t: f64| (t - a.first_beat) * a.bpm / 240.0;
    let energy_at = |bar: usize| a.sections.iter().find(|s| bar >= s.start_bar && bar < s.end_bar).map(|s| s.kind.clone()).unwrap_or_else(|| "outro".into());

    // the lines, clustered into "the same line sung again"
    let lines: Vec<(f64, f64, String, Vec<String>)> = lyrics
        .map(|l| l.lines.iter().map(|x| (bar_of(x.s), bar_of(x.e), x.text.clone(), words(&x.text))).filter(|x| !x.3.is_empty()).collect())
        .unwrap_or_default();
    let mut cluster_of = vec![0usize; lines.len()];
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        match clusters.iter().position(|c| same_line(&lines[c[0]].3, &l.3)) {
            Some(c) => {
                clusters[c].push(i);
                cluster_of[i] = c;
            }
            None => {
                cluster_of[i] = clusters.len();
                clusters.push(vec![i]);
            }
        }
    }
    // repeated = sung again at least 4 bars later
    let repeated = |c: &Vec<usize>| c.len() >= 2 && lines[*c.last().unwrap()].0 - lines[c[0]].0 >= 4.0;
    let title_words = words(title.split(['(', '[', '-', '–']).next().unwrap_or(title));
    let mut hook_ids: Vec<usize> = (0..clusters.len()).filter(|&c| repeated(&clusters[c])).collect();
    // the hook usually sings the title: a line holding most of the title's words comes first
    // (any time it's sung), then the most repeated
    let tw: Vec<&String> = title_words.iter().filter(|w| w.len() > 2).collect();
    let title_fit = |c: usize| {
        clusters[c]
            .iter()
            .map(|&i| if tw.is_empty() { 0.0 } else { tw.iter().filter(|w| lines[i].3.contains(w)).count() as f64 / tw.len() as f64 })
            .fold(0.0, f64::max)
    };
    let score = |c: usize| if title_fit(c) >= 0.6 { 100.0 } else { 0.0 } + clusters[c].len() as f64 + 3.0 * title_fit(c);
    hook_ids.sort_by(|x, y| score(*y).partial_cmp(&score(*x)).unwrap());
    let main = hook_ids.first().copied();
    let hooks: Vec<Hook> = hook_ids
        .iter()
        .take(4)
        .map(|&c| Hook {
            // the fullest way it's sung (the title version if there is one)
            text: short(&lines[*clusters[c].iter().max_by_key(|&&i| (tw.iter().filter(|w| lines[i].3.contains(w)).count(), lines[i].3.len())).unwrap()].2),
            times: clusters[c].len(),
            at_bars: clusters[c].iter().map(|&i| [(lines[i].0 * 4.0).round() / 4.0, (lines[i].1 * 4.0).round() / 4.0]).collect(),
        })
        .collect();

    // audio structure: which phrases sound alike
    let pg = &a.phrase_group;
    let group_at = |bar: usize| pg.get(bar / 8).copied();
    let count = |g: u8| pg.iter().filter(|x| **x == g).count();
    let letter = |g: u8| if g < 26 { ((b'A' + g) as char).to_string() } else { format!("Z{}", g - 25) };
    let has_lyrics = lyrics.is_some_and(|l| !l.lines.is_empty());
    let vmax = vocal.map(|v| v.iter().cloned().fold(0.0f32, f32::max)).unwrap_or(0.0);

    // 8-bar phrases, labelled, then merged
    let mut parts: Vec<Part> = Vec::new();
    let mut p = 0usize;
    while p < a.bars {
        let q = (p + 8).min(a.bars);
        let here: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].0 < q as f64 && lines[i].1 > p as f64).collect();
        let sung = vocal.filter(|_| vmax > 1e-4).map(|v| {
            let w = &v[p.min(v.len())..q.min(v.len())];
            !w.is_empty() && w.iter().sum::<f32>() / w.len() as f32 > 0.2 * vmax
        });
        let part = if has_lyrics {
            if here.is_empty() {
                "instrumental"
            } else if here.iter().any(|&i| Some(cluster_of[i]) == main) {
                "hook"
            } else if here.iter().any(|&i| repeated(&clusters[cluster_of[i]])) {
                "chorus"
            } else {
                "verse"
            }
        } else {
            match sung {
                Some(true) => "vocal",
                Some(false) => "instrumental",
                None => "",
            }
        };
        let energy = energy_at(p + (q - p) / 2);
        let (sounds_like, times) = match group_at(p) {
            Some(g) => (letter(g), count(g)),
            None => (String::new(), 0),
        };
        let lyric = here.iter().find(|&&i| lines[i].0 >= p as f64 - 0.5).or(here.first()).map(|&i| short(&lines[i].2));
        match parts.last_mut() {
            Some(last) if last.energy == energy && last.part == part && last.sounds_like == sounds_like => last.end_bar = q,
            _ => parts.push(Part { start_bar: p, end_bar: q, energy, part: part.to_string(), lyric, sounds_like, times }),
        }
        p = q;
    }

    // repeated themes, the signature first: heard most, weighted to the drops
    let mut themes: Vec<Theme> = Vec::new();
    let mut seen: Vec<u8> = Vec::new();
    for &g in pg {
        if seen.contains(&g) || count(g) < 2 {
            continue;
        }
        seen.push(g);
        let at: Vec<usize> = pg.iter().enumerate().filter(|(_, x)| **x == g).map(|(i, _)| i * 8).collect();
        let mut kinds: Vec<String> = at.iter().map(|b| energy_at(*b + 4)).collect();
        kinds.sort();
        let energy = kinds.iter().max_by_key(|k| kinds.iter().filter(|x| x == k).count()).cloned().unwrap_or_default();
        themes.push(Theme { sounds_like: letter(g), times: at.len(), energy, at_bars: at });
    }
    let weight = |t: &Theme| t.times as f64 * if t.energy == "drop" { 1.5 } else { 1.0 };
    themes.sort_by(|x, y| weight(y).partial_cmp(&weight(x)).unwrap());

    let source = if has_lyrics { "lyrics" } else if vocal.is_some() { "vocals" } else { "audio" };
    SongMap { source, has_lyrics, parts, hooks, themes }
}

/// A clean loop of a hook sung in bars [from, to): whole bars (1, 2 or 4) holding exactly one
/// sung line — no word cut at either end and nothing from the lines around it, so it repeats
/// as a phrase rather than broken words. `words` = every sung word's [start, end] in bars.
pub fn hook_loop_in(map: &SongMap, words: &[[f64; 2]], from: f64, to: f64) -> Option<[f64; 2]> {
    const EDGE: f64 = 0.03; // transcription timing slop, in bars
    for h in map.hooks.iter().filter(|h| h.times >= 2) {
        for &[s, e] in &h.at_bars {
            // the line's own words (at_bars is rounded to the beat)
            let own: Vec<[f64; 2]> = words.iter().copied().filter(|w| w[0] >= s - 0.26 && w[0] < e).collect();
            let (Some(ls), Some(le)) = (own.iter().map(|w| w[0]).reduce(f64::min), own.iter().map(|w| w[1]).reduce(f64::max)) else { continue };
            let first = ls.floor();
            // a line that starts right on the bar: start a bar early so its first word is whole
            let starts = if ls - first < EDGE { vec![first, first - 1.0] } else { vec![first] };
            for b in starts {
                for len in [1.0, 2.0, 4.0] {
                    let end = b + len;
                    if b < from || end > to || end < le + EDGE {
                        continue;
                    }
                    let clean = words.iter().all(|w| {
                        let inside_line = w[0] >= ls - 1e-6 && w[1] <= le + 1e-6;
                        let touches = w[0] < end + EDGE && w[1] > b - EDGE;
                        inside_line || !touches
                    });
                    if clean {
                        return Some([b, end]);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Section;
    use crate::lyrics::Line;

    fn analysis() -> Analysis {
        Analysis {
            bpm: 120.0,
            first_beat: 0.0,
            duration: 64.0 * 2.0,
            key: "A minor".into(),
            camelot: "8A".into(),
            bars: 64,
            bar_energy: vec![0.5; 64],
            bar_bass: vec![0.5; 64],
            sections: vec![
                Section { kind: "intro".into(), start_bar: 0, end_bar: 16 },
                Section { kind: "drop".into(), start_bar: 16, end_bar: 32 },
                Section { kind: "breakdown".into(), start_bar: 32, end_bar: 48 },
                Section { kind: "drop".into(), start_bar: 48, end_bar: 64 },
            ],
            mix_in_bar: 0,
            mix_out_bar: 48,
            energy: 6.0,
            brightness: 0.5,
            loudness_db: -8.0,
            grid_orig: None,
            phrase_group: Vec::new(),
        }
    }

    fn line(bar: f64, text: &str) -> Line {
        // 120 BPM: a bar = 2 s
        Line { text: text.into(), s: bar * 2.0, e: bar * 2.0 + 3.5, w0: 0, w1: 0 }
    }

    #[test]
    fn verses_choruses_and_the_hook() {
        let l = Lyrics {
            language: None,
            words: vec![],
            lines: vec![
                line(8.0, "I killed the demons of my mind ever since"),
                line(12.0, "We a river running wild how could I"),
                line(16.0, "We get high on life till the day we die"),
                line(20.0, "Oh I need you by my side"),
                line(24.0, "We get high on life till the day we die"),
                line(40.0, "Oh I need you by my side"),
                line(48.0, "We get high on life till the day we die"),
            ],
        };
        let m = build(&analysis(), "High On Life (feat. Bonn)", Some(&l), None);
        // a fragment sung more often doesn't beat the title line
        let mut more = l.clone();
        for b in [4.0, 30.0, 36.0, 44.0, 52.0] {
            more.lines.push(line(b, "Oh I need you by my side"));
        }
        assert_eq!(build(&analysis(), "High On Life", Some(&more), None).hooks[0].text, "We get high on life till the day we die");
        assert!(m.has_lyrics);
        assert_eq!(m.hooks[0].text, "We get high on life till the day we die");
        assert_eq!(m.hooks[0].times, 3);
        assert_eq!(m.hooks[1].text, "Oh I need you by my side");
        let at = |bar: usize| m.parts.iter().find(|p| bar >= p.start_bar && bar < p.end_bar).unwrap();
        assert_eq!((at(0).part.as_str(), at(0).energy.as_str()), ("instrumental", "intro"));
        assert_eq!(at(8).part, "verse");
        assert_eq!((at(16).part.as_str(), at(16).energy.as_str()), ("hook", "drop"));
        assert_eq!(at(32).part, "instrumental");
        assert_eq!(at(40).part, "chorus");
        assert_eq!(at(16).lyric.as_deref(), Some("We get high on life till the day we die"));
        // the hook loop near the end of the second drop: a 2-bar line from its downbeat
        let words = |starts: &[f64]| -> Vec<[f64; 2]> { starts.iter().flat_map(|&b| [[b, b + 0.5], [b + 0.6, b + 1.1], [b + 1.2, b + 1.75]]).collect() };
        let w = words(&[8.0, 12.0, 16.0, 20.0, 24.0, 40.0, 48.0]);
        assert_eq!(hook_loop_in(&m, &w, 44.0, 62.0), Some([48.0, 50.0]));
        assert_eq!(hook_loop_in(&m, &w, 52.0, 62.0), None);
        // the next line starts before the loop would end: no loop with half of its words in it
        let mut w2 = w.clone();
        w2.extend(words(&[49.9]));
        assert_eq!(hook_loop_in(&m, &w2, 44.0, 62.0), None);
        // the line before still sings into the bar the hook starts in: not that occurrence
        let mut w3 = w.clone();
        w3.push([47.6, 48.2]);
        assert_eq!(hook_loop_in(&m, &w3, 44.0, 62.0), None);
        // no lyrics yet: energy sections only
        let bare = build(&analysis(), "x", None, None);
        assert!(!bare.has_lyrics && bare.hooks.is_empty());
        assert_eq!(bare.parts.len(), 4);
    }

    #[test]
    fn any_song_gets_a_map_from_its_audio_and_vocals() {
        // no lyrics: the phrases' sound + where the vocals are
        let mut a = analysis();
        a.phrase_group = vec![0, 1, 2, 3, 4, 1, 2, 3];
        let mut vocal = vec![0.0f32; 64];
        for b in 8..32 {
            vocal[b] = 0.8; // sung in bars 8-32
        }
        let m = build(&a, "Untitled", None, Some(&vocal));
        assert_eq!(m.source, "vocals");
        let at = |bar: usize| m.parts.iter().find(|p| bar >= p.start_bar && bar < p.end_bar).unwrap().clone();
        assert_eq!((at(8).part.as_str(), at(8).sounds_like.as_str(), at(8).times), ("vocal", "B", 2));
        assert_eq!((at(40).part.as_str(), at(40).sounds_like.as_str()), ("instrumental", "B"));
        assert_eq!(at(0).times, 1);
        // the theme heard in the drops comes first
        assert_eq!(m.themes.iter().map(|t| (t.sounds_like.as_str(), t.times)).collect::<Vec<_>>(), vec![("C", 2), ("D", 2), ("B", 2)]);
        assert_eq!(m.themes[0].at_bars, vec![16, 48]);
        // audio alone still maps it
        let m = build(&a, "Untitled", None, None);
        assert_eq!((m.source, at(16).sounds_like.as_str()), ("audio", "C"));
        assert!(m.parts.iter().all(|p| p.part.is_empty()));
    }
}
