import { useEffect } from "react";
import { createPortal } from "react-dom";
import { create } from "zustand";
import { api, useStore } from "../lib/api";
import { quickTransition } from "./Mixer";
import { usePalette } from "./Palette";
import { toggleAI, useLayout, ZOOMS } from "../lib/layout";

export const useKeysHelp = create<{ open: boolean }>(() => ({ open: false }));

/** Keyboard DJing: home-row keys for each deck, held cue like a CDJ. */
export const SHORTCUTS: [string, [string, string][]][] = [
  [
    "Decks",
    [
      ["F", "Play / pause deck 1"],
      ["J", "Play / pause deck 2"],
      ["D", "Cue deck 1 (hold)"],
      ["K", "Cue deck 2 (hold)"],
      ["S", "Sync deck 1"],
      ["L", "Sync deck 2"],
      ["T", "Quick transition"],
    ],
  ],
  [
    "Library",
    [
      ["↑ ↓", "Move through songs"],
      ["⏎", "Load the selected song"],
      ["⇧1 ⇧2", "Load it on deck 1 / 2"],
      ["Q", "Add it to the AI Queue"],
      ["⌫", "Remove it from the list"],
      ["⌘A  ⇧↑↓", "Select all / more"],
      ["1–5", "Rate it / them (0 clears)"],
      ["⌘F  /", "Search the library"],
      ["H", "Hide / show the library"],
    ],
  ],
  [
    "App",
    [
      ["⌘K", "Search everything"],
      ["A", "Minimize / show the AI DJ"],
      ["⌘,", "Preferences"],
      ["⌘+ ⌘−", "Interface size (⌘0 resets)"],
      ["1–8 Q–I", "Sampler pads, when open"],
      ["?", "These shortcuts"],
    ],
  ],
];

/** Text entry has the keyboard; sliders, checkboxes and buttons don't. */
export const typing = (el: EventTarget | null) => {
  const e = el as HTMLElement | null;
  if (!e) return false;
  if (e.isContentEditable || e.tagName === "TEXTAREA" || e.tagName === "SELECT") return true;
  return e.tagName === "INPUT" && !/^(range|checkbox|radio|button|submit|color)$/.test((e as HTMLInputElement).type);
};
const loaded = (n: number) => !!useStore.getState().ui?.engine.decks[n].track_id;
/** Something else owns the keyboard: a dialog, menu, palette or the lyrics panel. */
export const overlayOpen = () => usePalette.getState().open || !!document.querySelector(".modal-bg, .stem-menu, .lyrics-panel, .pal-bg");

// physical keys, so the home-row layout works on any keyboard language
const DECK_KEYS: Record<string, [number, "play" | "cue" | "sync"]> = {
  KeyF: [0, "play"],
  KeyJ: [1, "play"],
  KeyD: [0, "cue"],
  KeyK: [1, "cue"],
  KeyS: [0, "sync"],
  KeyL: [1, "sync"],
};

export function useDeckKeys() {
  useEffect(() => {
    const held = new Set<number>();
    const releaseAll = () => {
      for (const n of held) api.deckCue(n, false).catch(() => {});
      held.clear();
    };
    const down = (e: KeyboardEvent) => {
      // with ⌘ / Ctrl held macOS never sends the letter's keyup: let go of any held cue now
      if (e.key === "Meta" || e.key === "Control") releaseAll();
      // ⌘+ / ⌘− / ⌘0: interface size
      if ((e.metaKey || e.ctrlKey) && !e.altKey && (e.key === "=" || e.key === "+" || e.key === "-" || e.key === "0")) {
        e.preventDefault();
        useLayout.setState((s) => {
          if (e.key === "0") return { zoom: 1 };
          const i = ZOOMS.indexOf(s.zoom);
          const j = Math.max(0, Math.min(ZOOMS.length - 1, (i < 0 ? ZOOMS.indexOf(1) : i) + (e.key === "-" ? -1 : 1)));
          return { zoom: ZOOMS[j] };
        });
        return;
      }
      // ⌘F (or / when not typing): the library search
      const slash = e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey && !typing(e.target);
      if ((slash || ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.code === "KeyF")) && !overlayOpen() && !useKeysHelp.getState().open) {
        e.preventDefault();
        useLayout.setState({ lib: true });
        const st = useStore.getState();
        if (st.view === "audius") st.setView("collection");
        // after the library has had a chance to appear
        setTimeout(() => {
          const el = document.querySelector<HTMLInputElement>(".browser-bar .search");
          el?.focus();
          el?.select();
        }, 30);
        return;
      }
      if (typing(e.target) || e.metaKey || e.ctrlKey || e.altKey) return;
      if (useKeysHelp.getState().open) {
        if (e.key === "Escape" || e.key === "?") {
          e.preventDefault();
          useKeysHelp.setState({ open: false });
        }
        return;
      }
      if (overlayOpen() || e.repeat) return;
      if (e.key === "?") {
        e.preventDefault();
        useKeysHelp.setState({ open: true });
        return;
      }
      if (e.shiftKey) return;
      if (e.code === "KeyH") {
        e.preventDefault();
        useLayout.setState((s) => ({ lib: !s.lib }));
        return;
      }
      if (e.code === "KeyA") {
        e.preventDefault();
        toggleAI();
        return;
      }
      if (e.code === "KeyT") {
        e.preventDefault();
        quickTransition();
        return;
      }
      const hit = DECK_KEYS[e.code];
      if (!hit || !loaded(hit[0])) return;
      const [deck, what] = hit;
      e.preventDefault();
      if (what === "play") {
        const d = useStore.getState().ui!.engine.decks[deck];
        (d.playing ? api.pause(deck) : api.play(deck)).catch(() => {});
      } else if (what === "cue") {
        held.add(deck);
        api.deckCue(deck, true).catch(() => {});
      } else api.deckSync(deck).catch(() => {});
    };
    const up = (e: KeyboardEvent) => {
      // always release a held cue, even if focus moved into a text field meanwhile
      const hit = DECK_KEYS[e.code];
      if (hit?.[1] === "cue" && held.delete(hit[0])) api.deckCue(hit[0], false).catch(() => {});
      if (e.key === "Meta" || e.key === "Control") releaseAll();
    };
    const hidden = () => document.hidden && releaseAll();
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", releaseAll);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", releaseAll);
      document.removeEventListener("visibilitychange", hidden);
      releaseAll();
    };
  }, []);
}

export function KeysHelp() {
  const open = useKeysHelp((s) => s.open);
  if (!open) return null;
  const close = () => useKeysHelp.setState({ open: false });
  return createPortal(
    <div className="pal-bg" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div className="pal keys-help">
        <div className="keys-head">Keyboard</div>
        <div className="keys-cols">
          {SHORTCUTS.map(([group, list]) => (
            <div key={group} className="keys-grid">
              <div className="keys-group">{group}</div>
              {list.map(([k, what]) => (
                <div key={k} className="keys-row">
                  <kbd>{k}</kbd>
                  <span>{what}</span>
                </div>
              ))}
            </div>
          ))}
        </div>
      </div>
    </div>,
    document.body,
  );
}
