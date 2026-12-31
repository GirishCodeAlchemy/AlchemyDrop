import type { AccessLogEntry } from '@shared/api/generated/AccessLogEntry';
import type { AdminEvent } from '@shared/api/generated/AdminEvent';
import type { CreateShareRequest } from '@shared/api/generated/CreateShareRequest';
import type { FsSuggestResponse } from '@shared/api/generated/FsSuggestResponse';
import type { ServerInfo } from '@shared/api/generated/ServerInfo';
import type { ShareCreated } from '@shared/api/generated/ShareCreated';
import type { ShareSettingsPatch } from '@shared/api/generated/ShareSettingsPatch';
import type { ShareStatus } from '@shared/api/generated/ShareStatus';
import type { ShareSummary } from '@shared/api/generated/ShareSummary';
import { AdminApiError, type AdminClient, type ConnectionState } from '@shared/admin/client';

const API = '/admin/api';

/** Header the admin API requires on every state-changing request (CSRF guard). */
export const CSRF_HEADER = 'X-AlchemyDrop-Admin';

interface ErrorBody {
  error?: { code?: string; message?: string };
}

/** Talks to the loopback admin API with `fetch` and `EventSource`. */
export class HttpAdminClient implements AdminClient {
  private async call<T>(method: string, path: string, body?: unknown): Promise<T> {
    const headers: Record<string, string> = { Accept: 'application/json' };
    if (method !== 'GET') headers[CSRF_HEADER] = '1';
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    let res: Response;
    try {
      res = await fetch(`${API}${path}`, {
        method,
        headers,
        credentials: 'same-origin',
        body: body === undefined ? undefined : JSON.stringify(body),
      });
    } catch {
      throw new AdminApiError(0, 'network', 'Cannot reach AlchemyDrop on this computer.');
    }
    if (!res.ok) {
      let parsed: ErrorBody = {};
      try {
        parsed = (await res.json()) as ErrorBody;
      } catch {
        // not JSON: fall through to the generic message
      }
      throw new AdminApiError(
        res.status,
        parsed.error?.code ?? 'error',
        parsed.error?.message ?? `Request failed (${res.status}).`,
      );
    }
    if (res.status === 204) return undefined as T;
    return (await res.json()) as T;
  }

  /** Exchanges the admin token from the dashboard link for the session cookie. */
  async signIn(token: string): Promise<void> {
    await this.call<void>('POST', '/session', { token });
  }

  info(): Promise<ServerInfo> {
    return this.call('GET', '/info');
  }

  listShares(): Promise<ShareSummary[]> {
    return this.call('GET', '/shares');
  }

  createShare(req: CreateShareRequest): Promise<ShareCreated> {
    return this.call('POST', '/shares', req);
  }

  updateShare(id: string, patch: ShareSettingsPatch): Promise<ShareStatus> {
    return this.call('PATCH', `/shares/${encodeURIComponent(id)}`, patch);
  }

  stopShare(id: string): Promise<void> {
    return this.call('DELETE', `/shares/${encodeURIComponent(id)}`);
  }

  kick(sessionId: string): Promise<void> {
    return this.call('DELETE', `/sessions/${encodeURIComponent(sessionId)}`);
  }

  status(id: string): Promise<ShareStatus> {
    return this.call('GET', `/shares/${encodeURIComponent(id)}`);
  }

  accessLog(id: string, limit?: number): Promise<AccessLogEntry[]> {
    const query = limit === undefined ? '' : `?limit=${String(limit)}`;
    return this.call('GET', `/shares/${encodeURIComponent(id)}/access-log${query}`);
  }

  async suggestPaths(prefix: string): Promise<string[]> {
    const res = await this.call<FsSuggestResponse>(
      'GET',
      `/fs/suggest?prefix=${encodeURIComponent(prefix)}`,
    );
    return res.paths;
  }

  subscribe(onEvent: (e: AdminEvent) => void, onState?: (s: ConnectionState) => void): () => void {
    if (typeof EventSource === 'undefined') {
      onState?.('closed');
      return () => undefined;
    }
    const source = new EventSource(`${API}/events`);
    source.onopen = () => onState?.('open');
    source.onmessage = (m: MessageEvent<string>) => {
      try {
        onEvent(JSON.parse(m.data) as AdminEvent);
      } catch {
        // ignore a malformed message rather than tearing the stream down
      }
    };
    source.onerror = () =>
      onState?.(source.readyState === EventSource.CLOSED ? 'closed' : 'reconnecting');
    return () => source.close();
  }
}
