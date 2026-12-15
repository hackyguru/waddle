"use client";

import { type ReactNode, useEffect, useRef } from "react";

/** A list whose items only animate while they're on screen. */
export function Watched({ className, children }: { className: string; children: ReactNode }) {
  const el = useRef<HTMLUListElement>(null);
  useEffect(() => {
    const io = new IntersectionObserver((es) => es.forEach((e) => e.target.classList.toggle("off", !e.isIntersecting)), { threshold: 0.2 });
    for (const li of el.current?.children ?? []) io.observe(li);
    return () => io.disconnect();
  }, []);
  return (
    <ul className={className} ref={el}>
      {children}
    </ul>
  );
}
