import { useQueryClient } from '@tanstack/react-query';
import { useCallback, useEffect, useMemo } from 'react';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import type { ShareInfo } from '@shared/api/generated/ShareInfo';
import { Button, EmptyState, Skeleton } from '@shared/ui';
import type { SortKey } from '../../api/client';
import { describeError } from '../../api/errors';
import { flatten, useList, useSearch } from '../../api/hooks';
import { goBack, goForward, navigate } from '../../app/router';
import { useSelection, useUi } from '../../app/stores';
import { formatBytes, plural } from '../../lib/format';
import { browseUrl, parentOf } from '../../lib/vpath';
import { DownloadsPanel } from '../downloads/DownloadsPanel';
import { useTransferEvents } from '../downloads/useTransferEvents';
import { PreviewDrawer } from '../preview/PreviewDrawer';
import { SearchBar } from '../search/SearchBar';
import { SelectionBar } from '../selection/SelectionBar';
import { FileList, toSelItem } from './FileList';
import { Toolbar } from './Toolbar';

interface ExplorerProps {
  shareId: string;
  vpath: string;
  info: ShareInfo | undefined;
}

const HIGHLIGHT_MS = 6000;

type NavCommand = 'back' | 'forward' | 'up';

/** The receiver's main screen: toolbar, search, list/grid, selection bar, preview. */
export function Explorer({ shareId, vpath, info }: ExplorerProps) {
  const ui = useUi();
  const { view, sort, searchText, searchScope, highlight, previewing } = ui;
  const queryClient = useQueryClient();
  useTransferEvents(shareId, info?.features?.progress ?? false);
  const searching = searchText.trim() !== '';

  const list = useList({ shareId, path: vpath, sort: sort.key, order: sort.order });
  const entries = useMemo(() => flatten(list.data), [list.data]);
  const total = list.data?.pages[0]?.total ?? 0;
  const scope = searchScope === 'everywhere' ? '' : vpath;
  const search = useSearch(shareId, searchText.trim(), scope);
  const results = useMemo(() => search.data?.results ?? [], [search.data]);

  // Recover from a folder that changed while paging.
  useEffect(() => {
    if (list.error?.app.kind === 'stale_cursor') {
      void queryClient.resetQueries({ queryKey: ['list', shareId, vpath] });
    }
  }, [list.error, queryClient, shareId, vpath]);

  // Keep selected folder sizes fresh as the index finishes.
  const refresh = useSelection((s) => s.refresh);
  useEffect(() => {
    refresh(entries.map(toSelItem));
  }, [entries, refresh]);

  // Fade the search-result highlight.
  useEffect(() => {
    if (!highlight) return;
    const t = window.setTimeout(() => ui.setHighlight(null), HIGHLIGHT_MS);
    return () => window.clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [highlight]);

  const openFolder = useCallback(
    (target: string) => {
      ui.setSearchText('');
      navigate(browseUrl(shareId, target));
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [shareId],
  );

  const onOpen = useCallback(
    (entry: EntryDto) => {
      if (searching) {
        // A search hit: show it in its folder, highlighted.
        ui.setHighlight(entry.vpath);
        ui.setSearchText('');
        navigate(browseUrl(shareId, parentOf(entry.vpath)));
      } else if (entry.kind === 'dir') {
        openFolder(entry.vpath);
      } else {
        ui.openPreview(entry.vpath);
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [searching, shareId, openFolder],
  );

  const onNavigate = useCallback(
    (cmd: NavCommand) => {
      if (cmd === 'back') goBack();
      else if (cmd === 'forward') goForward();
      else if (vpath !== '') openFolder(parentOf(vpath));
    },
    [vpath, openFolder],
  );

  // Navigation shortcuts work wherever focus is (also right after a folder change).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName) || t.isContentEditable)) return;
      if (document.querySelector('[role="dialog"]')) return;
      if (e.altKey && e.key === 'ArrowLeft') onNavigate('back');
      else if (e.altKey && e.key === 'ArrowRight') onNavigate('forward');
      else if (e.altKey && e.key === 'ArrowUp') onNavigate('up');
      else if (e.key === 'Backspace' && !e.altKey && !e.ctrlKey && !e.metaKey) onNavigate('back');
      else return;
      e.preventDefault();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onNavigate]);

  const onSort = (key: SortKey) =>
    ui.setSort({ key, order: sort.key === key && sort.order === 'asc' ? 'desc' : 'asc' });

  const viewEntries = searching ? results : entries;
  const previewEntry = previewing
    ? (viewEntries.find((e) => e.vpath === previewing) ?? null)
    : null;

  const folders = entries.filter((e) => e.kind === 'dir').length;
  const loadedAll = !list.hasNextPage;
  const summary = [
    `${plural(total, 'item')}${loadedAll ? ` · ${plural(folders, 'folder')}` : ''}`,
    vpath === '' ? null : null,
  ]
    .filter(Boolean)
    .join(' · ');
  const folderBytes = loadedAll
    ? entries.reduce<number | null>((acc, e) => {
        if (acc === null || e.size === undefined) return null;
        return acc + e.size;
      }, 0)
    : null;

  let body;
  if (searching) {
    if (search.isPending) body = <ListSkeleton />;
    else if (search.isError) {
      body = (
        <EmptyState title="Search failed" role="alert">
          {describeError(search.error.app)}
        </EmptyState>
      );
    } else if (results.length === 0) {
      body = (
        <EmptyState title="No matches" role="status">
          Nothing named “{searchText.trim()}”{' '}
          {searchScope === 'folder' && vpath !== '' ? 'in this folder' : 'in this share'}
          {search.data?.index_state === 'building'
            ? ' yet. The sender is still indexing files.'
            : '.'}
        </EmptyState>
      );
    } else {
      body = (
        <FileList
          entries={results}
          shareId={shareId}
          view={view}
          showPath
          highlight={null}
          hasMore={false}
          loadingMore={false}
          onLoadMore={noop}
          onOpen={onOpen}
          onPreview={(e) => ui.openPreview(e.vpath)}
          label="Search results"
        />
      );
    }
  } else if (list.isPending) {
    body = <ListSkeleton />;
  } else if (list.isError) {
    body = (
      <EmptyState
        title="Could not load this folder"
        role="alert"
        action={<Button onClick={() => void list.refetch()}>Try again</Button>}
      >
        {describeError(list.error.app)}
      </EmptyState>
    );
  } else if (entries.length === 0) {
    body = (
      <EmptyState title="This folder is empty" role="status">
        Hidden files and symbolic links are never shared.
      </EmptyState>
    );
  } else {
    body = (
      <FileList
        entries={entries}
        shareId={shareId}
        view={view}
        highlight={highlight}
        hasMore={Boolean(list.hasNextPage)}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
        onOpen={onOpen}
        onPreview={(e) => ui.openPreview(e.vpath)}
        sort={sort}
        onSort={onSort}
        label={vpath === '' ? 'Shared files' : vpath}
      />
    );
  }

  return (
    <div className="explorer">
      <Toolbar
        vpath={vpath}
        view={view}
        sort={sort}
        onSort={ui.setSort}
        onView={ui.setView}
        onOpenFolder={openFolder}
        onBack={goBack}
        onForward={goForward}
        onUp={() => onNavigate('up')}
      />
      <SearchBar
        text={searchText}
        scope={searchScope}
        onText={ui.setSearchText}
        onScope={ui.setSearchScope}
      />
      <p className="summary" aria-live="polite">
        {searching
          ? search.data
            ? `${plural(results.length, 'result')}${search.data.truncated ? '+' : ''}${
                search.data.index_state === 'ready' ? '' : ` · index ${search.data.index_state}`
              }`
            : 'Searching…'
          : `Shared files · ${summary}${folderBytes === null ? '' : ` · ${formatBytes(folderBytes)}`}`}
      </p>
      <div className="list-area">{body}</div>
      <DownloadsPanel />
      <SelectionBar shareId={shareId} zipAvailable={info?.features?.zip ?? false} />
      {previewEntry && (
        <PreviewDrawer
          shareId={shareId}
          entry={previewEntry}
          siblings={viewEntries}
          onSelect={ui.openPreview}
          onClose={ui.closePreview}
          hashAvailable={info?.features?.hash ?? false}
        />
      )}
    </div>
  );
}

function noop(): void {
  /* single page */
}

function ListSkeleton() {
  return (
    <div className="skeleton-list" role="status" aria-label="Loading">
      {Array.from({ length: 8 }, (_, i) => (
        <div key={i} className="skeleton-row">
          <Skeleton width="24px" />
          <Skeleton width={`${40 + ((i * 13) % 30)}%`} />
        </div>
      ))}
    </div>
  );
}
