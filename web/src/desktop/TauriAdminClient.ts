import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { AccessLogEntry } from '@shared/api/generated/AccessLogEntry';
import type { AdminEvent } from '@shared/api/generated/AdminEvent';
import type { CreateShareRequest } from '@shared/api/generated/CreateShareRequest';
import type { ServerInfo } from '@shared/api/generated/ServerInfo';
import type { ShareCreated } from '@shared/api/generated/ShareCreated';
import type { ShareSettingsPatch } from '@shared/api/generated/ShareSettingsPatch';
import type { ShareStatus } from '@shared/api/generated/ShareStatus';
import type { ShareSummary } from '@shared/api/generated/ShareSummary';
import { AdminApiError, type AdminClient, type ConnectionState } from '@shared/admin/client';

/** Event names sent by `crates/gui` (keep in sync with `events.rs` / `dnd.rs`). */
export const EVENTS = {
  admin: 'admin://event',
  resync: 'admin://resync',
  drag: 'desktop://drag',
  dropResult: 'desktop://drop-result',
} as const;

/** The drag state the window reports while files are dragged over it. */
export interface DragState {
  state: 'enter' | 'leave';
  count?: number;
}

/** A dropped path that cannot be shared. */
export interface PathProblem {
  name: string;
  code: string;
  message: string;
}

/** What happened to a drop (the window already validated and shared the usable paths). */
export interface DropReport {
  created: string | null;
  errors: PathProblem[];
}

/** What the native window can do beyond the shared admin client. */
export interface DesktopClient extends AdminClient {
  /** Native file or folder picker; resolves to absolute paths (empty if cancelled). */
  pickPaths(kind: 'files' | 'folders'): Promise<string[]>;
  /** Puts text on the system clipboard. */
  copyText(text: string): Promise<boolean>;
  /** Opens a running share's link in the default browser (self-test). */
  openReceiverUrl(shareId: string): Promise<void>;
  /** Hover state of files dragged over the window. */
  onDrag(handler: (d: DragState) => void): () => void;
  /** Result of dropping files onto the window. */
  onDropResult(handler: (r: DropReport) => void): () => void;
}

const STATUS_BY_CODE: Record<string, number> = {
  not_found: 404,
  bad_request: 400,
  invalid_path: 400,
  hidden_or_symlink_root: 400,
  conflict: 409,
  internal: 500,
};

/** Turns a rejected command (`{ code, message }`, or any thrown value) into an [`AdminApiError`]. */
export function toApiError(e: unknown): AdminApiError {
  if (e instanceof AdminApiError) return e;
  if (typeof e === 'object' && e !== null && 'code' in e && 'message' in e) {
    const { code, message } = e as { code: unknown; message: unknown };
    if (typeof code === 'string' && typeof message === 'string') {
      return new AdminApiError(STATUS_BY_CODE[code] ?? 500, code, message);
    }
  }
  const text = typeof e === 'string' ? e : e instanceof Error ? e.message : 'Unexpected error';
  return new AdminApiError(0, 'error', text);
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw toApiError(e);
  }
}

/** Listens until the returned function is called, even if `listen` resolves later. */
function listenTo<T>(event: string, handler: (payload: T) => void): () => void {
  let unlisten: UnlistenFn | undefined;
  let stopped = false;
  void listen<T>(event, (e) => handler(e.payload)).then((fn) => {
    if (stopped) fn();
    else unlisten = fn;
  });
  return () => {
    stopped = true;
    unlisten?.();
  };
}

/** Talks to the sender through Tauri commands and events. The only place that imports `@tauri-apps/api`. */
export class TauriAdminClient implements DesktopClient {
  info(): Promise<ServerInfo> {
    return call('admin_info');
  }

  listShares(): Promise<ShareSummary[]> {
    return call('admin_list_shares');
  }

  createShare(req: CreateShareRequest): Promise<ShareCreated> {
    return call('admin_create_share', {
      paths: req.paths,
      password: req.password,
      expiresInSecs: req.expires_in_secs,
      maxDownloads: req.max_downloads,
      label: req.label,
    });
  }

  updateShare(id: string, patch: ShareSettingsPatch): Promise<ShareStatus> {
    return call('admin_update_share', { id, patch });
  }

  async stopShare(id: string): Promise<void> {
    await call<null>('admin_stop_share', { id });
  }

  async kick(sessionId: string): Promise<void> {
    await call<null>('admin_kick', { sessionId });
  }

  status(id: string): Promise<ShareStatus> {
    return call('admin_status', { id });
  }

  accessLog(id: string, limit?: number): Promise<AccessLogEntry[]> {
    return call('admin_access_log', { id, limit });
  }

  pickPaths(kind: 'files' | 'folders'): Promise<string[]> {
    return call('pick_paths', { kind });
  }

  async copyText(text: string): Promise<boolean> {
    try {
      await call<null>('copy_text', { text });
      return true;
    } catch {
      return false;
    }
  }

  async openReceiverUrl(shareId: string): Promise<void> {
    await call<null>('open_receiver_url', { shareId });
  }

  subscribe(onEvent: (e: AdminEvent) => void, onState?: (s: ConnectionState) => void): () => void {
    const stops = [
      listenTo<AdminEvent>(EVENTS.admin, onEvent),
      listenTo<null>(EVENTS.resync, () => onEvent({ type: 'resync' })),
    ];
    // In-process IPC does not drop; the connection is "open" as soon as we listen.
    onState?.('open');
    return () => stops.forEach((stop) => stop());
  }

  onDrag(handler: (d: DragState) => void): () => void {
    return listenTo<DragState>(EVENTS.drag, handler);
  }

  onDropResult(handler: (r: DropReport) => void): () => void {
    return listenTo<DropReport>(EVENTS.dropResult, handler);
  }
}
