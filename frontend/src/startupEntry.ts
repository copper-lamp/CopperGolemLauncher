// Give the existing HTML placeholder a paint opportunity before evaluating Vue.
const start = () => { void import("./main").catch(error => console.error("Startup failed", error)); };
if (document.visibilityState === "visible") {
  let started = false;
  const once = () => { if (!started) { started = true; start(); } };
  const fallback = window.setTimeout(once, 100);
  requestAnimationFrame(() => window.setTimeout(() => {
    window.clearTimeout(fallback);
    once();
  }, 0));
} else {
  start();
}
