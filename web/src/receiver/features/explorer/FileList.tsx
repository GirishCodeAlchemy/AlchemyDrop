import { useVirtualizer } from '@tanstack/react-virtual';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type {
  KeyboardEvent,
  MouseEvent as ReactMouseEvent,
  PointerEvent as ReactPointerEvent,
} from 'react';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import { Button, Checkbox, Icon, Skeleton, type IconName } from '@shared/ui';
import { previewUrl } from '../../api/client';
import type { SortKey } from '../../api/client';
import type { SortPref } from '../../app/prefs';
import type { ViewMode } from '../../app/stores';
import { useSelection } from '../../app/stores';
import { iconKind, previewKind, typeLabel } from '../../lib/fileTypes';
import { formatBytes, formatDate, plural } from '../../lib/format';
import { parentOf } from '../../lib/vpath';
import { checkState, type CheckState, type SelItem } from '../selection/model';

export interface FileListProps {
  entries: readonly EntryDto[];
  shareId: string;
  view: ViewMode;
  /** Search results: show where each entry lives. */
  showPath?: boolean;
  highlight: string | null;
  hasMore: boolean;
  loadingMore: boolean;
  onLoadMore: () => void;
  onOpen: (entry: EntryDto) => void;
  onPreview: (entry: EntryDto) => void;
  sort?: SortPref;
  onSort?: (key: SortKey) => void;
  label: string;
}

const ROW_H = 48;
const CARD_H = 68;
const TILE_W = 168;
const TILE_H = 176;
const LONG_PRESS_MS = 500;

export function toSelItem(e: EntryDto): SelItem {
  const item: SelItem = { vpath: e.vpath, name: e.name, kind: e.kind };
  if (e.size !== undefined) item.size = e.size;
  return item;
}

const isTouchPointer = () =>
  typeof window !== 'undefined' &&
  typeof window.matchMedia === 'function' &&
  window.matchMedia('(pointer: coarse)').matches;

function useWidth(ref: React.RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(1024);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    setWidth(el.clientWidth || 1024);
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => setWidth(el.clientWidth || 1024));
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return width;
}

/** Second line of a row or tile. A cloud placeholder says so: its first download may be slow. */
export function metaLine(e: EntryDto): string {
  if (e.kind === 'dir') {
    if (e.child_count === undefined) return 'Folder';
    return `${plural(e.child_count, 'file')} · ${formatBytes(e.size)}`;
  }
  const base = `${formatBytes(e.size)} · ${typeLabel(e)}`;
  return e.cloud === true ? `${base} · Cloud file` : base;
}

interface ItemProps {
  entry: EntryDto;
  index: number;
  check: CheckState;
  active: boolean;
  highlighted: boolean;
  showPath: boolean;
  shareId: string;
  onItemClick: (e: ReactMouseEvent, entry: EntryDto, index: number) => void;
  onItemDouble: (entry: EntryDto, index: number) => void;
  onCheck: (e: ReactMouseEvent, entry: EntryDto, index: number) => void;
  onPreview: (entry: EntryDto) => void;
  onPointerDown: (e: ReactPointerEvent, entry: EntryDto, index: number) => void;
  onPointerEnd: () => void;
  onItemFocus: (index: number) => void;
}

