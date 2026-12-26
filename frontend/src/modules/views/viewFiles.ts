import { WorkerSdkError, type WorkerJson } from "../addonWorkerProtocol";

// Per-document capability table. File objects never enter structured clone or the guest.
export function fileAccess(signal: AbortSignal, prompt: string, cancelLabel: string) {
  const files = new Map<string, { file: File; expires: number }>();
  let pending = false;
  signal.addEventListener("abort", () => files.clear(), { once: true });
  return async (op: string, args: WorkerJson, request: AbortSignal): Promise<WorkerJson> => {
    signal.throwIfAborted(); request.throwIfAborted();
    for (const [key, lease] of files) if (lease.expires <= Date.now()) files.delete(key);
    if (op === "file.pick") {
      if (pending || files.size >= 8) throw new WorkerSdkError("busy");
      pending = true;
      try {
        const file = await new Promise<File>((resolve, reject) => {
          const picker = document.createElement("input"); picker.type = "file";
          const dialog = document.createElement("dialog"); dialog.className = "cgl-file-prompt";
          const clear = () => { picker.onchange = null; picker.removeEventListener("cancel", cancel);
            signal.removeEventListener("abort", cancel); request.removeEventListener("abort", cancel); picker.remove(); dialog.oncancel = null; dialog.close(); dialog.remove(); };
          const cancel = () => { clear(); reject(new WorkerSdkError("cancelled")); };
          picker.onchange = () => { const picked = picker.files?.[0]; clear(); if (picked) resolve(picked); else cancel(); };
          picker.addEventListener("cancel", cancel); signal.addEventListener("abort", cancel); request.addEventListener("abort", cancel);
          // Trigger from a trusted shell click, not an asynchronous postMessage (no user activation).
          const title = document.createElement("p"); title.textContent = prompt;
          const dismiss = document.createElement("button"); dismiss.type = "button"; dismiss.textContent = cancelLabel;
          dismiss.onclick = cancel; dialog.oncancel = cancel;
          dialog.append(title, picker, dismiss); document.body.append(dialog);
          try { dialog.showModal(); picker.focus(); } catch { cancel(); }
        });
        signal.throwIfAborted(); request.throwIfAborted();
        const handle = Array.from(crypto.getRandomValues(new Uint32Array(4)), x => x.toString(16).padStart(8, "0")).join("");
        files.set(handle, { file, expires: Date.now() + 300000 });
        return { handle, name: file.name, size: file.size, type: file.type, access: "read" };
      } finally { pending = false; }
    }
    if (!args || typeof args !== "object" || Array.isArray(args) || typeof args.handle !== "string") throw new WorkerSdkError("invalid_handle");
    const lease = files.get(args.handle); if (!lease) throw new WorkerSdkError("invalid_handle");
    if (op === "file.close") { files.delete(args.handle); return null; }
    const start = args.offset;
    if (op !== "file.read" || typeof start !== "number" || !Number.isSafeInteger(start) || start < 0 || start > lease.file.size) throw new WorkerSdkError("invalid_range");
    const data = new Uint8Array(await lease.file.slice(start, start + 24576).arrayBuffer());
    signal.throwIfAborted(); request.throwIfAborted();
    if (files.get(args.handle) !== lease || lease.expires <= Date.now()) throw new WorkerSdkError("invalid_handle");
    return { base64: btoa(String.fromCharCode(...data)), next: start + data.length, eof: start + data.length === lease.file.size };
  };
}
