"use client";

import { useEffect, useState } from "react";

const SITE = "https://www.hackyguru.com";
const LINKS = [
  ["about", "/#about"],
  ["articles", "/articles"],
  ["talks", "/talks"],
  ["awards", "/awards"],
];

/** The same header as the rest of hackyguru.com. */
export function Navbar() {
  const [open, setOpen] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  useEffect(() => {
    const f = () => setScrolled(window.scrollY > 20);
    f();
    window.addEventListener("scroll", f, { passive: true });
    return () => window.removeEventListener("scroll", f);
  }, []);
  useEffect(() => {
    document.body.style.overflow = open ? "hidden" : "";
    if (!open) return;
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("keydown", esc);
    return () => {
      document.body.style.overflow = "";
      window.removeEventListener("keydown", esc);
    };
  }, [open]);
  const links = LINKS.map(([label, href]) => (
    <a key={label} href={SITE + href}>
      {label}
    </a>
  ));
  return (
    <header className={`nav ${scrolled && !open ? "scrolled" : ""}`}>
      <div className="nav-row">
        <a href={SITE} aria-label="hackyguru.com">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src="/waddle/head.gif" alt="Guru" width={40} height={40} />
        </a>
        <nav className="pill">{links}</nav>
        <button className="burger" aria-label="Toggle menu" aria-expanded={open} onClick={() => setOpen(!open)}>
          <svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
            <path d={open ? "M18 6 6 18M6 6l12 12" : "M4 12h16M4 6h16M4 18h16"} />
          </svg>
        </button>
      </div>
      {open && <nav className="sheet">{links}</nav>}
    </header>
  );
}
