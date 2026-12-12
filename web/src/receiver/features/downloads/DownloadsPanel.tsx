import { Button, Icon } from '@shared/ui';
import { useDownloads, useUi, type DownloadItem } from '../../app/stores';
import { formatBytes, formatEta, formatSpeed } from '../../lib/format';

function stateText(d: DownloadItem): string {
  switch (d.state) {
    case 'started':
      return 'Started in browser';
    case 'active': {
      const done = d.bytesDone !== undefined ? formatBytes(d.bytesDone) : '';
      const speed = d.bytesPerSecond !== undefined ? formatSpeed(d.bytesPerSecond) : '';
      return [done, speed, d.etaSeconds != null ? `ETA ${formatEta(d.etaSeconds)}` : '']
        .filter(Boolean)
        .join(' · ');
    }
    case 'done':
      return 'Finished';
    case 'failed':
      return 'Failed';
  }
}

/** Collapsible list of downloads started from this tab (progress arrives with M3). */
export function DownloadsPanel() {
  const items = useDownloads((s) => s.items);
  const clearFinished = useDownloads((s) => s.clearFinished);
  const open = useUi((s) => s.downloadsOpen);
  const toggle = useUi((s) => s.toggleDownloads);
  if (items.length === 0) return null;

  return (
    <section className="downloads" aria-label="Downloads">
      <button
        type="button"
        className="downloads-toggle"
        aria-expanded={open}
        aria-controls="downloads-list"
        onClick={toggle}
      >
        <Icon name="download" /> Downloads ({items.length})
        <Icon name="chevron" className={open ? 'rot-90' : ''} />
      </button>
      {open && (
        <div id="downloads-list">
          <ul>
            {items.map((d) => (
              <li key={d.id}>
                <span className="name">{d.name}</span>
                <span className="sub">
                  {d.size !== undefined ? `${formatBytes(d.size)} · ` : ''}
                  {stateText(d)}
                </span>
              </li>
            ))}
          </ul>
          <Button variant="ghost" onClick={clearFinished}>
            Clear finished
          </Button>
        </div>
      )}
    </section>
  );
}
