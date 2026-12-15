"use client";

import { useState } from "react";

export function CopyCommands({ text }: { text: string }) {
  const [label, setLabel] = useState("Copy");
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setLabel("Copied");
    } catch {
      setLabel("Couldn’t copy");
    }
    setTimeout(() => setLabel("Copy"), 1800);
  };
  return (
    <div className="term">
      <pre>
        <code>{text}</code>
      </pre>
      <button onClick={copy} aria-live="polite">
        {label}
      </button>
    </div>
  );
}
