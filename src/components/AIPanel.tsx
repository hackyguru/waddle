import { useEffect, useMemo, useRef, useState } from "react";
import { api, stemPart, fmtTime, revealSong as reveal, toast, trackName, useArtwork, useStore, type LogEntry, type Track } from "../lib/api";
import { Icon } from "./ui";
import { toggleAI, useLayout } from "../lib/layout";
import { useDropOver } from "../lib/drag";
import { MixCountdown } from "./Mixer";

/** One-tap requests while a set is playing. */
// Instant ones are handled by the app itself (no AI round trip); the AI polishes after.
const QUICK: { label: string; instant?: () => Promise<unknown> }[] = [
  { label: "More energy", instant: () => api.aiNudge("more_energy") },
  { label: "Bring it down", instant: () => api.aiNudge("less_energy") },
  { label: "Skip this one", instant: () => api.quickTransition() },
  { label: "Surprise me", instant: () => api.aiNudge("surprise") },
  { label: "Something vocal" },
];

const PRESETS = [
  { title: "Liquid DnB", brief: "Liquid drum & bass — start mellow and soulful, build to rolling by the end" },
  { title: "Deep house sunset", brief: "Deep house sunset set, warm and groovy, ~120 BPM" },
  { title: "Peak-time techno", brief: "Peak-time techno, driving and dark" },
  { title: "Disco warm-up", brief: "Feel-good disco & nu-disco warm-up" },
];

/** How a log line is shown: chat bubbles for the conversation, slim rows for
 *  what happened on the decks, and one folded line for background work. */
type Block =
  | { t: "you" | "ai" | "say"; e: LogEntry }
  | { t: "event"; e: LogEntry; now: boolean }
  | { t: "error"; e: LogEntry }
  | { t: "activity"; items: LogEntry[]; key: string };

function toBlocks(log: LogEntry[]): Block[] {
  const out: Block[] = [];
  log.forEach((e) => {
    const k = e.kind;
    const last = out[out.length - 1];
    if (k === "system" || k === "tool") {
      if (last?.t === "activity") last.items.push(e);
      else out.push({ t: "activity", items: [e], key: `${e.ts}:${e.text}` }); // stable once the log starts trimming
    } else if (k === "you" || k === "say") out.push({ t: k, e });
    else if (k === "ai") {
      if (last?.t === "ai") out[out.length - 1] = { t: "ai", e: { ...last.e, text: `${last.e.text}\n\n${e.text}` } };
      else out.push({ t: "ai", e });
    } else if (k === "error") out.push({ t: "error", e });
    else out.push({ t: "event", e, now: /^(▶ )?(Now playing|Set started|Starting with)/.test(e.text) });
  });
  return out;
}

