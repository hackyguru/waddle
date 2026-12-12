import { ReactNode, useEffect, useRef, useState } from "react";

/** Small line icons, so controls look consistent (emoji render differently everywhere). */
export function Icon({ name, size = 14 }: { name: "loop" | "eject" | "mic" | "lyrics" | "note" | "next" | "play" | "pause" | "scissors" | "more" | "x" | "check"; size?: number }) {
  const p = { width: size, height: size, viewBox: "0 0 16 16", fill: "none", stroke: "currentColor", strokeWidth: 1.6, strokeLinecap: "round" as const, strokeLinejoin: "round" as const };
  switch (name) {
    case "loop":
      return (
        <svg {...p}>
          <path d="M3 7.5V6a2 2 0 0 1 2-2h7.5M10.5 2l2 2-2 2M13 8.5V10a2 2 0 0 1-2 2H3.5M5.5 14l-2-2 2-2" />
        </svg>
      );
    case "eject":
      return (
        <svg {...p}>
          <path d="M8 3l5 6H3z" fill="currentColor" stroke="none" />
          <path d="M3 12.5h10" />
        </svg>
      );
    case "mic":
      return (
        <svg {...p}>
          <rect x="5.5" y="1.8" width="5" height="8" rx="2.5" />
          <path d="M3.5 7.5a4.5 4.5 0 0 0 9 0M8 12v2.3" />
        </svg>
      );
    case "lyrics":
      // a speech bubble with lines of text
      return (
        <svg {...p}>
          <path d="M2.5 3.5a1.5 1.5 0 0 1 1.5-1.5h8a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5H7l-3 2.6V11H4a1.5 1.5 0 0 1-1.5-1.5z" />
          <path d="M5.3 5.2h5.4M5.3 7.8h3.6" />
        </svg>
      );
    case "note":
      return (
        <svg {...p}>
          <path d="M6 12.2V3.2l7-1.4v8.6" />
          <circle cx="4.3" cy="12.3" r="1.8" fill="currentColor" />
          <circle cx="11.3" cy="10.6" r="1.8" fill="currentColor" />
        </svg>
      );
    case "next":
      return (
        <svg {...p}>
          <path d="M3 3.5l6 4.5-6 4.5z" fill="currentColor" stroke="none" />
          <path d="M12 3.5v9" />
        </svg>
      );
    case "play":
      return (
        <svg {...p}>
          <path d="M4.5 3l8 5-8 5z" fill="currentColor" stroke="none" />
        </svg>
      );
    case "pause":
      return (
        <svg {...p}>
          <path d="M5 3.5v9M11 3.5v9" strokeWidth={2.4} />
        </svg>
      );
    case "scissors":
      return (
        <svg {...p}>
          <circle cx="4.5" cy="11.5" r="2" />
          <circle cx="11.5" cy="11.5" r="2" />
          <path d="M5.8 10L12 2.5M10.2 10L4 2.5" />
        </svg>
      );
    case "more":
      return (
        <svg {...p}>
          <circle cx="3.5" cy="8" r="1" fill="currentColor" />
          <circle cx="8" cy="8" r="1" fill="currentColor" />
          <circle cx="12.5" cy="8" r="1" fill="currentColor" />
        </svg>
      );
    case "x":
      return (
        <svg {...p}>
          <path d="M4 4l8 8M12 4l-8 8" />
        </svg>
      );
    case "check":
      return (
        <svg {...p}>
          <path d="M3 8.5l3.2 3L13 4.5" />
        </svg>
      );
  }
}

/** A button that shows it's working while its (async) action runs, then flashes ✓. */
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

/** A small floating menu at a screen point; closes on outside click or Escape. */
export function Popover({ x, y, width = 300, onClose, children }: { x: number; y: number; width?: number; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    const onDown = (e: PointerEvent) => !ref.current?.contains(e.target as Node) && onClose();
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onDown, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onDown, true);
    };
  }, [onClose]);
  const left = Math.max(8, Math.min(x - width, window.innerWidth - width - 8));
  const top = Math.min(y + 4, window.innerHeight - 260);
  return (
    <div ref={ref} className="stem-menu" style={{ left, top, minWidth: width, maxWidth: width + 80 }}>
      {children}
    </div>
  );
}
