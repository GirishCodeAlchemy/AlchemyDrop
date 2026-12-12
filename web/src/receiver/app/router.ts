import { useSyncExternalStore } from 'react';

/** Tiny History-API router: the explorer only needs the current path + query. */
const listeners = new Set<() => void>();

function emit(): void {
  for (const l of listeners) l();
}

if (typeof window !== 'undefined') {
  window.addEventListener('popstate', emit);
}

function subscribe(cb: () => void): () => void {
  listeners.add(cb);
  return () => listeners.delete(cb);
}

const snapshot = () => window.location.pathname + window.location.search;

/** Current `pathname + search`; re-renders on navigation. */
export function useUrl(): string {
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}

/** Pushes (or replaces) a history entry and notifies subscribers. */
export function navigate(url: string, opts: { replace?: boolean } = {}): void {
  if (url === snapshot()) return;
  if (opts.replace) window.history.replaceState(null, '', url);
  else window.history.pushState(null, '', url);
  emit();
}

export function goBack(): void {
  window.history.back();
}

export function goForward(): void {
  window.history.forward();
}
