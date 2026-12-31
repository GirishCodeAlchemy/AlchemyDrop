import { useSyncExternalStore } from 'react';

/** Subscribes to a CSS media query (false where `matchMedia` is unavailable). */
export function useMedia(query: string): boolean {
  const subscribe = (cb: () => void) => {
    if (typeof window.matchMedia !== 'function') return () => undefined;
    const mq = window.matchMedia(query);
    mq.addEventListener('change', cb);
    return () => mq.removeEventListener('change', cb);
  };
  const get = () => typeof window.matchMedia === 'function' && window.matchMedia(query).matches;
  return useSyncExternalStore(subscribe, get, () => false);
}
