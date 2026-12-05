import { createRoot } from "react-dom/client";
import App from "./App.tsx";
import "./index.css";

async function boot() {
  if (import.meta.env.DEV || import.meta.env.VITE_WDIO === "1") {
    await import("@wdio/tauri-plugin");
  }
  createRoot(document.getElementById("root")!).render(<App />);
}

void boot();
