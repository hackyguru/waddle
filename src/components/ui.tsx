import { type KeyboardEvent as RKeyboardEvent, ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  ArrowLeft,
  Search,
  Copy,
  Timer,
  Video,
  Palette,
  Info,
  AudioLines,
  ArrowRight,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  ChevronsLeft,
  ChevronsRight,
  Circle,
  CircleAlert,
  CircleDot,
  Eject,
  Flag,
  Ellipsis,
  FilePlus,
  FileOutput,
  FolderOpen,
  FolderPlus,
  Gauge,
  Headphones,
  LayoutGrid,
  ListMusic,
  ListPlus,
  Lock,
  MessageSquareText,
  Mic,
  Minus,
  Music,
  Pause,
  Pencil,
  Plug,
  Plus,
  Radio,
  Play,
  Repeat,
  Scissors,
  Settings,
  SkipForward,
  SlidersHorizontal,
  Sparkles,
  Square,
  Star,
  Trash2,
  Volume2,
  X,
  Zap,
} from "lucide-react";

/** The app's icons — all one set (Lucide line icons), so every control looks alike. */
const ICONS = {
  search: Search,
  clock: Timer,
  video: Video,
  palette: Palette,
  info: Info,
  copy: Copy,
  loop: Repeat,
  eject: Eject,
  mic: Mic,
  lyrics: MessageSquareText,
  note: Music,
  next: SkipForward,
  play: Play,
  pause: Pause,
  stop: Square,
  scissors: Scissors,
  more: Ellipsis,
  x: X,
  check: Check,
  zap: Zap,
  flag: Flag,
  sparkles: Sparkles,
  pencil: Pencil,
  trash: Trash2,
  right: ArrowRight,
  left: ArrowLeft,
  send: ArrowUp,
  down: ChevronDown,
  up: ChevronUp,
  chevronLeft: ChevronLeft,
  chevronRight: ChevronRight,
  chevronsLeft: ChevronsLeft,
  chevronsRight: ChevronsRight,
  headphones: Headphones,
  speaker: Volume2,
  settings: Settings,
  sliders: SlidersHorizontal,
  grid: LayoutGrid,
  folder: FolderOpen,
  fileAdd: FilePlus,
  share: FileOutput,
  folderAdd: FolderPlus,
  lock: Lock,
  star: Star,
  playlist: ListMusic,
  waves: AudioLines,
  plug: Plug,
  plus: Plus,
  minus: Minus,
  gauge: Gauge,
  queueAdd: ListPlus,
  alert: CircleAlert,
  radio: Radio,
  radioOn: CircleDot,
  radioOff: Circle,
} as const;

export type IconName = keyof typeof ICONS;

/** Filled where a solid shape reads better (transport buttons, stars, status dots). */
const FILLED: Partial<Record<IconName, true>> = { play: true, pause: true, stop: true };

/** Props that make a div act like a button for the keyboard: focusable, Enter / Space press it. */
export function pressable(onPress: () => void, role: "button" | "tab" = "button") {
  return {
    role,
    tabIndex: 0,
    // a mouse click shouldn't take the keyboard focus (Enter would then press this, not load the song)
    onMouseDown: (e: { preventDefault: () => void }) => e.preventDefault(),
    onKeyDown: (e: RKeyboardEvent) => {
      if ((e.key === "Enter" || e.key === " ") && e.target === e.currentTarget) {
        e.preventDefault();
        e.stopPropagation();
        onPress();
      }
    },
  };
}

export function Icon({ name, size = 14, filled, className }: { name: IconName; size?: number; filled?: boolean; className?: string }) {
  const C = ICONS[name];
  const fill = filled ?? FILLED[name] ?? false;
  return <C size={size} strokeWidth={1.75} fill={fill ? "currentColor" : "none"} className={`icon ${className ?? ""}`} aria-hidden />;
}

