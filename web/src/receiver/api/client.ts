import type { ApiErrorBody } from '@shared/api/generated/ApiErrorBody';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import type { ListResponse } from '@shared/api/generated/ListResponse';
import type { SearchResponse } from '@shared/api/generated/SearchResponse';
import type { HashResponse } from '@shared/api/generated/HashResponse';
import type { SessionRequest } from '@shared/api/generated/SessionRequest';
import type { ShareInfo } from '@shared/api/generated/ShareInfo';
import type { ZipRequest } from '@shared/api/generated/ZipRequest';
import type { ZipResponse } from '@shared/api/generated/ZipResponse';
import { ApiError, mapError } from './errors';

export type SortKey = 'name' | 'size' | 'modified';
export type SortOrder = 'asc' | 'desc';

const base = (shareId: string) => `/api/s/${encodeURIComponent(shareId)}`;

async function send(url: string, init?: RequestInit, signal?: AbortSignal): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(url, { credentials: 'same-origin', ...init, signal: signal ?? null });
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    throw new ApiError({ kind: 'network' });
  }
  if (res.ok) return res;
  let code: string | undefined;
  let message: string | undefined;
  try {
    const body = (await res.json()) as Partial<ApiErrorBody>;
    code = body.error?.code;
    message = body.error?.message;
  } catch {
    /* non-JSON error body */
  }
  throw new ApiError(mapError(res.status, code, message, res.headers.get('Retry-After')));
}

async function json<T>(url: string, signal?: AbortSignal): Promise<T> {
  return (await (await send(url, undefined, signal)).json()) as T;
}

/** Opens a session (sets the HttpOnly cookie). */
export async function openSession(shareId: string, body: SessionRequest): Promise<void> {
  await send(`${base(shareId)}/session`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
}

/** Share metadata (minimal until a session exists). */
export function getInfo(shareId: string, signal?: AbortSignal): Promise<ShareInfo> {
  return json<ShareInfo>(`${base(shareId)}/info`, signal);
}

export interface ListParams {
  path: string;
  cursor?: string | undefined;
  sort: SortKey;
  order: SortOrder;
  limit?: number;
}

/** One page of a directory listing (`""` is the virtual root). */
export function listDir(
  shareId: string,
  p: ListParams,
  signal?: AbortSignal,
): Promise<ListResponse> {
  const q = new URLSearchParams({
    path: p.path,
    sort: p.sort,
    order: p.order,
    limit: String(p.limit ?? 500),
  });
  if (p.cursor) q.set('cursor', p.cursor);
  return json<ListResponse>(`${base(shareId)}/list?${q.toString()}`, signal);
}

/** Metadata of one entry. */
export function statEntry(shareId: string, path: string): Promise<EntryDto> {
  return json<EntryDto>(`${base(shareId)}/stat?${new URLSearchParams({ path }).toString()}`);
}

/** Filename search below `path`. */
export function searchFiles(
  shareId: string,
  q: string,
  path: string,
  signal?: AbortSignal,
): Promise<SearchResponse> {
  const params = new URLSearchParams({ q, path, limit: '200' });
  return json<SearchResponse>(`${base(shareId)}/search?${params.toString()}`, signal);
}

/** Direct download URL for a file. */
export function fileUrl(shareId: string, path: string, download = true): string {
  const q = new URLSearchParams({ path });
  if (download) q.set('dl', '1');
  return `${base(shareId)}/file?${q.toString()}`;
}

/** Inline preview URL (images, media, PDF, text). */
export function previewUrl(shareId: string, path: string): string {
  return `${base(shareId)}/preview?${new URLSearchParams({ path }).toString()}`;
}

/** Reads a text preview and whether the server cut it at 1 MiB. */
export async function fetchTextPreview(
  shareId: string,
  path: string,
  signal?: AbortSignal,
): Promise<{ text: string; truncated: boolean }> {
  const res = await send(previewUrl(shareId, path), undefined, signal);
  return { text: await res.text(), truncated: res.headers.get('X-Truncated') === 'true' };
}

/** Plans a ZIP of `paths`; the response carries the exact size and the id to download. */
export async function createZip(shareId: string, body: ZipRequest): Promise<ZipResponse> {
  const res = await send(`${base(shareId)}/zip`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  return (await res.json()) as ZipResponse;
}

/** Download URL of a planned ZIP. */
export function zipUrl(shareId: string, zipId: string): string {
  return `${base(shareId)}/zip/${encodeURIComponent(zipId)}`;
}

/** SHA-256 of a file: `sha256` when ready, otherwise `state: "computing"` with progress. */
export async function fetchHash(
  shareId: string,
  path: string,
  signal?: AbortSignal,
): Promise<HashResponse> {
  return json<HashResponse>(
    `${base(shareId)}/hash?${new URLSearchParams({ path }).toString()}`,
    signal,
  );
}

/** URL of the server-sent event stream (transfer progress, warnings). */
export function eventsUrl(shareId: string): string {
  return `${base(shareId)}/events`;
}
