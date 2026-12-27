import { openWorkerRpc, WorkerSdkError, type WorkerJson, type WorkerRpcHandler } from "../addonWorkerProtocol";
import type { WorkerDescriptor } from "../addonWorkerHost";

export function supportedCustom() {
  const frame = document.createElement("iframe");
  return "sandbox" in frame && "srcdoc" in frame && typeof MessageChannel === "function" && typeof globalThis.crypto?.getRandomValues === "function";
}

// Custom documents are single-file bundles. No ambient imports, shell bridge or same-origin privileges.
export async function mountDocument(frame: HTMLIFrameElement, descriptor: WorkerDescriptor, entry: string,
  handle: WorkerRpcHandler, signal: AbortSignal, failed: () => void) {
  const source = new URL(descriptor.entry_url);
  if (source.username || source.password || !((source.protocol === "http:" && source.host === "cglmod.localhost")
    || (source.protocol === "cglmod:" && source.host === "localhost"))) throw new WorkerSdkError("invalid_entry");
  const root = new URL(`/v5/${descriptor.id}/${descriptor.install_id}/`, source);
  const url = new URL(entry, root);
  if (!url.href.startsWith(root.href + "views/") || url.search || url.hash || !entry.endsWith(".html")) throw new WorkerSdkError("invalid_entry");
  const response = await fetch(url, { signal, redirect: "error", credentials: "omit", cache: "no-store" });
  if (!response.ok || !response.headers.get("content-type")?.startsWith("text/html")) throw new WorkerSdkError("asset_unavailable");
  const bytes = await response.arrayBuffer();
  if (!bytes.byteLength || bytes.byteLength > 4 * 1024 * 1024) throw new WorkerSdkError("asset_limit");
  const body = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  signal.throwIfAborted();
  const token = Array.from(crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16).padStart(8, "0")).join("");
  const channel = new MessageChannel();
  let connected = false, loaded = false, closed = false, count = 0, active = 0, since = performance.now();
  const sequences = new Map<string, number>();
  const buffered = new Map<string, WorkerJson>();
  let scheduled = 0, sending = 0;
  function flush() {
    scheduled = 0;
    if (closed || !connected || document.hidden) return;
    for (const [key, payload] of buffered) {
      const method = key.startsWith("topic:") ? "topic" : key;
      if (sending >= 6) break;
      buffered.delete(key); sending++;
      void rpc.call(method, payload, signal).catch(() => { if (!closed) { close(); failed(); } })
        .finally(() => { sending--; if (buffered.size) queue(); });
    }
  }
  function queue() { if (!scheduled && !closed) scheduled = requestAnimationFrame(flush); }
  const rpc = openWorkerRpc(channel.port1, async (name, params, request) => {
    if (closed || signal.aborted || !connected) throw new WorkerSdkError("view_revoked");
    if (performance.now() - since > 1000) { since = performance.now(); count = 0; }
    if (name === "runtime.failed") { close(); failed(); throw new WorkerSdkError("view_failed"); }
    if (++count > 60 || active >= 8) throw new WorkerSdkError("busy");
    active++;
    try { const result = await handle(name, params, request); signal.throwIfAborted(); return result; }
    finally { active--; }
  }, 15000);
  function close() {
    if (closed) return; closed = true; clearTimeout(timer);
    window.removeEventListener("message", hello); frame.removeEventListener("load", onLoad);
    cancelAnimationFrame(scheduled); buffered.clear(); sequences.clear();
    document.removeEventListener("visibilitychange", queue);
    rpc.close(); channel.port2.close(); frame.removeAttribute("srcdoc");
  }
  const timer = setTimeout(() => { close(); failed(); }, 10000);
  function onLoad() { if (loaded) { close(); failed(); } loaded = true; }
  function hello(event: MessageEvent) {
    if (closed || connected || event.source !== frame.contentWindow || event.origin !== "null" || event.data !== token) return;
    connected = true; window.removeEventListener("message", hello); clearTimeout(timer); queue();
    frame.contentWindow!.postMessage({ type: "copper.view", nonce: token }, "*", [channel.port2]);
  }
  signal.addEventListener("abort", close, { once: true });
  window.addEventListener("message", hello); frame.addEventListener("load", onLoad);
  document.addEventListener("visibilitychange", queue);
  frame.setAttribute("sandbox", "allow-scripts");
  frame.setAttribute("allow", "camera 'none'; microphone 'none'; geolocation 'none'; clipboard-read 'none'; clipboard-write 'none'; fullscreen 'none'");
  frame.referrerPolicy = "no-referrer";
  const policy = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'; worker-src 'none'; object-src 'none'";
  frame.srcdoc = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}"><meta name="copper-view" content="${token}">` + body;
  return (event: string, value: WorkerJson) => {
    if (closed) return;
    if (event === "visibility") {
      if (connected) void rpc.call(event, value, signal).catch(() => {});
      if (value === true) queue(); return;
    }
    if (event === "topic" && value && typeof value === "object" && !Array.isArray(value) && typeof value.topic === "string") {
      const seq = (sequences.get(value.topic) ?? 0) + 1; sequences.set(value.topic, seq);
      buffered.set("topic:" + value.topic, { ...value, sequence: seq });
    } else buffered.set(event, value);
    queue();
  };
}