/** What's on now (cover, title, how far in) and what's coming: the top of the docked panel. */
function NowCard() {
  const ui = useStore((s) => s.ui);
  const byId = useStore((s) => s.byId);
  const e = ui?.engine;
  const m = e ? e.decks[e.master] : null;
  const cur = m?.track_id ? byId.get(m.track_id) : undefined;
  const art = useArtwork(cur?.id);
  if (!ui || !e || !m || !cur) return null;
  const other = e.decks[1 - e.master];
  const tr = e.transition;
  const nextId =
    (tr ? e.decks[tr.to_deck].track_id : undefined) ??
    ui.armed?.to ?? (other.track_id && !other.playing ? other.track_id : undefined) ?? ui.deck_queues[e.master][0]?.track_id ?? ui.queue[0];
  const next = nextId != null ? byId.get(nextId) : undefined;
  const pct = m.duration ? Math.min(100, (m.pos / m.duration) * 100) : 0;
  // during an AI set: what the queue holds after that
  const then = ui.autopilot
    ? ui.queue
        .filter((id) => id !== nextId && id !== cur.id)
        .slice(0, 3)
        .map((id) => byId.get(id))
        .filter((t): t is Track => !!t)
    : [];
  return (
    <div className={`now-card deck-${e.master}`}>
      <div className="now-main">
        {art ? <img className="now-art" src={art} alt="" draggable={false} /> : <div className="now-art blank"><Icon name="note" size={18} /></div>}
        <div className="now-text">
          <div className="now-title reveal" title={`${cur.title} — show in the library`} onClick={() => reveal(cur)}>
            {cur.title}
          </div>
          <div className="now-artist">{cur.artist}</div>
        </div>
        <div className="now-time">-{fmtTime(Math.max(0, m.duration - m.pos) / (m.rate || 1))}</div>
      </div>
      <div className="now-bar">
        <i style={{ width: `${pct}%` }} />
      </div>
      {next && !(ui.armed && !ui.following) && (
        <div className="now-next">
          <Icon name="right" size={11} />
          <span className="now-next-t reveal" title={`${next.title} — show in the library`} onClick={() => reveal(next)}>
            {next.title}
          </span>
          <span className="now-next-a">{next.artist}</span>
        </div>
      )}
      {then.length > 0 && (
        <div className="now-then">
          {then.map((t, i) => (
            <div key={`${t.id}-${i}`} className="now-then-row reveal" title={`${t.title} — show in the library`} onClick={() => reveal(t)}>
              <span className="now-then-t">{t.title}</span>
              <span className="now-then-m">
                {t.bpm ? t.bpm.toFixed(0) : ""} {t.camelot ?? ""}
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

const hhmm = (ts: number) => new Date(ts).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

function Activity({ items }: { items: LogEntry[] }) {
  const [open, setOpen] = useState(false);
  const last = items[items.length - 1];
  return (
    <div className={`act ${open ? "open" : ""}`}>
      <button className="act-head" onClick={() => setOpen(!open)} title={open ? "Hide" : "Show all"}>
        <span className="act-caret">
          <Icon name={open ? "down" : "chevronRight"} size={12} />
        </span>
        <span className="act-text">{open ? `${items.length} update${items.length === 1 ? "" : "s"}` : last.text}</span>
        {!open && items.length > 1 && <span className="act-count">+{items.length - 1}</span>}
      </button>
      {open && (
        <div className="act-list">
          {items.map((e, i) => (
            <div key={i} className={`act-item ${e.kind}`}>
              <span className="act-time">{hhmm(e.ts)}</span>
              <span>{e.text}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function AIPanel() {
  const log = useStore((s) => s.log);
  const ui = useStore((s) => s.ui);
  const byId = useStore((s) => s.byId);
  const setShowConnect = useStore((s) => s.setShowConnect);
  const [text, setText] = useState("");
  const [mine, setMine] = useState<string[]>(() => {
    try {
      const v = JSON.parse(localStorage.getItem("waddle.quick") ?? "[]");
      return Array.isArray(v) ? v.filter((x) => typeof x === "string") : [];
    } catch {
      return [];
    }
  });
  const saveMine = (l: string[]) => {
    setMine(l);
    localStorage.setItem("waddle.quick", JSON.stringify(l));
  };
  const feed = useRef<HTMLDivElement>(null);
  const blocks = useMemo(() => toBlocks(log), [log]);
  // starting points: the library's own biggest genres first, then the classics
  const tracks = useStore((s) => s.tracks);
  const presets = useMemo(() => {
    const n = new Map<string, [string, number]>();
    for (const t of tracks) {
      const g = t.genre.trim();
      if (!g || stemPart(t)) continue;
      const k = g.toLowerCase();
      n.set(k, [n.get(k)?.[0] ?? g, (n.get(k)?.[1] ?? 0) + 1]);
    }
    const mine = [...n.values()]
      .filter(([, c]) => c >= 5)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 2)
      .map(([g, c]) => ({ title: `My ${g}`, brief: `A ${g} set from my library (${c} songs) — start easy, build to the best of it` }));
    const taken = new Set(mine.map((p) => p.title.slice(3).toLowerCase()));
    return [...mine, ...PRESETS.filter((p) => !taken.has(p.title.toLowerCase()))].slice(0, 4);
  }, [tracks]);
  // "play eter…": finish the song's name from the library
  const songHints = useMemo(() => {
    const m = /^play\s+(.{2,})$/i.exec(text.trim());
    if (!m) return [];
    const q = m[1].toLowerCase().replace(/\s+(next|now)$/, "");
    const exact = tracks.some((t) => t.title.toLowerCase() === q);
    if (exact) return [];
    return tracks
      .filter((t) => t.status === "ok" && !stemPart(t) && t.title.toLowerCase().includes(q))
      .sort((a, b) => Number(!a.title.toLowerCase().startsWith(q)) - Number(!b.title.toLowerCase().startsWith(q)))
      .slice(0, 3);
  }, [text, tracks]);
  // the songs the DJ talks about (on the decks, queued, played) become links into the library
  const songIds = ui
    ? [...ui.engine.decks.map((d) => d.track_id), ...ui.queue, ...ui.history, ...ui.deck_queues.flat().map((q) => q.track_id)].join(",")
    : "";
  const songRe = useMemo(() => {
    const ts = new Map<string, Track>();
    for (const id of songIds.split(",")) {
      const t = byId.get(Number(id));
      if (t && t.title.trim().length >= 4) ts.set(t.title.trim().toLowerCase(), t);
    }
    if (!ts.size) return null;
    const alts = [...ts.keys()].sort((a, b) => b.length - a.length).map((x) => x.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
    return { re: new RegExp(`(${alts.join("|")})`, "gi"), ts };
  }, [songIds, byId]);
  const linked = (text: string) => {
    if (!songRe) return text;
    return text.split(songRe.re).map((part, i) => {
      const t = i % 2 ? songRe.ts.get(part.toLowerCase()) : undefined;
      return t ? (
        <span key={i} className="song-link" title="Find it in the library" onClick={() => reveal(t)}>
          {part}
        </span>
      ) : (
        part
      );
    });
  };

  useEffect(() => {
    // before the first message the welcome sits at the top; don't scroll it away
    if (!log.some((e) => e.kind === "you" || e.kind === "ai")) return;
    feed.current?.scrollTo({ top: feed.current.scrollHeight, behavior: "smooth" });
  }, [log.length, ui?.agent_running]);

  const min = useLayout((s) => s.aiMin);
  // opened again: back at the latest message
  useEffect(() => {
    if (!min && log.some((e) => e.kind === "you" || e.kind === "ai")) feed.current?.scrollTo({ top: feed.current.scrollHeight });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [min]);
  // what the DJ said since the panel was last open
  const lastSaid = [...log].reverse().find((e) => e.kind === "ai" || e.kind === "say" || e.kind === "error")?.ts ?? 0;
  const seen = useRef(lastSaid);
  if (!min) seen.current = lastSaid;

  const submit = async (brief: string) => {
    if (!brief.trim()) return;
    try {
      await api.aiBrief(brief);
      setText("");
      document.querySelector<HTMLTextAreaElement>(".composer textarea")?.style.removeProperty("height");
    } catch (e) {
      toast(String(e));
    }
  };

  const status = !ui ? "…" : ui.agent_running ? "planning" : ui.agent_available ? "connected" : "offline";
  const playing = ui?.engine.decks.some((d) => d.playing);
  const armed = ui?.armed;
  const chatted = log.some((e) => e.kind === "you" || e.kind === "ai");
  const dropOver = useDropOver("ai");

  // minimized: a slim strip with what matters mid-set (what you were typing is kept)
  if (min)
    return (
      <div className={`ai-rail ${dropOver ? "drop-over" : ""}`} data-drop="ai">
        <button className="ai-rail-open" onClick={toggleAI} title={`Show the AI DJ (A)${lastSaid > seen.current ? " · new message" : ""}`} aria-label="Show the AI DJ">
          <img className="ai-avatar" src="/penguin.svg" alt="" />
          <span className={`dot ${ui?.following ? "following" : status}`} />
          {lastSaid > seen.current && <i className="ai-new" />}
        </button>
        {playing ? (
          <button className="ai-rail-btn stop" data-ai="stop" title="Stop the set" aria-label="Stop the set" onClick={() => api.stopSet()}>
            <Icon name="stop" size={11} />
          </button>
        ) : (
          <button className="ai-rail-btn go" data-ai="start" title="Start from the queue" aria-label="Start from the queue" onClick={() => api.startSet().then(toast).catch((e) => toast(String(e)))}>
            <Icon name="play" size={12} />
          </button>
        )}
        {armed && (
          <button className="ai-rail-btn" data-ai="mixnow" title="Mix into the next track now" aria-label="Mix into the next track now" onClick={() => api.quickTransition().catch((e) => toast(String(e)))}>
            <Icon name="next" size={13} />
          </button>
        )}
        <button className="ai-rail-grow" onClick={toggleAI} tabIndex={-1} aria-hidden="true">
          <Icon name="chevronsLeft" size={14} />
        </button>
      </div>
    );

  return (
    <div className={`ai-panel ${dropOver ? "drop-over" : ""}`} data-drop="ai">
      <div className="ai-head">
        <img className="ai-avatar" src="/penguin.svg" alt="" />
        <div className="ai-id">
          <div className="ai-name">AI DJ</div>
          <div className="ai-status">
            <span className={`dot ${ui?.following ? "following" : status}`} />
            {ui?.following ? "Following your mix" : status === "planning" ? "Planning the set…" : status === "connected" ? "AI ready" : "No AI connected"}
          </div>
        </div>
        <div className="ai-actions">
          {armed && (
            <button className="hbtn" data-ai="mixnow" title="Mix into the next track now" onClick={() => api.quickTransition().catch((e) => toast(String(e)))}>
              <Icon name="next" size={13} /> <span>Mix now</span>
            </button>
          )}
          {playing ? (
            <button className="hbtn stop" data-ai="stop" title="Stop the set" onClick={() => api.stopSet()}>
              <Icon name="stop" size={11} /> <span>Stop</span>
            </button>
          ) : (
            <button className="hbtn go" data-ai="start" title="Start from the queue" onClick={() => api.startSet().then(toast).catch((e) => toast(String(e)))}>
              <Icon name="play" size={12} /> <span>Start</span>
            </button>
          )}
          <button className="ai-connect" title="Connect your AI" onClick={() => setShowConnect(true)}>
            <Icon name="plug" size={14} />
          </button>
          <button className="ai-connect" title="Minimize (A)" aria-label="Minimize the AI DJ" onClick={toggleAI}>
            <Icon name="chevronsRight" size={14} />
          </button>
        </div>
      </div>

      <NowCard />
      {ui?.following && (
        <div className="next-card following">
          <div className="next-label">
            <span>You're mixing</span>
            <span className="next-src">you</span>
          </div>
          <div className="next-track">{ui.following}</div>
        </div>
      )}

      {armed && !ui?.following && (
        <div className="next-card" title={armed.notes || undefined}>
          <div className="next-label">
            <span>Next mix</span>
            <span className="next-src">{armed.source === "auto" ? "auto" : "AI"}</span>
            <MixCountdown />
          </div>
          <div className="next-track">{trackName(byId.get(armed.to))}</div>
          <div className="next-plan">
            <span>{armed.resolved.style.replace("_", " ")}</span>
            <span>{armed.resolved.length_bars} bars</span>
            <span>out @ {armed.resolved.mix_out_bar + 1}</span>
            <span>in @ {armed.resolved.mix_in_bar + 1}</span>
            {!armed.resolved.tempo_synced && <span>no sync</span>}
          </div>
          {armed.notes && <div className="next-notes">{armed.notes}</div>}
        </div>
      )}

      <div className="feed" ref={feed}>
        {!chatted && (
          <div className="welcome">
            <div className="welcome-title">What should we play?</div>
            {ui && !ui.agent_available && (
              <button className="welcome-connect" onClick={() => setShowConnect(true)}>
                <Icon name="plug" size={14} /> Connect an AI
              </button>
            )}
            {!playing && (
              <div className="preset-grid">
                {presets.map((p) => (
                  <button key={p.title} className="preset" onClick={() => submit(p.brief)}>
                    <b>{p.title}</b>
                  </button>
                ))}
              </div>
            )}
          </div>
        )}
        {blocks.map((b, i) => {
          if (b.t === "activity") return <Activity key={`a${b.key}`} items={b.items} />;
          if (b.t === "you" || b.t === "ai")
            return (
              <div key={i} className={`bubble ${b.t}`} title={hhmm(b.e.ts)}>
                {b.t === "ai" ? linked(b.e.text) : b.e.text}
              </div>
            );
          if (b.t === "say")
            return (
              <div key={i} className="say-card">
                <span className="say-mark">
                  <Icon name="note" size={12} />
                </span>
                <span>{linked(b.e.text)}</span>
              </div>
            );
          if (b.t === "error")
            return (
              <div key={i} className="ev error">
                <span className="ev-icon">
                  <Icon name="alert" size={13} />
                </span>
                <span className="ev-text">{b.e.text}</span>
              </div>
            );
          return (
            <div key={i} className={`ev ${"now" in b && b.now ? "now" : ""}`}>
              <span className="ev-text">{linked(b.e.text.replace(/^[▶■] /, ""))}</span>
              <span className="ev-time">{hhmm(b.e.ts)}</span>
            </div>
          );
        })}
        {ui?.agent_running && (
          <div className="bubble ai thinking">
            <span className="typing">
              <i />
              <i />
              <i />
            </span>
          </div>
        )}
      </div>

      <div className="composer">
        {(
          <div className="quick">
            {QUICK.filter((q) => q.instant || !ui?.agent_running).map((q) => (
              <button
                key={q.label}
                className="quick-chip"
                onClick={() => (q.instant ? q.instant().catch((e) => toast(String(e))) : submit(q.label))}
              >
                {q.label}
              </button>
            ))}
            {!ui?.agent_running &&
              mine.map((q) => (
                <button
                  key={`m:${q}`}
                  className="quick-chip mine"
                  title={`${q}\nRight-click to remove`}
                  onClick={() => submit(q)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    const before = mine;
                    saveMine(mine.filter((x) => x !== q));
                    toast(`Removed “${q}”`, { label: "Undo", run: () => saveMine(before) });
                  }}
                >
                  {q.length > 28 ? `${q.slice(0, 27)}…` : q}
                </button>
              ))}
            {text.trim() && !mine.includes(text.trim()) && (
              <button className="quick-chip add" title="Keep what you typed as a one-tap request" onClick={() => saveMine([...mine, text.trim()].slice(-8))}>
                <Icon name="plus" size={11} />
              </button>
            )}
          </div>
        )}
        {songHints.length > 0 && (
          <div className="song-hints">
            {songHints.map((t) => (
              <button
                key={t.id}
                className="song-hint"
                title={t.artist}
                onClick={() => {
                  setText(`play ${t.title}${playing ? " next" : ""}`);
                  document.querySelector<HTMLTextAreaElement>(".composer textarea")?.focus();
                }}
              >
                <Icon name="note" size={11} />
                {t.title}
              </button>
            ))}
          </div>
        )}
        <div className="input-wrap">
          <textarea
            autoFocus
            placeholder={playing ? "Chat with your AI DJ — “Play High On Life next”, “more energy”…" : "Chat with your AI DJ — “Liquid DnB, mellow to rolling”…"}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              // Tab takes the first song suggestion
              if (e.key === "Tab" && !e.shiftKey && songHints.length) {
                e.preventDefault();
                setText(`play ${songHints[0].title}${playing ? " next" : ""}`);
                return;
              }
              // Escape leaves the box (the deck keys work again)
              if (e.key === "Escape" && !text) {
                e.currentTarget.blur();
                return;
              }
              // ↑ in an empty box brings back the last thing you asked, to tweak and resend
              if (e.key === "ArrowUp" && !text) {
                const last = [...log].reverse().find((x) => x.kind === "you");
                if (last) {
                  e.preventDefault();
                  setText(last.text);
                  const t = e.currentTarget;
                  requestAnimationFrame(() => {
                    t.style.height = "auto";
                    t.style.height = `${Math.min(t.scrollHeight, 96)}px`;
                    t.setSelectionRange(t.value.length, t.value.length);
                  });
                }
                return;
              }
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                submit(text);
              }
            }}
            rows={2}
            onInput={(e) => {
              const t = e.currentTarget;
              t.style.height = "auto";
              t.style.height = `${Math.min(t.scrollHeight, 96)}px`;
            }}
          />
          {ui?.agent_running ? (
            <button className="send stop" title="Stop the AI" onClick={() => api.aiStop()}>
              <Icon name="stop" size={12} />
            </button>
          ) : (
            <button className="send" title="Send (Enter)" disabled={!text.trim()} onClick={() => submit(text)}>
              <Icon name="send" size={15} />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