/** A button that shows it's working while its (async) action runs, then flashes a check. */
export function ActBtn({
  onRun,
  className = "",
  children,
  title,
  disabled,
  dataAi,
}: {
  onRun: (e: React.MouseEvent) => unknown;
  className?: string;
  children: ReactNode;
  title?: string;
  disabled?: boolean;
  dataAi?: string;
}) {
  const [state, setState] = useState<"" | "busy" | "ok">("");
  const t = useRef<number | undefined>(undefined);
  useEffect(() => () => clearTimeout(t.current), []);
  return (
    <button
      className={`${className} ${state}`}
      title={title}
      disabled={disabled}
      data-ai={dataAi}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={async (e) => {
        e.stopPropagation();
        if (state === "busy") return;
        setState("busy");
        try {
          await onRun(e);
          setState("ok");
        } catch {
          setState("");
          return;
        }
        clearTimeout(t.current);
        t.current = window.setTimeout(() => setState(""), 900);
      }}
    >
      {children}
    </button>
  );
}

// the button whose press opened a menu: pressing it again should close that menu, not reopen it
let lastDown: Element | null = null;
window.addEventListener("pointerdown", (e) => (lastDown = (e.target as Element)?.closest?.("button") ?? null), true);

/** A small floating menu at a screen point; closes on outside click or Escape. It lives on
 *  <body> (so a transformed parent can't shift it), stays inside the window, and opens upward
 *  when there's no room below. */
export function Popover({ x, y, width = 300, onClose, children }: { x: number; y: number; width?: number; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const anchor = useRef(lastDown);
  const close = useRef(onClose);
  close.current = onClose;
  const [top, setTop] = useState<number | null>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") return close.current();
      // ↑ ↓ move through the menu's buttons (fields inside it keep their arrows)
      if ((e.key !== "ArrowDown" && e.key !== "ArrowUp") || !ref.current) return;
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
      const items = [...ref.current.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
      if (!items.length) return;
      e.preventDefault();
      const at = items.indexOf(document.activeElement as HTMLButtonElement);
      const next = at < 0 ? (e.key === "ArrowDown" ? 0 : items.length - 1) : (at + (e.key === "ArrowDown" ? 1 : items.length - 1)) % items.length;
      items[next].focus();
    };
    const onDown = (e: PointerEvent) => {
      const t = e.target as Node;
      if (ref.current?.contains(t)) return;
      if (anchor.current?.contains(t)) {
        // swallow the click that follows, or the anchor's own handler would open it again
        const eat = (c: MouseEvent) => (c.stopPropagation(), c.preventDefault());
        window.addEventListener("click", eat, { capture: true, once: true });
        setTimeout(() => window.removeEventListener("click", eat, true), 600);
      }
      close.current();
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onDown, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onDown, true);
    };
  }, []);
  useLayoutEffect(() => {
    const h = ref.current?.offsetHeight ?? 0;
    const below = y + 4;
    const room = window.innerHeight - 8;
    // below the point if it fits, else above it, else pinned to the bottom edge (and it scrolls)
    setTop(below + h <= room ? below : y - 4 - h >= 8 ? y - 4 - h : Math.max(8, room - h));
  }, [y, children]);
  const left = Math.max(8, Math.min(x - width, window.innerWidth - width - 8));
  return createPortal(
    <div
      ref={ref}
      className="stem-menu"
      style={{ left, top: top ?? y + 4, minWidth: width, maxWidth: width + 80, maxHeight: window.innerHeight - 16, overflowY: "auto", visibility: top == null ? "hidden" : undefined }}
    >
      {children}
    </div>,
    document.body,
  );
}

/** Text with the searched words marked. */
export function Hl({ text, words }: { text: string; words: string[] }) {
  if (!words.length || !text) return <>{text}</>;
  // matched in the text itself (lower-casing can change a string's length, e.g. "İ")
  const marks: [number, number][] = [];
  for (const w of words) {
    const re = new RegExp(w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi");
    for (let m = re.exec(text); m; m = re.exec(text)) {
      if (!m[0]) {
        re.lastIndex++;
        continue;
      }
      marks.push([m.index, m.index + m[0].length]);
    }
  }
  if (!marks.length) return <>{text}</>;
  marks.sort((a, b) => a[0] - b[0]);
  const out: ReactNode[] = [];
  let at = 0;
  for (const [a, b] of marks) {
    if (b <= at) continue;
    const s = Math.max(a, at);
    if (s > at) out.push(text.slice(at, s));
    out.push(<mark key={s}>{text.slice(s, b)}</mark>);
    at = b;
  }
  out.push(text.slice(at));
  return <>{out}</>;
}
