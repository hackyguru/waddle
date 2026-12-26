import { type ReactNode, useEffect, useRef, useState } from "react";
import { create } from "zustand";
import { api, importFolderDialog, nSongs, toast, useStore } from "../lib/api";
import { Icon, type IconName } from "./ui";

const KEY = "waddle.welcomed";
const seen = () => {
  try {
    return !!localStorage.getItem(KEY);
  } catch {
    return true; // can't be remembered: don't greet on every launch
  }
};
/** The tour for new DJs: opens by itself once, then from Preferences or the palette. */
export const useWelcome = create<{ open: boolean }>(() => ({ open: !seen() }));

const bars = (seed: number, n: number) => Array.from({ length: n }, (_, i) => 0.25 + 0.75 * Math.abs(Math.sin(i * 0.55 + seed) * Math.cos(i * 0.21 + seed * 2)));

function Wave({ seed, color, from = 0, to = 1 }: { seed: number; color: string; from?: number; to?: number }) {
  const n = 56;
  return (
    <svg viewBox={`0 0 ${n * 6} 48`} preserveAspectRatio="none">
      {bars(seed, n).map((h, i) => {
        const on = i / n >= from && i / n <= to;
        return <rect key={i} x={i * 6 + 1} y={24 - h * 22} width={4} height={h * 44} rx={2} fill={color} opacity={on ? 1 : 0.18} />;
      })}
    </svg>
  );
}

function Tile({ icon, color, name }: { icon: IconName; color: string; name: string }) {
  return (
    <span className="wl-tile">
      <i style={{ background: color, color: color === "#e2e2dc" ? "#111" : "#fff" }}>
        <Icon name={icon} size={18} />
      </i>
      {name}
    </span>
  );
}

type Slide = { title: string; text: string; art: ReactNode; action?: ReactNode };

/** AI choices offered on first setup; "none" is the skip (manual DJing) option. */
type AiProvider = "opencode" | "claude" | "openai" | "openai_compatible" | "none";
const AI_OPTIONS: { value: AiProvider; label: string }[] = [
  { value: "opencode", label: "OpenCode" },
  { value: "claude", label: "Claude Code" },
  { value: "openai", label: "OpenAI API" },
  { value: "openai_compatible", label: "OpenAI-compatible endpoint" },
  { value: "none", label: "No AI (skip)" },
];
type ConnInfo = Awaited<ReturnType<typeof api.connectionInfo>>;

export function Welcome() {
  const open = useWelcome((s) => s.open);
  return open ? <Carousel /> : null;
}

