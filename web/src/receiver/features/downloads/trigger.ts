import type { EntryDto } from '@shared/api/generated/EntryDto';
import { useToasts } from '@shared/ui';
import { createZip, fileUrl, zipUrl } from '../../api/client';
import { ApiError, describeError } from '../../api/errors';
import { useDownloads } from '../../app/stores';

/** Files fetched back-to-back in "Download separately" (browser limits apply). */
export const MAX_SEPARATE_DOWNLOADS = 20;
/** Pause between triggered downloads so browsers do not drop them. */
export const DOWNLOAD_GAP_MS = 300;

const HINT_KEY = 'ad.multi-download-hint';

function click(url: string, name: string): void {
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.rel = 'noopener';
  a.style.display = 'none';
  document.body.appendChild(a);
  a.click();
  a.remove();
}

function recordStart(entry: Pick<EntryDto, 'name' | 'vpath' | 'size'>): void {
  useDownloads.getState().add({ name: entry.name, vpath: entry.vpath, size: entry.size });
}

/** Starts one browser download (the file route sends `Content-Disposition`). */
export function downloadOne(
  shareId: string,
  entry: Pick<EntryDto, 'name' | 'vpath' | 'size'>,
): void {
  click(fileUrl(shareId, entry.vpath), entry.name);
  recordStart(entry);
}

function showHintOnce(): void {
  try {
    if (window.localStorage.getItem(HINT_KEY)) return;
    window.localStorage.setItem(HINT_KEY, '1');
  } catch {
    /* storage unavailable: show every time */
  }
  useToasts
    .getState()
    .show('If your browser asks, choose “Allow” so it can download several files.', 8000);
}

/** Triggers up to [`MAX_SEPARATE_DOWNLOADS`] downloads, one every 300 ms. Resolves when all started. */
export async function downloadSeparately(
  shareId: string,
  entries: readonly Pick<EntryDto, 'name' | 'vpath' | 'size'>[],
): Promise<number> {
  const batch = entries.slice(0, MAX_SEPARATE_DOWNLOADS);
  if (batch.length > 1) showHintOnce();
  let started = 0;
  for (const entry of batch) {
    downloadOne(shareId, entry);
    started += 1;
    if (started < batch.length) await new Promise((r) => window.setTimeout(r, DOWNLOAD_GAP_MS));
  }
  if (entries.length > batch.length) {
    useToasts
      .getState()
      .show(`Started ${batch.length} downloads. Select the rest again to download more.`);
  }
  return started;
}

/**
 * Plans a ZIP of `paths` and starts its download. The archive size is exact, so the
 * browser shows a real progress bar. Returns `false` (after a toast) if planning failed.
 */
export async function downloadZip(shareId: string, paths: readonly string[]): Promise<boolean> {
  try {
    const zip = await createZip(shareId, { paths: [...paths] });
    useDownloads.getState().add({ name: zip.name, vpath: '', size: zip.size });
    click(zipUrl(shareId, zip.zip_id), zip.name);
    if (zip.skipped > 0) {
      useToasts
        .getState()
        .show(
          `${zip.skipped} item${zip.skipped === 1 ? '' : 's'} could not be read and ${zip.skipped === 1 ? 'was' : 'were'} left out.`,
          8000,
        );
    }
    return true;
  } catch (e) {
    const text = e instanceof ApiError ? describeError(e.app) : 'Could not prepare the ZIP.';
    useToasts.getState().show(text, 8000);
    return false;
  }
}
