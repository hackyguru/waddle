// The AI cursor: every action the AI takes (through the MCP tools) is acted out on screen —
// typing in search, dragging a track onto a deck, pressing PLAY, turning knobs during a mix.
// Display only: the backend applies each change immediately (fire-and-forget gestures);
// the animation trails behind it and coalesces if the AI fires faster than it shows.
import { useEffect } from "react";
import { useSamplerOpen } from "./Sampler";
import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api, useStore } from "../lib/api";
import { searchAudius } from "../lib/audius";
import { Icon } from "./ui";

type Action = {
  id: number;
  kind: "search" | "drag" | "click" | "point" | "audius_search" | "audius_add" | "archive_search" | "archive_add" | "jamendo_search" | "jamendo_add" | "youtube_search" | "youtube_add" | "stems";
  audius_id?: string;
  archive_id?: string;
  jamendo_id?: string;
  youtube_id?: string;
  now?: boolean;
  label: string;
  query?: string;
  track_id?: number;
  title?: string;
  deck?: number;
  target?: string;
};

type CursorState = {
  x: number;
  y: number;
  visible: boolean;
  label: string;
  carry: string | null;
  press: boolean;
};

const useCursor = create<CursorState>(() => ({
  x: window.innerWidth * 0.75,
  y: window.innerHeight * 0.75,
  visible: false,
  label: "",
  carry: null,
  press: false,
}));

const queue: Action[] = [];
let busy = false;
let lastActivity = 0;
let savedSearch: string | null = null;
let savedView: string | null = null;
/** What the cursor itself last set, so the idle-restore only touches its own changes. */
let cursorSearch: string | null = null;
let cursorView: string | null = null;
/** The AI cursor has the library on a view of its own (to be put back). */
export const borrowedView = () => savedView;

const REDUCED_MOTION = typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, REDUCED_MOTION ? 0 : ms));
// animation frames stop while the window is hidden: never wait on one for long
const frame = () => new Promise((r) => {
  requestAnimationFrame(() => r(null));
  setTimeout(() => r(null), 60);
});
const $ = (sel: string) => document.querySelector(sel) as HTMLElement | null;
const ease = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);

function centerOf(el: HTMLElement, dx = 0) {
  const r = el.getBoundingClientRect();
  return { x: r.left + Math.min(r.width / 2, dx || r.width / 2), y: r.top + r.height / 2 };
}

async function moveTo(x: number, y: number, ms?: number) {
  const s = useCursor.getState();
  const dist = Math.hypot(x - s.x, y - s.y);
  const dur = ms ?? Math.min(750, 250 + dist * 0.5);
  const x0 = s.x;
  const y0 = s.y;
  const t0 = performance.now();
  useCursor.setState({ visible: true });
  for (;;) {
    const t = Math.min(1, (performance.now() - t0) / dur);
    const k = ease(t);
    useCursor.setState({ x: x0 + (x - x0) * k, y: y0 + (y - y0) * k });
    if (t >= 1) break;
    await frame();
  }
}

async function moveToEl(el: HTMLElement | null, dx = 0) {
  if (!el) return;
  const p = centerOf(el, dx);
  await moveTo(p.x, p.y);
}

async function click() {
  useCursor.setState({ press: true });
  await sleep(120);
  useCursor.setState({ press: false });
}

function flash(el: HTMLElement | null) {
  if (!el) return;
  el.classList.add("ai-hit");
  setTimeout(() => el.classList.remove("ai-hit"), 700);
}

function cursorSetView(v: string) {
  cursorView = v;
  useStore.getState().setView(v as never);
}

async function typeInSearch(text: string) {
  const st = useStore.getState();
  if (savedSearch == null) savedSearch = st.search;
  if (st.view !== "collection") {
    if (savedView == null) savedView = st.view;
    await moveToEl($('[data-ai="view:collection"]'));
    await click();
    cursorSetView("collection");
    await sleep(120);
  }
  const input = $('[data-ai="search"]');
  await moveToEl(input, 60);
  await click();
  input?.classList.add("ai-typing");
  useStore.getState().setSearch("");
  for (let i = 1; i <= text.length; i++) {
    useStore.getState().setSearch(text.slice(0, i));
    await sleep(text.length > 24 ? 18 : 35);
  }
  input?.classList.remove("ai-typing");
  cursorSearch = text;
  await sleep(200);
}

function visibleRow(id: number): HTMLElement | null {
  const row = $(`[data-track-row="${id}"]`);
  const body = $(".tbody");
  if (!row || !body) return null;
  const r = row.getBoundingClientRect();
  const b = body.getBoundingClientRect();
  return r.top >= b.top - 2 && r.bottom <= b.bottom + 2 ? row : null;
}