const Row = memo(function Row(p: ItemProps) {
  const { entry: e } = p;
  const canPreview = e.kind === 'file' && previewKind(e.name) !== null;
  const classes = [
    'row',
    p.check === 'checked' ? 'is-selected' : '',
    p.highlighted ? 'is-highlight' : '',
  ]
    .filter(Boolean)
    .join(' ');
  return (
    <div
      role="row"
      aria-selected={p.check === 'checked'}
      data-item={p.index}
      data-vpath={e.vpath}
      className={classes}
      tabIndex={p.active ? 0 : -1}
      onFocus={(ev) => {
        if (ev.target === ev.currentTarget) p.onItemFocus(p.index);
      }}
      onClick={(ev) => p.onItemClick(ev, e, p.index)}
      onDoubleClick={() => p.onItemDouble(e, p.index)}
      onPointerDown={(ev) => p.onPointerDown(ev, e, p.index)}
      onPointerUp={p.onPointerEnd}
      onPointerLeave={p.onPointerEnd}
      onPointerCancel={p.onPointerEnd}
      onContextMenu={(ev) => {
        if (isTouchPointer()) ev.preventDefault();
      }}
    >
      <div role="gridcell" className="cell cell-check">
        <Checkbox
          checked={p.check === 'checked'}
          indeterminate={p.check === 'indeterminate'}
          label={`Select ${e.name}`}
          tabIndex={-1}
          onChange={() => undefined}
          onClick={(ev) => p.onCheck(ev as unknown as ReactMouseEvent, e, p.index)}
        />
      </div>
      <div role="gridcell" className="cell cell-name">
        <Icon name={iconKind(e) as IconName} className={`kind-${iconKind(e)}`} />
        <div className="name-block">
          <span className="name">{e.name}</span>
          {p.showPath && <span className="sub">in {parentOf(e.vpath) || 'Shared files'}</span>}
          <span className="sub meta-line">{metaLine(e)}</span>
        </div>
        {canPreview && (
          <Button
            iconOnly
            variant="ghost"
            icon="eye"
            aria-label={`Preview ${e.name}`}
            tabIndex={-1}
            onClick={(ev) => {
              ev.stopPropagation();
              p.onPreview(e);
            }}
          />
        )}
      </div>
      <div role="gridcell" className="cell cell-size">
        {e.kind === 'dir'
          ? e.child_count === undefined
            ? '—'
            : `${plural(e.child_count, 'file')} · ${formatBytes(e.size)}`
          : formatBytes(e.size)}
      </div>
      <div role="gridcell" className="cell cell-type">
        {typeLabel(e)}
      </div>
      <div role="gridcell" className="cell cell-date">
        {formatDate(e.modified_ms)}
      </div>
    </div>
  );
});

const Tile = memo(function Tile(p: ItemProps) {
  const { entry: e } = p;
  const kind = previewKind(e.name);
  const classes = [
    'tile',
    p.check === 'checked' ? 'is-selected' : '',
    p.highlighted ? 'is-highlight' : '',
  ]
    .filter(Boolean)
    .join(' ');
  return (
    <div
      role="gridcell"
      aria-selected={p.check === 'checked'}
      data-item={p.index}
      data-vpath={e.vpath}
      className={classes}
      tabIndex={p.active ? 0 : -1}
      onFocus={(ev) => {
        if (ev.target === ev.currentTarget) p.onItemFocus(p.index);
      }}
      onClick={(ev) => p.onItemClick(ev, e, p.index)}
      onDoubleClick={() => p.onItemDouble(e, p.index)}
      onPointerDown={(ev) => p.onPointerDown(ev, e, p.index)}
      onPointerUp={p.onPointerEnd}
      onPointerLeave={p.onPointerEnd}
      onPointerCancel={p.onPointerEnd}
    >
      <div className="tile-check">
        <Checkbox
          checked={p.check === 'checked'}
          indeterminate={p.check === 'indeterminate'}
          label={`Select ${e.name}`}
          tabIndex={-1}
          onChange={() => undefined}
          onClick={(ev) => p.onCheck(ev as unknown as ReactMouseEvent, e, p.index)}
        />
      </div>
      <div className="tile-thumb">
        {kind === 'image' && e.kind === 'file' ? (
          <img
            src={previewUrl(p.shareId, e.vpath)}
            alt=""
            loading="lazy"
            decoding="async"
            draggable={false}
          />
        ) : (
          <Icon
            name={iconKind(e) as IconName}
            className={`kind-${iconKind(e)}`}
            width={44}
            height={44}
          />
        )}
      </div>
      <span className="name">{e.name}</span>
      <span className="sub">{metaLine(e)}</span>
    </div>
  );
});

