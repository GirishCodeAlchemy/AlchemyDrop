/** Everything the UI distinguishes about a failed request. */
export type AppError =
  | { kind: 'not_found' }
  | { kind: 'password_required' }
  | { kind: 'invalid_password' }
  | { kind: 'rate_limited'; retryAfterSeconds: number }
  | { kind: 'busy'; retryAfterSeconds: number }
  | { kind: 'stale_cursor' }
  | { kind: 'range_not_satisfiable' }
  | { kind: 'preview_unsupported' }
  | { kind: 'bad_request'; message: string }
  | { kind: 'network' }
  | { kind: 'server'; status: number; message: string };

/** Thrown by the API client; `app` is the classified error. */
export class ApiError extends Error {
  constructor(readonly app: AppError) {
    super(describeError(app));
    this.name = 'ApiError';
  }
}

/** Maps an HTTP status + JSON error code onto an [`AppError`]. */
export function mapError(
  status: number,
  code: string | undefined,
  message: string | undefined,
  retryAfter: string | null,
): AppError {
  const retryAfterSeconds = Math.max(1, Number.parseInt(retryAfter ?? '', 10) || 2);
  switch (code) {
    case 'password_required':
      return { kind: 'password_required' };
    case 'invalid_password':
      return { kind: 'invalid_password' };
    case 'rate_limited':
      return {
        kind: 'rate_limited',
        retryAfterSeconds: Math.max(1, Number.parseInt(retryAfter ?? '', 10) || 60),
      };
    case 'busy':
      return { kind: 'busy', retryAfterSeconds };
    case 'stale_cursor':
      return { kind: 'stale_cursor' };
    case 'range_not_satisfiable':
      return { kind: 'range_not_satisfiable' };
    case 'preview_unsupported':
      return { kind: 'preview_unsupported' };
    case 'bad_request':
      return { kind: 'bad_request', message: message ?? 'bad request' };
    case 'not_found':
      return { kind: 'not_found' };
    default:
      break;
  }
  if (status === 404) return { kind: 'not_found' };
  return { kind: 'server', status, message: message ?? `request failed (${status})` };
}

/** Human-readable text for an error. */
export function describeError(e: AppError): string {
  switch (e.kind) {
    case 'not_found':
      return 'Not found. The link may be wrong, expired, or the share was stopped.';
    case 'password_required':
      return 'A password is required.';
    case 'invalid_password':
      return 'Wrong password.';
    case 'rate_limited':
      return `Too many attempts. Try again in ${e.retryAfterSeconds} s.`;
    case 'busy':
      return 'The sender is busy. Try again shortly.';
    case 'stale_cursor':
      return 'The folder changed while loading. Reloading…';
    case 'range_not_satisfiable':
      return 'Invalid range.';
    case 'preview_unsupported':
      return 'This file type cannot be previewed.';
    case 'bad_request':
      return e.message;
    case 'network':
      return 'Cannot reach the sender. Check that you are on the same Wi-Fi.';
    case 'server':
      return e.message;
  }
}

export function isAppError(e: unknown, kind: AppError['kind']): boolean {
  return e instanceof ApiError && e.app.kind === kind;
}
