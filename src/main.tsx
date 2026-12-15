import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initStore } from "./lib/api";
import "./lib/appearance";

// macOS draws the window buttons over our top bar (overlay title bar): leave them room
if ("__TAURI_INTERNALS__" in window && /Mac/.test(navigator.userAgent)) document.documentElement.classList.add("mac-overlay");
import "./styles.css";

initStore().catch((e) => console.error("init failed", e));

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
