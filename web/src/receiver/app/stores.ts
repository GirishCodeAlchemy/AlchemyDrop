import { create } from 'zustand';
import {
  clear as clearSel,
  emptySelection,
  refreshSizes,
  remove as removeSel,
  selectAll as selectAllSel,
  selectOnly as selectOnlySel,
  selectRange as selectRangeSel,
  toggle as toggleSel,
  type SelItem,
  type SelectionState,
} from '../features/selection/model';
import { DEFAULT_SORT, loadSort, saveSort, type SortPref } from './prefs';

export type ViewMode = 'list' | 'grid';
export type SearchScope = 'folder' | 'everywhere';

interface UiState {
  shareId: string | null;
  view: ViewMode;
  sort: SortPref;
  searchText: string;
  searchScope: SearchScope;
  /** Entry to highlight after navigating from a search result. */
  highlight: string | null;
  /** vpath shown in the preview drawer, if open. */
  previewing: string | null;
  downloadsOpen: boolean;
  init: (shareId: string) => void;
  setView: (v: ViewMode) => void;
  setSort: (s: SortPref) => void;
  setSearchText: (t: string) => void;
  setSearchScope: (s: SearchScope) => void;
  setHighlight: (v: string | null) => void;
  openPreview: (vpath: string) => void;
  closePreview: () => void;
  toggleDownloads: () => void;
}

export const useUi = create<UiState>((set, get) => ({
  shareId: null,
  view: 'list',
  sort: DEFAULT_SORT,
  searchText: '',
  searchScope: 'folder',
  highlight: null,
  previewing: null,
  downloadsOpen: false,
  init: (shareId) => {
    if (get().shareId !== shareId) set({ shareId, sort: loadSort(shareId) });
  },
  setView: (view) => set({ view }),
  setSort: (sort) => {
    const id = get().shareId;
    if (id) saveSort(id, sort);
    set({ sort });
  },
  setSearchText: (searchText) => set({ searchText }),
  setSearchScope: (searchScope) => set({ searchScope }),
  setHighlight: (highlight) => set({ highlight }),
  openPreview: (previewing) => set({ previewing }),
  closePreview: () => set({ previewing: null }),
  toggleDownloads: () => set((s) => ({ downloadsOpen: !s.downloadsOpen })),
}));

interface SelectionStore {
  state: SelectionState;
  toggle: (item: SelItem) => void;
  selectOnly: (item: SelItem) => void;
  selectRange: (ordered: readonly SelItem[], target: SelItem) => void;
  selectAll: (visible: readonly SelItem[]) => void;
  remove: (vpath: string) => void;
  clear: () => void;
  refresh: (entries: readonly SelItem[]) => void;
}

/** Selection lives for the whole session, across folder navigation. */
export const useSelection = create<SelectionStore>((set) => ({
  state: emptySelection,
  toggle: (item) => set((s) => ({ state: toggleSel(s.state, item) })),
  selectOnly: (item) => set((s) => ({ state: selectOnlySel(s.state, item) })),
  selectRange: (ordered, target) =>
    set((s) => ({ state: selectRangeSel(s.state, ordered, target) })),
  selectAll: (visible) => set((s) => ({ state: selectAllSel(s.state, visible) })),
  remove: (vpath) => set((s) => ({ state: removeSel(s.state, vpath) })),
  clear: () => set({ state: clearSel() }),
  refresh: (entries) => set((s) => ({ state: refreshSizes(s.state, entries) })),
}));

export type DownloadState = 'started' | 'active' | 'done' | 'failed';

export interface DownloadItem {
  id: number;
  name: string;
  vpath: string;
  size?: number | undefined;
  state: DownloadState;
  /** Filled by progress events once `features.progress` exists (M3). */
  bytesDone?: number | undefined;
  bytesPerSecond?: number | undefined;
  etaSeconds?: number | null | undefined;
}

/** Typed shape of the future SSE progress events (M3). */
export type ProgressEvent =
  | {
      type: 'progress';
      id: number;
      bytesDone: number;
      bytesPerSecond: number;
      etaSeconds: number | null;
    }
  | { type: 'done'; id: number }
  | { type: 'failed'; id: number };

interface DownloadsStore {
  items: DownloadItem[];
  nextId: number;
  add: (item: Omit<DownloadItem, 'id' | 'state'>) => number;
  apply: (event: ProgressEvent) => void;
  clearFinished: () => void;
}

export const useDownloads = create<DownloadsStore>((set, get) => ({
  items: [],
  nextId: 1,
  add: (item) => {
    const id = get().nextId;
    set((s) => ({ nextId: id + 1, items: [{ ...item, id, state: 'started' }, ...s.items] }));
    return id;
  },
  apply: (event) =>
    set((s) => ({
      items: s.items.map((it) => {
        if (it.id !== event.id) return it;
        if (event.type === 'progress') {
          return {
            ...it,
            state: 'active',
            bytesDone: event.bytesDone,
            bytesPerSecond: event.bytesPerSecond,
            etaSeconds: event.etaSeconds,
          };
        }
        return { ...it, state: event.type === 'done' ? 'done' : 'failed' };
      }),
    })),
  clearFinished: () => set((s) => ({ items: s.items.filter((i) => i.state === 'active') })),
}));
