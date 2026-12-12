import type { SortKey, SortOrder } from '../api/client';

export interface SortPref {
  key: SortKey;
  order: SortOrder;
}

export const DEFAULT_SORT: SortPref = { key: 'name', order: 'asc' };

const storageKey = (shareId: string) => `ad.sort.${shareId}`;

/** Reads the persisted sort for a share (falls back silently). */
export function loadSort(shareId: string): SortPref {
  try {
    const raw = window.localStorage.getItem(storageKey(shareId));
    if (!raw) return DEFAULT_SORT;
    const v = JSON.parse(raw) as Partial<SortPref>;
    const key = v.key === 'size' || v.key === 'modified' || v.key === 'name' ? v.key : 'name';
    const order = v.order === 'desc' ? 'desc' : 'asc';
    return { key, order };
  } catch {
    return DEFAULT_SORT;
  }
}

/** Persists the sort for a share (private mode may throw; ignore). */
export function saveSort(shareId: string, pref: SortPref): void {
  try {
    window.localStorage.setItem(storageKey(shareId), JSON.stringify(pref));
  } catch {
    /* storage unavailable */
  }
}
