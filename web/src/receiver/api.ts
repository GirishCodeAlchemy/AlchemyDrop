import type { ApiErrorBody } from '@shared/api/generated/ApiErrorBody';
import type { ListResponse } from '@shared/api/generated/ListResponse';
import type { SessionRequest } from '@shared/api/generated/SessionRequest';
import type { ShareInfo } from '@shared/api/generated/ShareInfo';

/** A failed API call, with the server's machine-readable code when present. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'ApiError';
  }
}

async function toError(res: Response): Promise<ApiError> {
  let code = 'unknown';
  let message = `request failed (${res.status})`;
  try {
    const body = (await res.json()) as Partial<ApiErrorBody>;
    if (body.error) {
      code = body.error.code;
      message = body.error.message;
    }
  } catch {
    /* non-JSON error body */
  }
  return new ApiError(res.status, code, message);
}

const base = (shareId: string) => `/api/s/${encodeURIComponent(shareId)}`;

/** Opens a session (sets the HttpOnly cookie). */
export async function openSession(shareId: string, body: SessionRequest): Promise<void> {
  const res = await fetch(`${base(shareId)}/session`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    credentials: 'same-origin',
  });
  if (!res.ok) throw await toError(res);
}

/** Share metadata (minimal until a session exists). */
export async function getInfo(shareId: string): Promise<ShareInfo> {
  const res = await fetch(`${base(shareId)}/info`, { credentials: 'same-origin' });
  if (!res.ok) throw await toError(res);
  return (await res.json()) as ShareInfo;
}

/** One page of a directory listing (`""` is the virtual root). */
export async function listDir(
  shareId: string,
  path: string,
  cursor?: string,
): Promise<ListResponse> {
  const q = new URLSearchParams({ path, limit: '500' });
  if (cursor) q.set('cursor', cursor);
  const res = await fetch(`${base(shareId)}/list?${q.toString()}`, { credentials: 'same-origin' });
  if (!res.ok) throw await toError(res);
  return (await res.json()) as ListResponse;
}

/** Download URL for a file. */
export function fileUrl(shareId: string, path: string): string {
  const q = new URLSearchParams({ path, dl: '1' });
  return `${base(shareId)}/file?${q.toString()}`;
}

/** Extracts the share id from `/s/<id>` or `/s/<id>/…`. */
export function shareIdFromPath(pathname: string): string | null {
  const m = /^\/s\/([^/]+)/.exec(pathname);
  return m?.[1] ? decodeURIComponent(m[1]) : null;
}

/** Extracts the token from a `#k=<token>` fragment. */
export function tokenFromHash(hash: string): string | null {
  const m = /^#k=(.+)$/.exec(hash);
  return m?.[1] ? decodeURIComponent(m[1]) : null;
}

/** Parent of a virtual path (`""` stays `""`). */
export function parentPath(path: string): string {
  const i = path.lastIndexOf('/');
  return i < 0 ? '' : path.slice(0, i);
}
