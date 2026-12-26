import React from "react";
import ReactDOM from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { initLanguage } from "./i18n";

async function init() {
  const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
  const label = getCurrentWebviewWindow().label;

  // The app's texts are looked up as its modules load.
  await initLanguage();
  listen("language-changed", () => location.reload());

  const { default: Component } = await import("./App");

  // Force overlay detection via a global flag before rendering
  (window as any).__QUERYLOL_OVERLAY__ = label === "overlay";
  // The overlay window is transparent; without this the app's opaque page
  // background fills all of it and hides the game around the cards.
  if (label === "overlay") document.documentElement.classList.add("is-overlay");

  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <Component />
    </React.StrictMode>,
  );
}

init();
