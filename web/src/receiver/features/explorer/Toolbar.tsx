import { Button, Icon, Menu, type MenuOption } from '@shared/ui';
import type { SortKey } from '../../api/client';
import type { SortPref } from '../../app/prefs';
import type { ViewMode } from '../../app/stores';
import { useMedia } from '../../lib/useMedia';
import { breadcrumbs } from '../../lib/vpath';

const SORT_OPTIONS: readonly MenuOption<string>[] = [
  { value: 'name:asc', label: 'Name (A → Z)' },
  { value: 'name:desc', label: 'Name (Z → A)' },
  { value: 'size:desc', label: 'Size (largest first)' },
  { value: 'size:asc', label: 'Size (smallest first)' },
  { value: 'modified:desc', label: 'Date (newest first)' },
  { value: 'modified:asc', label: 'Date (oldest first)' },
];

interface ToolbarProps {
  vpath: string;
  view: ViewMode;
  sort: SortPref;
  onSort: (s: SortPref) => void;
  onView: (v: ViewMode) => void;
  onOpenFolder: (vpath: string) => void;
  onBack: () => void;
  onForward: () => void;
  onUp: () => void;
}

/** Back / forward / up, breadcrumbs, view toggle and sort menu. */
export function Toolbar(p: ToolbarProps) {
  const narrow = useMedia('(max-width: 599px)');
  const crumbs = breadcrumbs(p.vpath);
  const collapsed = narrow && crumbs.length > 3;
  const shown = collapsed ? [crumbs[0], null, ...crumbs.slice(-2)] : crumbs;

  return (
    <div className="toolbar">
      <div className="nav-buttons">
        <Button iconOnly icon="back" aria-label="Back" onClick={p.onBack} />
        <Button iconOnly icon="forward" aria-label="Forward" onClick={p.onForward} />
        <Button
          iconOnly
          icon="up"
          aria-label="Up one folder"
          disabled={p.vpath === ''}
          onClick={p.onUp}
        />
      </div>
      <nav aria-label="Breadcrumb" className="breadcrumbs">
        <ol>
          {shown.map((c, i) =>
            c === null || c === undefined ? (
              <li key="ellipsis" aria-hidden="true">
                <span className="muted">…</span>
                <Icon name="chevron" />
              </li>
            ) : (
              <li key={c.vpath}>
                <button
                  type="button"
                  className="crumb"
                  aria-current={i === shown.length - 1 ? 'page' : undefined}
                  onClick={() => p.onOpenFolder(c.vpath)}
                >
                  {c.label}
                </button>
                {i < shown.length - 1 && <Icon name="chevron" />}
              </li>
            ),
          )}
        </ol>
      </nav>
      <div className="view-controls">
        <Menu
          label="Sort"
          icon="sort"
          buttonText={<span className="hide-narrow">Sort</span>}
          options={SORT_OPTIONS}
          value={`${p.sort.key}:${p.sort.order}`}
          onSelect={(v) => {
            const [key, order] = v.split(':') as [SortKey, SortPref['order']];
            p.onSort({ key, order });
          }}
        />
        <div className="segmented" role="group" aria-label="View">
          <Button
            iconOnly
            icon="list"
            aria-label="List view"
            aria-pressed={p.view === 'list'}
            onClick={() => p.onView('list')}
          />
          <Button
            iconOnly
            icon="grid"
            aria-label="Grid view"
            aria-pressed={p.view === 'grid'}
            onClick={() => p.onView('grid')}
          />
        </div>
      </div>
    </div>
  );
}
