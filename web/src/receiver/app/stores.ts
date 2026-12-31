import { create } from 'zustand';
import type { TransferFinishedEvent } from '@shared/api/generated/TransferFinishedEvent';
import type { TransferProgressEvent } from '@shared/api/generated/TransferProgressEvent';
import type { TransferStartedEvent } from '@shared/api/generated/TransferStartedEvent';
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

/** Ways the sender can end a receiver's access. */
export type Ended = 'stopped' | 'expired' | 'limit' | 'kicked' | 'signed_out';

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
  /** Why this receiver lost the share (from the sender's event stream), if it did. */
  ended: Ended | null;
  init: (shareId: string) => void;
  setView: (v: ViewMode) => void;
  setSort: (s: SortPref) => void;
  setSearchText: (t: string) => void;
  setSearchScope: (s: SearchScope) => void;
  setHighlight: (v: string | null) => void;
  openPreview: (vpath: string) => void;
  closePreview: () => void;
  toggleDownloads: () => void;
  setEnded: (v: Ended | null) => void;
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
  ended: null,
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
  setEnded: (ended) => set({ ended }),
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
  /** Sender-side transfer id once the event stream reported it. */
  transferId?: number | undefined;
  bytesDone?: number | undefined;
  bytesPerSecond?: number | undefined;
  etaSeconds?: number | null | undefined;
  /** Why a transfer ended unsuccessfully. */
  note?: string | undefined;
}

/** Seconds left at the current rate, or `null` when unknown. */
export function etaOf(sent: number, total: number | undefined, rate: number): number | null {
  if (total === undefined || rate <= 0) return null;
  return Math.max(0, Math.round((total - sent) / rate));
}

const FAILURE_NOTE: Record<string, string> = {
  client_aborted: 'Interrupted',
  cancelled: 'The sender stopped sharing',
  error: 'The sender could not finish this transfer',
};

interface DownloadsStore {
  items: DownloadItem[];
  nextId: number;
  add: (item: Omit<DownloadItem, 'id' | 'state'>) => number;
  /** SSE `transfer_started`: claims the oldest matching click, or adds a new row. */
  onStarted: (e: TransferStartedEvent) => void;
  /** SSE `transfer_progress`. */
  onProgress: (e: TransferProgressEvent) => void;
  /** SSE `transfer_finished`. */
  onFinished: (e: TransferFinishedEvent) => void;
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
  onStarted: (e) =>
    set((s) => {
      const known = s.items.some((i) => i.transferId === e.transfer);
      if (known) return s;
      // The oldest unclaimed click with this name is the one that just started.
      let claim = -1;
      s.items.forEach((it, idx) => {
        if (it.state === 'started' && it.transferId === undefined && it.name === e.label)
          claim = idx;
      });
      if (claim >= 0) {
        return {
          items: s.items.map((it, idx) =>
            idx === claim
              ? {
                  ...it,
                  state: 'active' as const,
                  transferId: e.transfer,
                  bytesDone: 0,
                  size: it.size ?? e.total,
                }
              : it,
          ),
        };
      }
      const id = s.nextId;
      const row: DownloadItem = {
        id,
        name: e.label,
        vpath: '',
        size: e.total,
        state: 'active',
        transferId: e.transfer,
        bytesDone: 0,
      };
      return { nextId: id + 1, items: [row, ...s.items] };
    }),
  onProgress: (e) =>
    set((s) => ({
      items: s.items.map((it) =>
        it.transferId === e.transfer && it.state === 'active'
          ? {
              ...it,
              bytesDone: e.sent,
              bytesPerSecond: e.rate_bps,
              etaSeconds: etaOf(e.sent, e.total, e.rate_bps),
            }
          : it,
      ),
    })),
  onFinished: (e) =>
    set((s) => ({
      items: s.items.map((it) => {
        if (it.transferId !== e.transfer) return it;
        if (e.outcome === 'completed') {
          return { ...it, state: 'done' as const, bytesDone: e.sent, etaSeconds: null };
        }
        return {
          ...it,
          state: 'failed' as const,
          bytesDone: e.sent,
          etaSeconds: null,
          note: FAILURE_NOTE[e.outcome] ?? 'Failed',
        };
      }),
    })),
  clearFinished: () => set((s) => ({ items: s.items.filter((i) => i.state === 'active') })),
}));
