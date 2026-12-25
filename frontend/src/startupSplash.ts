import { invoke } from "@tauri-apps/api/core";

const splash = document.getElementById("startup-placeholder");

export function startupProgress(value: number): void {
  splash?.style.setProperty("--startup-progress", String(value));
}

export function revealStartupWindow(): void {
  if (!splash || !navigator.userAgent.includes("Windows") || !("__TAURI_INTERNALS__" in window)) return;
  // Hidden WebViews can throttle RAF. Flush style, then give the compositor a
  // frame when possible, with a timer fallback to avoid a hidden-window deadlock.
  void splash.offsetHeight;
  const show = () => { void invoke("show_startup_window").catch(console.error); };
  let shown = false;
  const once = () => { if (!shown) { shown = true; window.clearTimeout(timer); show(); } };
  const timer = window.setTimeout(once, 32);
  requestAnimationFrame(() => requestAnimationFrame(once));
}

export function finishStartupSplash(): void {
  if (!splash) return;
  startupProgress(1);
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) { splash.remove(); return; }
  // Allow the final fill to finish before revealing the already-mounted shell.
  window.setTimeout(() => {
    splash.classList.add("startup-leave");
    window.setTimeout(() => splash.remove(), 170);
  }, 100);
}
