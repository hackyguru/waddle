import { useEffect } from "react";
import { createPortal } from "react-dom";
import { create } from "zustand";
import { api, useStore } from "../lib/api";
import { quickTransition } from "./Mixer";
import { usePalette } from "./Palette";
import { useLayout } from "../lib/layout";

export const useKeysHelp = create<{ open: boolean }>(() => ({ open: false }));

/** Keyboard DJing: home-row keys for each deck, held cue like a CDJ. */
export const SHORTCUTS: [string, string][] = [
  ["F", "Play / pause deck 1"],
  ["J", "Play / pause deck 2"],
  ["D", "Cue deck 1 (hold)"],
  ["K", "Cue deck 2 (hold)"],
  ["S", "Sync deck 1"],
  ["L", "Sync deck 2"],
  ["T", "Quick transition"],
  ["H", "Hide / show the library"],
  ["⌘K", "Search songs and actions"],
  ["⌘,", "Preferences"],
  ["?", "These shortcuts"],
];

const typing = (el: EventTarget | null) => {
  const e = el as HTMLElement | null;
  return !!e && (e.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(e.tagName));
};
const loaded = (n: number) => !!useStore.getState().ui?.engine.decks[n].track_id;

export function useDeckKeys() {
  useEffect(() => {
    const held = new Set<number>();
    const down = (e: KeyboardEvent) => {
      if (typing(e.target) || e.metaKey || e.ctrlKey || e.altKey) return;
      // a dialog is open: its own keys win
      if (usePalette.getState().open || document.querySelector(".modal-bg")) return;
      const k = e.key.toLowerCase();
      if (e.key === "?") {
        e.preventDefault();
        useKeysHelp.setState((s) => ({ open: !s.open }));
        return;
      }
      if (e.key === "Escape" && useKeysHelp.getState().open) return useKeysHelp.setState({ open: false });
      if (e.repeat) return;
      const deck = { f: 0, j: 1, d: 0, k: 1, s: 0, l: 1 }[k];
      if (k === "h") {
        e.preventDefault();
        useLayout.setState((s) => ({ lib: !s.lib }));
        return;
      }
      if (k === "t") {
        e.preventDefault();
        quickTransition();
        return;
      }
      if (deck == null || !loaded(deck)) return;
      e.preventDefault();
      if (k === "f" || k === "j") {
        const d = useStore.getState().ui!.engine.decks[deck];
        (d.playing ? api.pause(deck) : api.play(deck)).catch(() => {});
      } else if (k === "d" || k === "k") {
        held.add(deck);
        api.deckCue(deck, true).catch(() => {});
      }
      else api.deckSync(deck).catch(() => {});
    };
    const up = (e: KeyboardEvent) => {
      const k = e.key.toLowerCase();
      // always release a held cue, even if focus moved into a text field meanwhile
      const n = k === "d" ? 0 : k === "k" ? 1 : -1;
      if (n >= 0 && held.delete(n)) api.deckCue(n, false).catch(() => {});
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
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
        <div className="keys-grid">
          {SHORTCUTS.map(([k, what]) => (
            <div key={k} className="keys-row">
              <kbd>{k}</kbd>
              <span>{what}</span>
            </div>
          ))}
        </div>
      </div>
    </div>,
    document.body,
  );
}