async function findRow(a: Action): Promise<HTMLElement | null> {
  if (a.track_id == null) return null;
  let row = useStore.getState().view === "collection" ? visibleRow(a.track_id) : null;
  if (!row) {
    const t = useStore.getState().byId.get(a.track_id);
    await typeInSearch(t?.title ?? a.title ?? "");
    for (let i = 0; i < 20 && !row; i++) {
      await frame();
      row = visibleRow(a.track_id);
    }
  }
  return row;
}

async function perform(a: Action) {
  useCursor.setState({ label: a.label, visible: true });
  switch (a.kind) {
    case "search":
      await typeInSearch(a.query ?? "");
      await sleep(350);
      break;
    case "drag": {
      const row = await findRow(a);
      if (row) {
        await moveToEl(row, 120);
        await click();
        row.classList.add("ai-grab");
        setTimeout(() => row.classList.remove("ai-grab"), 900);
      }
      useCursor.setState({ press: true, carry: a.title ?? "Track" });
      const target =
        a.target === "ai-queue"
          ? $('[data-ai="view:queue"]')
          : a.now
            ? $(`[data-drop="deck:${a.deck}"] .deck-head`) ?? $(`[data-drop="deck:${a.deck}"]`)
            : $(`[data-drop="queue:${a.deck}"]`) ?? $(`[data-drop="deck:${a.deck}"]`);
      target?.classList.add("ai-hover");
      await moveToEl(target, a.target === "ai-queue" ? 0 : 160);
      await sleep(180);
      target?.classList.remove("ai-hover");
      flash(target);
      break;
    }
    case "stems": {
      const row = await findRow(a);
      const btn = row?.querySelector('[data-ai="stems"]') as HTMLElement | null;
      row?.classList.add("ai-hover");
      await moveToEl(btn ?? row, 60);
      await sleep(120);
      await click();
      flash(btn ?? row);
      row?.classList.remove("ai-hover");
      await sleep(250);
      break;
    }
    case "click": {
      if (a.target?.startsWith("sampler:") && !useSamplerOpen.getState().open) {
        // show the pads it's about to press
        useSamplerOpen.setState({ open: true });
        await sleep(150);
      }
      const el = $(`[data-ai="${a.target}"]`) ?? (a.target?.startsWith("dq-clear:") ? $(`[data-drop="queue:${a.target.split(":")[1]}"]`) : null);
      await moveToEl(el);
      await sleep(120);
      await click();
      flash(el);
      break;
    }
    case "audius_search": {
      useStore.setState({ audiusSrc: "audius" });
      const st = useStore.getState();
      if (st.view !== "audius") {
        if (savedView == null) savedView = st.view;
        await moveToEl($('[data-ai="view:audius"]'));
        await click();
        cursorSetView("audius");
        await sleep(150);
      }
      const input = $('[data-ai="audius-search"]');
      await moveToEl(input, 60);
      await click();
      input?.classList.add("ai-typing");
      const q = a.query ?? "";
      for (let i = 1; i <= q.length; i++) {
        useStore.setState({ audiusQuery: q.slice(0, i) });
        await sleep(q.length > 24 ? 18 : 35);
      }
      input?.classList.remove("ai-typing");
      searchAudius(q, true);
      for (let i = 0; i < 60 && useStore.getState().audiusFor !== q.trim(); i++) await sleep(100);
      await sleep(300);
      break;
    }
    case "audius_add": {
      useStore.setState({ audiusSrc: "audius" });
      if (useStore.getState().view !== "audius") {
        if (savedView == null) savedView = useStore.getState().view;
        cursorSetView("audius");
        await sleep(150);
      }
      const row = $(`[data-audius-row="${a.audius_id}"]`);
      row?.scrollIntoView({ block: "nearest" });
      const btn = row?.querySelector('[data-ai="audius-add"]') as HTMLElement | null;
      await moveToEl(btn ?? row);
      await sleep(100);
      await click();
      flash(btn ?? row);
      break;
    }
    case "archive_search":
    case "jamendo_search": {
      const src = a.kind === "archive_search" ? "ia" : "jam";
      const st = useStore.getState();
      if (st.view !== "audius") {
        if (savedView == null) savedView = st.view;
        await moveToEl($('[data-ai="view:audius"]'));
        await click();
        cursorSetView("audius");
        await sleep(150);
      }
      useStore.setState({ audiusSrc: src });
      const chip = $(`[data-ai="src-${src}"]`);
      if (chip) {
        await moveToEl(chip, 60);
        await click();
        await sleep(150);
      }
      const input = $('[data-ai="audius-search"]');
      await moveToEl(input, 60);
      await click();
      input?.classList.add("ai-typing");
      const q = a.query ?? "";
      for (let i = 1; i <= q.length; i++) {
        useStore.setState({ audiusQuery: q.slice(0, i) });
        await sleep(q.length > 24 ? 18 : 35);
      }
      input?.classList.remove("ai-typing");
      searchAudius(q, true, src, useStore.getState().audiusSamples ? 1 : 30);
      for (let i = 0; i < 60 && useStore.getState().audiusFor !== q.trim(); i++) await sleep(100);
      await sleep(300);
      break;
    }
    case "archive_add":
    case "jamendo_add": {
      const id = a.kind === "archive_add" ? a.archive_id : a.jamendo_id;
      if (useStore.getState().view !== "audius") {
        if (savedView == null) savedView = useStore.getState().view;
        cursorSetView("audius");
        await sleep(150);
      }
      const row = $(`[data-audius-row="${id}"]`);
      const chip = $(`[data-ai="src-${a.kind === "archive_add" ? "ia" : "jam"}"]`);
      if (chip) {
        await moveToEl(chip, 60);
        await click();
        await sleep(150);
      }
      if (row) useStore.setState({ audiusSrc: a.kind === "archive_add" ? "ia" : "jam" });
      row?.scrollIntoView({ block: "nearest" });
      const btn = row?.querySelector('[data-ai="audius-add"]') as HTMLElement | null;
      await moveToEl(btn ?? row);
      await sleep(100);
      await click();
      flash(btn ?? row);
      break;
    }
    case "youtube_search": {
      const st = useStore.getState();
      if (st.view !== "audius") {
        if (savedView == null) savedView = st.view;
        await moveToEl($('[data-ai="view:audius"]'));
        await click();
        cursorSetView("audius");
        await sleep(150);
      }
      useStore.setState({ audiusSrc: "yt" });
      const chip = $(`[data-ai="src-yt"]`);
      if (chip) {
        await moveToEl(chip, 60);
        await click();
        await sleep(150);
      }
      const input = $('[data-ai="audius-search"]');
      await moveToEl(input, 60);
      await click();
      input?.classList.add("ai-typing");
      const q = a.query ?? "";
      for (let i = 1; i <= q.length; i++) {
        useStore.setState({ audiusQuery: q.slice(0, i) });
        await sleep(q.length > 24 ? 18 : 35);
      }
      input?.classList.remove("ai-typing");
      searchAudius(q, true, "yt", useStore.getState().audiusSamples ? 1 : 30);
      for (let i = 0; i < 60 && useStore.getState().audiusFor !== q.trim(); i++) await sleep(100);
      await sleep(300);
      break;
    }
    case "youtube_add": {
      if (useStore.getState().view !== "audius") {
        if (savedView == null) savedView = useStore.getState().view;
        cursorSetView("audius");
        await sleep(150);
      }
      const row = $(`[data-audius-row="${a.youtube_id}"]`);
      const chip = $(`[data-ai="src-yt"]`);
      if (chip) {
        await moveToEl(chip, 60);
        await click();
        await sleep(150);
      }
      if (row) useStore.setState({ audiusSrc: "yt" });
      row?.scrollIntoView({ block: "nearest" });
      const btn = row?.querySelector('[data-ai="audius-add"]') as HTMLElement | null;
      await moveToEl(btn ?? row);
      await sleep(100);
      await click();
      flash(btn ?? row);
      break;
    }
    case "point": {
      await moveToEl($(`[data-ai="${a.target}"]`));
      await sleep(700);
      break;
    }
  }
}