function Carousel() {
  const [i, setI] = useState(0);
  const songs = useStore((s) => s.ui?.library_total ?? 0);
  const box = useRef<HTMLDivElement>(null);
  const close = () => {
    try {
      localStorage.setItem(KEY, "1");
    } catch {
      /* not remembered */
    }
    useWelcome.setState({ open: false });
  };

  // first-setup AI choice: loading settings up front, saving on every pick so
  // closing the tour (Skip, Esc, Start) keeps the selection
  const [provider, setProvider] = useState<AiProvider | null>(null);
  const [conn, setConn] = useState<ConnInfo | null>(null);
  const [savingAi, setSavingAi] = useState(false);
  const knownProvider = (p: string): AiProvider =>
    AI_OPTIONS.some((o) => o.value === p) ? (p as AiProvider) : "claude";
  useEffect(() => {
    api
      .getSettings()
      .then((s) => setProvider(knownProvider(s.ai.provider)))
      .catch(() => {});
    api
      .connectionInfo()
      .then(setConn)
      .catch(() => {});
  }, []);
  const chooseAi = async (p: AiProvider) => {
    if (savingAi) return;
    setProvider(p);
    setSavingAi(true);
    try {
      const s = await api.getSettings();
      s.ai.provider = p;
      await api.saveSettings(s);
      api
        .connectionInfo()
        .then(setConn)
        .catch(() => {});
    } catch (e) {
      toast(String(e));
      api
        .getSettings()
        .then((s) => setProvider(knownProvider(s.ai.provider)))
        .catch(() => {});
    } finally {
      setSavingAi(false);
    }
  };
  const aiReady = (v: AiProvider) =>
    !!conn &&
    ((v === "opencode" && !!conn.opencode_path) ||
      (v === "claude" && !!conn.claude_path) ||
      (v === "openai" && conn.openai_configured) ||
      (v === "openai_compatible" && conn.openai_compatible_configured));
  const aiStatus = (v: AiProvider) => {
    if (!conn) return "";
    if (v === "none") return "skip";
    if (aiReady(v)) return v === "openai" || v === "openai_compatible" ? "configured" : "found";
    return v === "openai" || v === "openai_compatible" ? "not set up" : "not found";
  };
  const openPrefsAi = () => {
    close();
    useStore.setState({ prefsTab: "ai", showPrefs: true });
  };
  const providerLabel = provider ? (AI_OPTIONS.find((o) => o.value === provider)?.label ?? "") : "";
  const aiAction: ReactNode = !provider ? (
    <span className="wl-ai-note">Checking your AI setup…</span>
  ) : savingAi ? (
    <span className="wl-ai-note">Saving…</span>
  ) : provider === "none" ? (
    <span className="wl-ai-note">No AI selected — mix manually, change anytime in Preferences</span>
  ) : aiReady(provider) ? (
    <span className="wl-ok">
      <Icon name="check" size={14} /> {providerLabel} is ready
    </span>
  ) : provider === "openai" || provider === "openai_compatible" ? (
    <button className="btn" onClick={openPrefsAi}>
      <Icon name="plug" size={14} /> Set up in Preferences
    </button>
  ) : (
    <span className="wl-ai-note">{providerLabel} not found on this PC — install it or pick another</span>
  );

  const slides: Slide[] = [
    {
      title: "Welcome to Waddle",
      text: "Two decks, your music, and an AI that can DJ it.",
      art: (
        <div className="wl-hello">
          <Wave seed={1} color="#38bdf8" />
          <img src="/penguin.svg" alt="" />
          <Wave seed={4} color="#f472b6" />
        </div>
      ),
    },
    {
      title: "Add your music",
      text: "Waddle finds the tempo, key and structure of every song.",
      art: (
        <div className="wl-songs">
          {[
            ["#f97316", "#7c2d12", "124", "8A"],
            ["#22d3ee", "#1e3a8a", "126", "9A"],
            ["#a3e635", "#14532d", "122", "7A"],
          ].map(([a, b, bpm, key], k) => (
            <span key={key} style={{ animationDelay: `${k * 0.09}s` }}>
              <i style={{ background: `radial-gradient(circle at 35% 40%, ${a} 0 34%, ${b} 35%)` }} />
              <u />
              <b>{bpm}</b>
              <em>{key}</em>
            </span>
          ))}
        </div>
      ),
      action: (
        <button className="btn" onClick={() => importFolderDialog()}>
          <Icon name="folderAdd" size={14} /> {songs ? `${nSongs(songs)} · Add more` : "Add a folder"}
        </button>
      ),
    },
    {
      title: "Choose your AI",
      text: "Pick an AI to drive the DJ, or skip and mix manually. Change anytime in Preferences.",
      art: (
        <div className="wl-ai" role="radiogroup" aria-label="AI provider">
          {AI_OPTIONS.map((o) => (
            <button
              key={o.value}
              type="button"
              role="radio"
              aria-checked={provider === o.value}
              className={`wl-ai-opt ${provider === o.value ? "on" : ""}`}
              onClick={() => chooseAi(o.value)}
              disabled={savingAi}
            >
              <span className="wl-ai-name">{o.label}</span>
              <span className={`wl-ai-status ${aiReady(o.value) ? "ok" : ""}`}>{aiStatus(o.value)}</span>
            </button>
          ))}
        </div>
      ),
      action: aiAction,
    },
    {
      title: "Or mix it yourself",
      text: "Put a flag where the mix should start, then pick a transition.",
      art: (
        <div className="wl-mix">
          <Wave seed={2} color="#38bdf8" to={0.66} />
          <Wave seed={5} color="#f472b6" from={0.46} />
          <span className="wl-flag">
            <Icon name="flag" size={12} /> Mix here
          </span>
        </div>
      ),
    },
    {
      title: "Let people hear it",
      text: "Record your mix, or go live with the buttons at the top.",
      art: (
        <div className="wl-tiles">
          <Tile icon="waves" color="#ef4444" name="Record" />
          <Tile icon="radio" color="#e2e2dc" name="Logos radio" />
          <Tile icon="video" color="#5000ff" name="Mixcloud" />
          <Tile icon="video" color="#9146ff" name="Twitch" />
          <Tile icon="video" color="#e62117" name="YouTube" />
        </div>
      ),
    },
  ];
  const last = i === slides.length - 1;
  const go = (n: number) => setI(Math.max(0, Math.min(slides.length - 1, n)));
  const next = () => (last ? close() : go(i + 1));

  // the keyboard belongs to the tour while it's open (the decks' keys would play music)
  const keys = useRef<(e: KeyboardEvent) => void>(() => {});
  keys.current = (e) => {
    e.stopPropagation();
    if (e.metaKey || e.ctrlKey) return;
    if (e.key === "Escape") close();
    else if (e.key === "ArrowRight") go(i + 1);
    else if (e.key === "ArrowLeft") go(i - 1);
    else if (e.key === "Tab") {
      const all = [...(box.current?.querySelectorAll<HTMLElement>(".wl-slide.on button, .wl-foot button") ?? [])];
      const at = all.indexOf(document.activeElement as HTMLElement);
      all[(at + (e.shiftKey ? all.length - 1 : 1)) % all.length]?.focus();
    } else if ((e.key === "Enter" || e.key === " ") && box.current?.contains(document.activeElement)) return; // presses the focused button
    e.preventDefault();
  };
  useEffect(() => {
    const f = (e: KeyboardEvent) => keys.current(e);
    window.addEventListener("keydown", f, true);
    box.current?.querySelector<HTMLElement>(".wl-next")?.focus();
    return () => window.removeEventListener("keydown", f, true);
  }, []);

  return (
    <div className="modal-bg">
      <div className="modal welcome" role="dialog" aria-modal="true" aria-label={slides[i].title} ref={box}>
        <div className="wl-track" style={{ transform: `translateX(${-100 * i}%)` }}>
          {slides.map((s, k) => (
            <section key={s.title} className={`wl-slide ${k === i ? "on" : ""}`} aria-hidden={k !== i} inert={k !== i}>
              <div className="wl-art">{s.art}</div>
              <h2>{s.title}</h2>
              <p>{s.text}</p>
              <div className="wl-action">{s.action}</div>
            </section>
          ))}
        </div>
        <div className="wl-foot">
          <button className="wl-skip" onClick={i ? () => go(i - 1) : close}>
            {i ? "Back" : "Skip"}
          </button>
          <div className="wl-dots">
            {slides.map((s, k) => (
              <button key={s.title} className={k === i ? "on" : ""} aria-label={s.title} aria-current={k === i} onClick={() => go(k)} />
            ))}
          </div>
          <button className="btn primary wl-next" onClick={next}>
            {last ? "Start" : "Next"}
          </button>
        </div>
      </div>
    </div>
  );
}
