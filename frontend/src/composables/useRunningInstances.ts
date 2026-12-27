import { onMounted, onUnmounted, shallowRef } from "vue";
import { call } from "../api/core";
import { currentPlatform } from "./usePlatform";

interface Session {
  name: string;
  phase: "preparing" | "launching" | "running" | "stopping" | "observed" | "unverified";
}

const sessions = shallowRef(new Map<string, Session["phase"]>());
let revision = 0;
let pending: Promise<void> | undefined;

export function refreshRunningInstances(): Promise<void> {
  if (currentPlatform() !== "windows-x86_64") return Promise.resolve();
  if (pending) return pending;
  const before = revision;
  pending = call<Session[]>("game_session_list").then(rows => {
    if (before === revision) sessions.value = new Map(rows.map(row => [row.name, row.phase]));
  }).catch(() => { /* Keep last confirmed states if the host is busy. */ }).finally(() => {
    pending = undefined;
    if (before !== revision) void refreshRunningInstances();
  });
  return pending;
}

export function sessionEvent(name: string, running: boolean) {
  if (currentPlatform() !== "windows-x86_64") return;
  revision++;
  const next = new Map(sessions.value);
  if (running) next.set(name, "running");
  else next.delete(name);
  sessions.value = next;
  void refreshRunningInstances();
}

export function isInstanceRunning(name: string) {
  const phase = sessions.value.get(name);
  return phase === "running" || phase === "observed" || phase === "unverified" || phase === "stopping";
}

export function isInstanceOccupied(name: string) { return sessions.value.has(name); }

export function useRunningInstances() {
  onMounted(() => {
    if (currentPlatform() !== "windows-x86_64") return;
    void refreshRunningInstances();
    window.addEventListener("focus", refreshRunningInstances);
  });
  onUnmounted(() => window.removeEventListener("focus", refreshRunningInstances));
}
