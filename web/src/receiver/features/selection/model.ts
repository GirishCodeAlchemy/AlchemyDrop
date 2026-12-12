/**
 * Pure selection model.
 *
 * Invariant: no selected item lies below another selected folder. Selecting a
 * folder covers its whole subtree, so selecting a descendant of a selected
 * folder is a no-op, and selecting a folder removes any selected descendants.
 */
import { isWithin } from '../../lib/vpath';

export interface SelItem {
  vpath: string;
  name: string;
  kind: 'file' | 'dir';
  /** Files: size. Directories: recursive size once the index is ready. */
  size?: number;
}

export interface SelectionState {
  items: ReadonlyMap<string, SelItem>;
  /** Anchor for Shift-range selection. */
  anchor: string | null;
}

export type CheckState = 'checked' | 'indeterminate' | 'unchecked';

export const emptySelection: SelectionState = { items: new Map(), anchor: null };

/** Nearest selected *strict* ancestor folder of `vpath`, if any. */
export function coveringFolder(state: SelectionState, vpath: string): string | null {
  let cur = vpath;
  for (;;) {
    const i = cur.lastIndexOf('/');
    if (i < 0) return null;
    cur = cur.slice(0, i);
    const hit = state.items.get(cur);
    if (hit?.kind === 'dir') return cur;
  }
}

/** True if some selected item lies strictly below `vpath`. */
export function hasSelectedDescendant(state: SelectionState, vpath: string): boolean {
  for (const key of state.items.keys()) {
    if (key !== vpath && isWithin(key, vpath)) return true;
  }
  return false;
}

/** Checkbox state: covered children and partially selected folders are indeterminate. */
export function checkState(
  state: SelectionState,
  item: Pick<SelItem, 'vpath' | 'kind'>,
): CheckState {
  if (state.items.has(item.vpath)) return 'checked';
  if (coveringFolder(state, item.vpath) !== null) return 'indeterminate';
  if (item.kind === 'dir' && hasSelectedDescendant(state, item.vpath)) return 'indeterminate';
  return 'unchecked';
}

function add(items: Map<string, SelItem>, item: SelItem): void {
  if (item.kind === 'dir') {
    for (const key of [...items.keys()]) {
      if (key !== item.vpath && isWithin(key, item.vpath)) items.delete(key);
    }
  }
  items.set(item.vpath, item);
}

function covered(state: SelectionState, vpath: string): boolean {
  return coveringFolder(state, vpath) !== null;
}

/** Cmd/Ctrl+click and checkbox behaviour. */
export function toggle(state: SelectionState, item: SelItem): SelectionState {
  if (covered(state, item.vpath)) return state;
  const items = new Map(state.items);
  if (items.has(item.vpath)) items.delete(item.vpath);
  else add(items, item);
  return { items, anchor: item.vpath };
}

/** Plain click: select only this item. */
export function selectOnly(_state: SelectionState, item: SelItem): SelectionState {
  return { items: new Map([[item.vpath, item]]), anchor: item.vpath };
}

/** Shift+click: select everything between the anchor and `target` (inclusive). */
export function selectRange(
  state: SelectionState,
  ordered: readonly SelItem[],
  target: SelItem,
): SelectionState {
  const to = ordered.findIndex((i) => i.vpath === target.vpath);
  const from = state.anchor === null ? -1 : ordered.findIndex((i) => i.vpath === state.anchor);
  if (to < 0 || from < 0) return toggleOn(state, target);
  const [lo, hi] = from <= to ? [from, to] : [to, from];
  const items = new Map(state.items);
  const next: SelectionState = { items, anchor: state.anchor };
  for (const item of ordered.slice(lo, hi + 1)) {
    if (!covered(next, item.vpath)) add(items, item);
  }
  return next;
}

function toggleOn(state: SelectionState, item: SelItem): SelectionState {
  if (covered(state, item.vpath)) return state;
  const items = new Map(state.items);
  add(items, item);
  return { items, anchor: item.vpath };
}

/** Cmd/Ctrl+A over the items currently in view. */
export function selectAll(state: SelectionState, visible: readonly SelItem[]): SelectionState {
  const items = new Map(state.items);
  const next: SelectionState = { items, anchor: state.anchor };
  for (const item of visible) {
    if (!covered(next, item.vpath)) add(items, item);
  }
  return next;
}

/** Esc / Clear. */
export function clear(): SelectionState {
  return emptySelection;
}

/** Removes one item (no-op if absent). */
export function remove(state: SelectionState, vpath: string): SelectionState {
  if (!state.items.has(vpath)) return state;
  const items = new Map(state.items);
  items.delete(vpath);
  return { items, anchor: state.anchor === vpath ? null : state.anchor };
}

/** Refreshes sizes of selected items from freshly loaded entries. */
export function refreshSizes(state: SelectionState, entries: readonly SelItem[]): SelectionState {
  let changed = false;
  const items = new Map(state.items);
  for (const e of entries) {
    const cur = items.get(e.vpath);
    if (cur && cur.size !== e.size && e.size !== undefined) {
      items.set(e.vpath, { ...cur, size: e.size });
      changed = true;
    }
  }
  return changed ? { items, anchor: state.anchor } : state;
}

export interface Summary {
  files: number;
  folders: number;
  /** Total bytes, or `null` while any folder size is still unknown. */
  bytes: number | null;
}

/** Totals for the selection bar. */
export function summarize(state: SelectionState): Summary {
  let files = 0;
  let folders = 0;
  let bytes: number | null = 0;
  for (const item of state.items.values()) {
    if (item.kind === 'dir') folders += 1;
    else files += 1;
    if (item.size === undefined) bytes = null;
    else if (bytes !== null) bytes += item.size;
  }
  return { files, folders, bytes };
}

/** The selected items (already free of covered descendants). */
export function selectedItems(state: SelectionState): SelItem[] {
  return [...state.items.values()];
}

/** True when every selected item is a file (enables "Download separately"). */
export function filesOnly(state: SelectionState): boolean {
  return state.items.size > 0 && [...state.items.values()].every((i) => i.kind === 'file');
}
