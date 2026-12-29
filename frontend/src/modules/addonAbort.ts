/** Chromium 95 supports AbortController, but not signal.reason or throwIfAborted. */
export function abortReason(signal: AbortSignal): unknown {
  return signal.reason ?? new DOMException("Operation cancelled", "AbortError");
}

export function checkAddonAbort(signal?: AbortSignal): void {
  if (signal?.aborted) throw abortReason(signal);
}
