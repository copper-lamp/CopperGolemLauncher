import { startAddonWorkerSession, type AddonWorkerSession } from "./addonWorkerSession";

/** Pass an entry issued by the kernel for this installed generation, not user input. */
export function startInstalledAddonWorker(
  entry: string,
  deadlineMs: number,
  signal?: AbortSignal,
): AddonWorkerSession {
  const url = new URL(entry);
  if ((url.protocol !== "http:" || url.host !== "cglmod.localhost")
    && (url.protocol !== "cglmod:" || url.host !== "localhost")) {
    throw new Error("Invalid installed addon Worker origin");
  }
  if (url.username || url.password || url.hash) throw new Error("Invalid installed addon Worker URL");
  return startAddonWorkerSession(() => {
    const worker = new Worker(new URL("./addonWorkerEntry.ts", import.meta.url), { type: "module" });
    try {
      worker.postMessage({ entry: url.href });
      return worker;
    } catch (error) {
      worker.terminate();
      throw error;
    }
  }, deadlineMs, signal);
}
