"use client";

import { useCallback, useEffect, useRef } from "react";

/** Text that decodes itself on load and again on hover, like the headings on hackyguru.com. */
export function Scramble({ text }: { text: string }) {
  const el = useRef<HTMLSpanElement>(null);
  const timer = useRef<ReturnType<typeof setInterval>>(undefined);
  const play = useCallback(() => {
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    clearInterval(timer.current);
    let n = 0;
    const total = 8 + text.length * 2;
    const step = () => {
      if (!el.current) return;
      const solved = Math.max(0, (n - 8) / 2);
      el.current.textContent = [...text].map((c, i) => (c === " " || i < solved ? c : String.fromCharCode(65 + Math.floor(Math.random() * 61)))).join("");
      if (n++ >= total) {
        clearInterval(timer.current);
        el.current.textContent = text;
      }
    };
    step();
    timer.current = setInterval(step, 55);
  }, [text]);
  useEffect(() => {
    play();
    return () => clearInterval(timer.current);
  }, [play]);
  return (
    <>
      <span className="sr">{text}</span>
      <span ref={el} aria-hidden="true" onMouseEnter={play}>
        {text}
      </span>
    </>
  );
}
