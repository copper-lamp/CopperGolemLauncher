import { startAddonWorkerSession, type AddonWorkerSession } from "./addonWorkerSession.ts";
import { openWorkerRpc, type WorkerRpc, type WorkerRpcHandler } from "./addonWorkerProtocol.ts";

export type InstalledAddonWorker = AddonWorkerSession & Pick<WorkerRpc, "call">;

/** Pass an entry issued by the kernel for this installed generation, not user input. */
export function startInstalledAddonWorker(
  entry: string,
  deadlineMs: number,
  signal?: AbortSignal,
  handleRequest?: WorkerRpcHandler,
  requiresUi = false,
  requiredCommands: string[] = [],
): InstalledAddonWorker {
  const url = new URL(entry);
  if ((url.protocol !== "http:" || url.host !== "cglmod.localhost")
    && (url.protocol !== "cglmod:" || url.host !== "localhost")) {
    throw new Error("Invalid installed addon Worker origin");
  }
  if (url.username || url.password || url.hash) throw new Error("Invalid installed addon Worker URL");
  const { port1, port2 } = new MessageChannel();
  const sdk = new MessageChannel();
  const rpc = openWorkerRpc(sdk.port1, handleRequest ?? (() => { throw new Error("No Worker SDK dispatch"); }));
  try {
    const session = startAddonWorkerSession(() => {
      const worker = new Worker(new URL("./addonWorkerEntry.ts", import.meta.url), { type: "module" });
      try {
        worker.postMessage({ entry: url.href, requiresUi, requiredCommands }, [port2, sdk.port2]);
        return worker;
      } catch (error) {
        worker.terminate();
        throw error;
      }
    }, deadlineMs, signal, port1);
    session.stopped.addEventListener("abort", rpc.close, { once: true });
    if (session.stopped.aborted) rpc.close();
    return { ...session, call: rpc.call };
  } catch (error) {
    rpc.close();
    sdk.port2.close();
    port1.close();
    port2.close();
    throw error;
  }
}
