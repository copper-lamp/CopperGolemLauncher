import { onGameExited } from "../../events";
import type { WorkerDescriptor, WorkerPublication } from "../addonWorkerHost";

type Hook = (topic: string, name: string, signal: AbortSignal) => Promise<void>;
const hooks = new Set<Hook>();
let listening: ReturnType<typeof onGameExited> | undefined;
export function attachHooks(d: WorkerDescriptor, current: () => WorkerPublication | undefined, activate: () => Promise<void>) {
  const topics = d.contributions.hooks ?? {};
  if (!Object.keys(topics).length) return () => {};
  const hook: Hook = async (topic, name, signal) => {
    const id = topics[topic]; if (!id) return;
    if (!current()) await activate();
    if (signal.aborted || !hooks.has(hook)) return;
    const owner = current(); if (!owner) return;
    await owner.call("command", id, "ui.command", { name: id, params: { topic, instanceName: name } }, signal);
  };
  hooks.add(hook);
  if (!listening) {
    listening = onGameExited(({ name }) => { void dispatch("game.exited", name); });
    void listening.catch(() => { listening = undefined; console.warn("[extensions] game exit listener unavailable"); });
  }
  return () => {
    hooks.delete(hook);
    if (!hooks.size && listening) { void listening.then(off => off()).catch(() => {}); listening = undefined; }
  };
}

async function dispatch(topic: string, name: string) {
  if (!hooks.size) return;
  const abort = new AbortController();
  let timer = 0;
  try {
    const results = Promise.allSettled([...hooks].map(fn => fn(topic, name, abort.signal)));
    const settled = await Promise.race([results, new Promise<null>(resolve => { timer = window.setTimeout(() => resolve(null), 2500); })]);
    if (!settled || settled.some(r => r.status === "rejected")) console.warn("[extensions] incomplete hook", topic);
  } finally { clearTimeout(timer); abort.abort(); }
}

/** Observers cannot veto a launch, replace paths or mutate launch parameters. */
export async function launchWithHooks<T>(name: string, launch: () => Promise<T>): Promise<T> {
  await dispatch("game.before-launch", name);
  try { const value = await launch(); void dispatch("game.launch-accepted", name); return value; }
  catch (error) { void dispatch("game.launch-failed", name); throw error; }
}
