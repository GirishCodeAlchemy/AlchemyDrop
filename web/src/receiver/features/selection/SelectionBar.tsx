import { Button } from '@shared/ui';
import { downloadOne, downloadSeparately, MAX_SEPARATE_DOWNLOADS } from '../downloads/trigger';
import { useSelection } from '../../app/stores';
import { formatBytes, plural } from '../../lib/format';
import { filesOnly, selectedItems, summarize } from './model';

interface SelectionBarProps {
  shareId: string;
  zipAvailable: boolean;
}

/** Sticky bar: "3 files · 1 folder · 1.2 GB" plus Download actions. */
export function SelectionBar({ shareId, zipAvailable }: SelectionBarProps) {
  const state = useSelection((s) => s.state);
  const clear = useSelection((s) => s.clear);
  if (state.items.size === 0) return null;

  const sum = summarize(state);
  const items = selectedItems(state);
  const single = items.length === 1 && items[0]?.kind === 'file' ? items[0] : null;
  const parts = [
    sum.files > 0 ? plural(sum.files, 'file') : null,
    sum.folders > 0 ? plural(sum.folders, 'folder') : null,
    sum.bytes === null ? 'size calculating…' : formatBytes(sum.bytes),
  ].filter(Boolean);

  const canZip = zipAvailable && !single;
  const downloadDisabled = !single && !canZip;

  return (
    <div className="selection-bar" role="region" aria-label="Selection">
      <span className="selection-summary" aria-live="polite">
        {parts.join(' · ')}
      </span>
      <div className="selection-actions">
        <Button
          variant="primary"
          icon="download"
          disabled={downloadDisabled}
          title={
            downloadDisabled ? 'Downloading several items as one ZIP is coming soon' : undefined
          }
          onClick={() => {
            if (single) downloadOne(shareId, single);
          }}
        >
          Download
        </Button>
        {filesOnly(state) && items.length > 1 && (
          <Button
            onClick={() => void downloadSeparately(shareId, items)}
            title={`Starts up to ${MAX_SEPARATE_DOWNLOADS} separate downloads`}
          >
            Download separately
          </Button>
        )}
        <Button variant="ghost" onClick={clear}>
          Clear
        </Button>
      </div>
    </div>
  );
}
