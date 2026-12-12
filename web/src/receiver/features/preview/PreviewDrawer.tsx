import { useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import { Button, Drawer, Skeleton } from '@shared/ui';
import { fetchTextPreview, previewUrl } from '../../api/client';
import { describeError, ApiError } from '../../api/errors';
import { previewKind, typeLabel } from '../../lib/fileTypes';
import { formatBytes, formatDate } from '../../lib/format';
import { downloadOne } from '../downloads/trigger';

interface PreviewDrawerProps {
  shareId: string;
  entry: EntryDto;
  /** Entries of the current view; arrow keys move between the previewable ones. */
  siblings: readonly EntryDto[];
  onSelect: (vpath: string) => void;
  onClose: () => void;
}

function TextPreview({ shareId, vpath }: { shareId: string; vpath: string }) {
  const q = useQuery({
    queryKey: ['text-preview', shareId, vpath],
    queryFn: ({ signal }) => fetchTextPreview(shareId, vpath, signal),
    retry: false,
    staleTime: 60_000,
  });
  if (q.isPending) return <Skeleton />;
  if (q.isError) {
    return (
      <p role="alert" className="error-text">
        {q.error instanceof ApiError ? describeError(q.error.app) : 'Could not load the preview.'}
      </p>
    );
  }
  return (
    <>
      <pre className="text-preview" tabIndex={0} aria-label="File contents">
        {q.data.text}
      </pre>
      {q.data.truncated && (
        <p className="muted">Showing the first 1 MiB. Download the file to see everything.</p>
      )}
    </>
  );
}

/** Image / video / audio / PDF / text preview with a details panel. */
export function PreviewDrawer({ shareId, entry, siblings, onSelect, onClose }: PreviewDrawerProps) {
  const [zoom, setZoom] = useState<'fit' | 'actual'>('fit');
  const kind = previewKind(entry.name);
  const url = previewUrl(shareId, entry.vpath);

  const previewable = siblings.filter((e) => e.kind === 'file' && previewKind(e.name) !== null);
  const at = previewable.findIndex((e) => e.vpath === entry.vpath);
  const go = (delta: number) => {
    const next = previewable[at + delta];
    if (next) {
      setZoom('fit');
      onSelect(next.vpath);
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const t = e.target as HTMLElement;
    if (['INPUT', 'VIDEO', 'AUDIO', 'IFRAME', 'TEXTAREA'].includes(t.tagName)) return;
    if (e.key === 'ArrowRight') go(1);
    else if (e.key === 'ArrowLeft') go(-1);
  };

  return (
    <Drawer
      title={entry.name}
      onClose={onClose}
      actions={
        <>
          <Button
            iconOnly
            icon="back"
            aria-label="Previous file"
            disabled={at <= 0}
            onClick={() => go(-1)}
          />
          <Button
            iconOnly
            icon="forward"
            aria-label="Next file"
            disabled={at < 0 || at >= previewable.length - 1}
            onClick={() => go(1)}
          />
        </>
      }
    >
      <div className="preview" onKeyDown={onKeyDown}>
        <div className="preview-stage">
          {kind === 'image' && (
            <>
              <img
                src={url}
                alt={entry.name}
                className={zoom === 'fit' ? 'zoom-fit' : 'zoom-actual'}
                draggable={false}
              />
              <Button onClick={() => setZoom(zoom === 'fit' ? 'actual' : 'fit')}>
                {zoom === 'fit' ? 'Actual size' : 'Fit to window'}
              </Button>
            </>
          )}
          {kind === 'video' && (
            <video key={url} src={url} controls preload="metadata" className="zoom-fit" />
          )}
          {kind === 'audio' && <audio key={url} src={url} controls preload="metadata" />}
          {kind === 'pdf' && (
            <iframe
              key={url}
              src={url}
              title={`PDF preview of ${entry.name}`}
              className="pdf-frame"
            />
          )}
          {kind === 'text' && <TextPreview shareId={shareId} vpath={entry.vpath} />}
          {kind === null && (
            <p className="muted" role="status">
              No preview for this file type. You can still download it.
            </p>
          )}
        </div>
        <dl className="details" aria-label="File details">
          <dt>Name</dt>
          <dd>{entry.name}</dd>
          <dt>Size</dt>
          <dd>{formatBytes(entry.size)}</dd>
          <dt>Modified</dt>
          <dd>{formatDate(entry.modified_ms)}</dd>
          <dt>Type</dt>
          <dd>{typeLabel(entry)}</dd>
          <dt>Path</dt>
          <dd className="mono">{entry.vpath}</dd>
        </dl>
        <Button variant="primary" icon="download" onClick={() => downloadOne(shareId, entry)}>
          Download
        </Button>
      </div>
    </Drawer>
  );
}