async function pump() {
  if (busy) return;
  busy = true;
  while (queue.length) {
    // Display-only now (the backend no longer waits): if the AI fires faster than the
    // animation, drop stale moves so the cursor trails the latest action, not history.
    while (queue.length > 2) queue.shift();
    const a = queue.shift()!;
    // if the human changed search/view since the cursor last set them, re-baseline what idle-restore returns to
    if (cursorSearch != null && useStore.getState().search !== cursorSearch) savedSearch = useStore.getState().search;
    if (cursorView != null && useStore.getState().view !== cursorView) savedView = useStore.getState().view;
    if (document.hidden) {
      // nobody can see it: skip acting it out (the backend already applied it)
      continue;
    }
    try {
      await perform(a);
    } catch (e) {
      console.warn("ai cursor", e);
    } finally {
      // display only: the change already landed before the animation
      await sleep(40);
      useCursor.setState({ press: false, carry: null });
      await sleep(80);
      lastActivity = performance.now();
    }
  }
  busy = false;
}

const PARAMS = ["volume", "eq_low", "eq_mid", "eq_high", "filter"] as const;

/** While the engine runs an AI transition, the cursor rides the control that's moving most. */
function useFollowMix() {
  useEffect(() => {
    let raf = 0;
    let prev: number[] | null = null;
    const activity = new Map<string, number>();
    let grabbing = false;
    let beat = 0;
    const loop = () => {
      raf = requestAnimationFrame(loop);
      const ui = useStore.getState().ui;
      const tr = ui?.engine.transition;
      const now = performance.now();
      // heartbeat: frames only run while the window is actually on screen
      if (now - beat > 500) {
        beat = now;
        api.aiCursorAlive().catch(() => {});
      }
      if (busy || queue.length || !ui || !tr || tr.state !== "running") {
        prev = null;
        activity.clear();
        if (grabbing) {
          grabbing = false;
          useCursor.setState({ press: false });
          lastActivity = now;
        }
        if (!busy && !queue.length && useCursor.getState().visible && now - lastActivity > 3500) {
          useCursor.setState({ visible: false });
          if (savedSearch != null) {
            // only restore if the cursor's own text is still showing (the human may have typed since)
            if (useStore.getState().search === cursorSearch) useStore.getState().setSearch(savedSearch);
            savedSearch = null;
            cursorSearch = null;
          }
          if (savedView != null) {
            if (useStore.getState().view === cursorView) useStore.getState().setView(savedView as never);
            savedView = null;
            cursorView = null;
          }
        }
        return;
      }
      const vals: number[] = [];
      for (const d of [0, 1]) for (const p of PARAMS) vals.push((ui.engine.decks[d] as unknown as Record<string, number>)[p]);
      if (prev) {
        vals.forEach((v, i) => {
          const key = `${i < PARAMS.length ? 0 : 1}:${PARAMS[i % PARAMS.length]}`;
          activity.set(key, (activity.get(key) ?? 0) * 0.96 + Math.abs(v - prev![i]));
        });
      }
      prev = vals;
      let best: string | null = null;
      let bestV = 0.004;
      for (const [k, v] of activity) if (v > bestV) [best, bestV] = [k, v];
      const label = `Mixing · ${tr.style.replace("_", " ")}`;
      if (!best) {
        if (useCursor.getState().label !== label) useCursor.setState({ label });
        return;
      }
      const el = $(`[data-ai="ctl:${best}"]`);
      if (!el) return;
      const p = centerOf(el);
      const s = useCursor.getState();
      grabbing = true;
      lastActivity = now;
      useCursor.setState({ x: s.x + (p.x - s.x) * 0.12, y: s.y + (p.y - s.y) * 0.12, visible: true, press: true, label });
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);
}

export function AICursor() {
  const c = useCursor();
  useEffect(() => {
    const sub = listen<Action>("ai://action", (e) => {
      queue.push(e.payload);
      pump();
    });
    return () => void sub.then((u) => u());
  }, []);
  useFollowMix();
  return (
    <div aria-hidden="true" className={`ai-cursor ${c.visible ? "on" : ""} ${c.press ? "press" : ""}`} style={{ transform: `translate(${c.x}px, ${c.y}px)` }}>
      {/* a pointing hand: the fingertip (9, 1.5) is the exact spot it acts on */}
      <svg width="24" height="28" viewBox="0 0 24 28" className="ai-arrow ai-hand">
        <path
          d="M9 1.5C10.4 1.5 11.2 2.4 11.2 3.8L11.2 10.4C11.6 9.6 12.4 9.2 13.2 9.3C14.3 9.4 14.9 10.1 15 11C15.5 10.4 16.3 10.1 17.1 10.3C18.1 10.5 18.6 11.3 18.6 12.2C19.1 11.8 19.8 11.7 20.4 11.9C21.3 12.3 21.6 13.1 21.6 14L21.6 18.5C21.6 22.6 19 26 14.6 26L12.2 26C9.6 26 8 25 6.6 23.2L2.8 18.2C2.1 17.3 2.3 16.1 3.2 15.5C4.1 14.9 5.2 15.1 5.9 16L6.8 17.2L6.8 3.8C6.8 2.4 7.6 1.5 9 1.5Z"
          fill="#ffb347"
          stroke="#1a1206"
          strokeWidth="1.3"
          strokeLinejoin="round"
        />
        <path d="M11.2 10.4V15.2M15 11V15.4M18.6 12.2V15.6" stroke="#1a1206" strokeWidth="1.1" strokeLinecap="round" fill="none" opacity="0.75" />
      </svg>
      <div className="ai-tag">
        <b>AI DJ</b>
        {c.label && <span>{c.label}</span>}
      </div>
      {c.carry && (
        <div className="ai-carry">
          <Icon name="note" size={12} /> {c.carry}
        </div>
      )}
    </div>
  );
}