/** Virtualized explorer list / grid with ARIA grid semantics and keyboard navigation. */
export function FileList(props: FileListProps) {
  const { entries, view, shareId, onLoadMore, hasMore, loadingMore } = props;
  const scroller = useRef<HTMLDivElement>(null);
  const width = useWidth(scroller);
  const selection = useSelection((s) => s.state);
  const sel = useSelection.getState;

  const cols = view === 'grid' ? Math.max(1, Math.floor(width / TILE_W)) : 1;
  const compact = width < 600;
  const rowHeight = view === 'grid' ? TILE_H : compact ? CARD_H : ROW_H;
  const rowCount = Math.ceil(entries.length / cols);

  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scroller.current,
    estimateSize: () => rowHeight,
    overscan: 8,
    initialRect: { width: 1024, height: 640 },
  });
  const items = virtualizer.getVirtualItems();

  const [active, setActive] = useState(0);
  const activeIndex = Math.min(active, Math.max(0, entries.length - 1));
  const activeRow = Math.floor(activeIndex / cols);
  const activeRendered = items.some((v) => v.index === activeRow);

  // Prefetch the next page at 80 % scroll.
  const lastVisible = items.length > 0 ? (items[items.length - 1] as { index: number }).index : 0;
  useEffect(() => {
    if (hasMore && !loadingMore && (lastVisible + 1) * cols >= entries.length * 0.8) onLoadMore();
  }, [hasMore, loadingMore, lastVisible, cols, entries.length, onLoadMore]);

  // Scroll to (and load, if needed) the highlighted entry.
  const { highlight } = props;
  useEffect(() => {
    if (!highlight) return;
    const idx = entries.findIndex((e) => e.vpath === highlight);
    if (idx >= 0) {
      setActive(idx);
      virtualizer.scrollToIndex(Math.floor(idx / cols), { align: 'center' });
    } else if (hasMore && !loadingMore) {
      onLoadMore();
    }
  }, [highlight, entries, cols, hasMore, loadingMore, onLoadMore, virtualizer]);

  const selItems = useMemo(() => entries.map(toSelItem), [entries]);

  const focusItem = useCallback(
    (index: number) => {
      setActive(index);
      virtualizer.scrollToIndex(Math.floor(index / cols));
      window.requestAnimationFrame(() => {
        scroller.current?.querySelector<HTMLElement>(`[data-item="${index}"]`)?.focus();
      });
    },
    [virtualizer, cols],
  );

  const open = props.onOpen;
  const longPressed = useRef(false);
  const timer = useRef<number | null>(null);

  const onPointerEnd = useCallback(() => {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  }, []);

  const onPointerDown = useCallback(
    (e: ReactPointerEvent, entry: EntryDto) => {
      longPressed.current = false;
      if (e.pointerType !== 'touch') return;
      onPointerEnd();
      timer.current = window.setTimeout(() => {
        longPressed.current = true;
        sel().toggle(toSelItem(entry));
      }, LONG_PRESS_MS);
    },
    [onPointerEnd, sel],
  );

  const onItemClick = useCallback(
    (e: ReactMouseEvent, entry: EntryDto, index: number) => {
      setActive(index);
      if (longPressed.current) {
        longPressed.current = false;
        return;
      }
      const store = sel();
      if (isTouchPointer()) {
        if (store.state.items.size > 0) store.toggle(toSelItem(entry));
        else open(entry);
        return;
      }
      if (e.shiftKey) store.selectRange(selItems, toSelItem(entry));
      else if (e.metaKey || e.ctrlKey) store.toggle(toSelItem(entry));
      else store.selectOnly(toSelItem(entry));
    },
    [open, sel, selItems],
  );

  const onCheck = useCallback(
    (e: ReactMouseEvent, entry: EntryDto, index: number) => {
      setActive(index);
      const store = sel();
      if (e.shiftKey) store.selectRange(selItems, toSelItem(entry));
      else store.toggle(toSelItem(entry));
    },
    [sel, selItems],
  );

  const onItemDouble = useCallback((entry: EntryDto) => open(entry), [open]);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const meta = e.metaKey || e.ctrlKey;
    const store = sel();
    if (meta && e.key.toLowerCase() === 'a') {
      e.preventDefault();
      store.selectAll(selItems);
      return;
    }
    if (e.key === 'Escape') {
      store.clear();
      return;
    }
    const entry = entries[activeIndex];
    let next: number | null = null;
    switch (e.key) {
      case 'ArrowDown':
        next = activeIndex + cols;
        break;
      case 'ArrowUp':
        next = activeIndex - cols;
        break;
      case 'ArrowRight':
        if (view === 'grid') next = activeIndex + 1;
        break;
      case 'ArrowLeft':
        if (view === 'grid') next = activeIndex - 1;
        break;
      case 'PageDown':
        next = activeIndex + 10 * cols;
        break;
      case 'PageUp':
        next = activeIndex - 10 * cols;
        break;
      case 'Home':
        next = 0;
        break;
      case 'End':
        next = entries.length - 1;
        break;
      case ' ':
        if (entry) {
          e.preventDefault();
          store.toggle(toSelItem(entry));
        }
        return;
      case 'Enter':
        if (entry) {
          e.preventDefault();
          open(entry);
        }
        return;
      case 'p':
      case 'P':
        if (entry && !meta && !e.altKey) props.onPreview(entry);
        return;
      default:
        return;
    }
    if (next === null || entries.length === 0) return;
    e.preventDefault();
    const clamped = Math.max(0, Math.min(entries.length - 1, next));
    const target = entries[clamped];
    if (e.shiftKey && target) store.selectRange(selItems, toSelItem(target));
    focusItem(clamped);
  };

  const common = (entry: EntryDto, index: number): ItemProps => ({
    entry,
    index,
    check: checkState(selection, entry),
    active: index === activeIndex,
    highlighted: entry.vpath === highlight,
    showPath: props.showPath ?? false,
    shareId,
    onItemClick,
    onItemDouble,
    onCheck,
    onPreview: props.onPreview,
    onPointerDown,
    onPointerEnd,
    onItemFocus: setActive,
  });

  const sortHeader = (key: SortKey, text: string) => {
    if (!props.onSort || !props.sort) return text;
    const current = props.sort.key === key;
    return (
      <button
        type="button"
        className="th-button"
        onClick={() => props.onSort?.(key)}
        aria-label={`Sort by ${text}`}
      >
        {text}
        {current && <span aria-hidden="true">{props.sort.order === 'asc' ? ' ▲' : ' ▼'}</span>}
      </button>
    );
  };
  const ariaSort = (key: SortKey): 'ascending' | 'descending' | 'none' =>
    props.sort?.key === key ? (props.sort.order === 'asc' ? 'ascending' : 'descending') : 'none';

  return (
    <div
      className={`file-list view-${view}${compact ? ' is-compact' : ''}`}
      role="grid"
      aria-label={props.label}
      aria-multiselectable="true"
      aria-rowcount={entries.length + (view === 'list' ? 1 : 0)}
      onKeyDown={onKeyDown}
    >
      {view === 'list' && !compact && (
        <div role="row" aria-rowindex={1} className="row row-head">
          <div role="columnheader" className="cell cell-check">
            <span className="sr-only">Select</span>
          </div>
          <div role="columnheader" className="cell cell-name" aria-sort={ariaSort('name')}>
            {sortHeader('name', 'Name')}
          </div>
          <div role="columnheader" className="cell cell-size" aria-sort={ariaSort('size')}>
            {sortHeader('size', 'Size')}
          </div>
          <div role="columnheader" className="cell cell-type">
            Type
          </div>
          <div role="columnheader" className="cell cell-date" aria-sort={ariaSort('modified')}>
            {sortHeader('modified', 'Modified')}
          </div>
        </div>
      )}
      <div
        className="scroller"
        role="rowgroup"
        ref={scroller}
        tabIndex={activeRendered || entries.length === 0 ? -1 : 0}
        onFocus={(e) => {
          if (e.target === e.currentTarget && entries.length > 0) focusItem(activeIndex);
        }}
      >
        <div className="canvas" style={{ height: virtualizer.getTotalSize() }}>
          {items.map((v) => {
            const start = v.index * cols;
            const slice = entries.slice(start, start + cols);
            return (
              <div
                key={v.key}
                className={view === 'grid' ? 'grid-row' : 'list-row'}
                role={view === 'grid' ? 'row' : 'presentation'}
                style={{ transform: `translateY(${v.start}px)`, height: rowHeight }}
              >
                {slice.map((entry, i) =>
                  view === 'grid' ? (
                    <Tile key={entry.vpath} {...common(entry, start + i)} />
                  ) : (
                    <Row key={entry.vpath} {...common(entry, start + i)} />
                  ),
                )}
              </div>
            );
          })}
        </div>
        {loadingMore && (
          <div className="loading-more" role="status">
            <Skeleton width="40%" />
          </div>
        )}
      </div>
    </div>
  );
}
