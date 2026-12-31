import type { AccessLogEntry } from '../api/generated/AccessLogEntry';
import type { AdminEvent } from '../api/generated/AdminEvent';
import type { CreateShareRequest } from '../api/generated/CreateShareRequest';
import type { ServerInfo } from '../api/generated/ServerInfo';
import type { ShareCreated } from '../api/generated/ShareCreated';
import type { ShareSettingsPatch } from '../api/generated/ShareSettingsPatch';
import type { ShareStatus } from '../api/generated/ShareStatus';
import type { ShareSummary } from '../api/generated/ShareSummary';

export type ConnectionState = 'open' | 'reconnecting' | 'closed';

/**
 * Everything the dashboard needs from the sender. The browser build talks to
 * the loopback admin API (`HttpAdminClient`); the desktop window (`TauriAdminClient`)
 * implements the same interface over Tauri commands.
 */
export interface AdminClient {
  info(): Promise<ServerInfo>;
  listShares(): Promise<ShareSummary[]>;
  createShare(req: CreateShareRequest): Promise<ShareCreated>;
  updateShare(id: string, patch: ShareSettingsPatch): Promise<ShareStatus>;
  stopShare(id: string): Promise<void>;
  kick(sessionId: string): Promise<void>;
  status(id: string): Promise<ShareStatus>;
  accessLog(id: string, limit?: number): Promise<AccessLogEntry[]>;
  /** Streams events until the returned function is called. */
  subscribe(onEvent: (e: AdminEvent) => void, onState?: (s: ConnectionState) => void): () => void;
  /** Path completion (browser dashboard only). */
  suggestPaths?(prefix: string): Promise<string[]>;
}

/** A failed admin call; `code` is the API's error code (`not_found`, `bad_request`, …). */
export class AdminApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'AdminApiError';
  }
}
