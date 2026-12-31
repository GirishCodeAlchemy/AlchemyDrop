import { Button, Icon } from '@shared/ui';
import { useDownloads, useUi, type DownloadItem } from '../../app/stores';
import { formatBytes, formatEta, formatSpeed } from '../../lib/format';

function stateText(d: DownloadItem): string {
  switch (d.state) {
    case 'started':
      return 'Started in browser';
    case 'active': {
      const done = d.bytesDone ?? 0;
      const pct = d.size ? Math.min(100, Math.floor((done / d.size) * 100)) : null;
      return [
        pct === null ? formatBytes(done) : `${pct}%`,
        d.bytesPerSecond !== undefined ? formatSpeed(d.bytesPerSecond) : '',
        d.etaSeconds != null ? `ETA ${formatEta(d.etaSeconds)}` : '',
      ]
        .filter(Boolean)
        .join(' · ');
    }
    case 'done':
      return 'Finished';
    case 'failed':
      return d.note ?? 'Failed';
  }
}

/** Collapsible list of this session's downloads with live progress from the event stream. */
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
                {d.state === 'active' && d.size ? (
                  <progress
                    className="dl-progress"
                    max={d.size}
                    value={d.bytesDone ?? 0}
                    aria-label={`Progress of ${d.name}`}
                  />
                ) : null}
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
