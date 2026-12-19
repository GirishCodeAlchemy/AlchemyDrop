import { afterEach, beforeEach, vi } from 'vitest';
import { AdminApiError } from '@shared/admin/client';
import type { AdminEvent } from '@shared/api/generated/AdminEvent';
import { CSRF_HEADER, HttpAdminClient } from './HttpAdminClient';

function json(status: number, body: unknown): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

class FakeEventSource {
  static instances: FakeEventSource[] = [];
  static readonly CLOSED = 2;
  onopen: (() => void) | null = null;
  onmessage: ((m: MessageEvent<string>) => void) | null = null;
  onerror: (() => void) | null = null;
  readyState = 1;
  closed = false;
  constructor(readonly url: string) {
    FakeEventSource.instances.push(this);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }
  emit(data: string) {
    this.onmessage?.({ data } as MessageEvent<string>);
  }
}

let fetchSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  FakeEventSource.instances = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  fetchSpy = vi.spyOn(globalThis, 'fetch');
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function lastCall() {
  const [url, init] = fetchSpy.mock.calls.at(-1) as [string, RequestInit];
  return { url, init, headers: init.headers as Record<string, string> };
}

describe('HttpAdminClient', () => {
  it('reads with GET and no CSRF header', async () => {
    fetchSpy.mockResolvedValue(json(200, []));
    await new HttpAdminClient().listShares();
    const { url, init, headers } = lastCall();
    expect(url).toBe('/admin/api/shares');
    expect(init.method).toBe('GET');
    expect(init.credentials).toBe('same-origin');
    expect(headers[CSRF_HEADER]).toBeUndefined();
  });

  it('every state-changing call carries the CSRF header and the right verb and path', async () => {
    const client = new HttpAdminClient();
    const cases: [() => Promise<unknown>, string, string, unknown][] = [
      [() => client.createShare({ paths: ['/a'] }), 'POST', '/admin/api/shares', { paths: ['/a'] }],
      [
        () => client.updateShare('s 1', { password: null }),
        'PATCH',
        '/admin/api/shares/s%201',
        { password: null },
      ],
      [() => client.stopShare('abc'), 'DELETE', '/admin/api/shares/abc', undefined],
      [() => client.kick('sid/1'), 'DELETE', '/admin/api/sessions/sid%2F1', undefined],
      [() => client.signIn('tok'), 'POST', '/admin/api/session', { token: 'tok' }],
    ];
    for (const [call, method, path, body] of cases) {
      fetchSpy.mockResolvedValueOnce(
        method === 'DELETE' ? new Response(null, { status: 204 }) : json(200, {}),
      );
      await call();
      const { url, init, headers } = lastCall();
      expect([init.method, url]).toEqual([method, path]);
      expect(headers[CSRF_HEADER]).toBe('1');
      expect(init.body === undefined ? undefined : JSON.parse(String(init.body))).toEqual(body);
    }
  });

  it('builds the access-log and suggest queries', async () => {
    const client = new HttpAdminClient();
    fetchSpy.mockResolvedValueOnce(json(200, []));
    await client.accessLog('abc', 50);
    expect(lastCall().url).toBe('/admin/api/shares/abc/access-log?limit=50');
    fetchSpy.mockResolvedValueOnce(json(200, { paths: ['/Users/me/Documents/'] }));
    await expect(client.suggestPaths('~/Doc')).resolves.toEqual(['/Users/me/Documents/']);
    expect(lastCall().url).toBe('/admin/api/fs/suggest?prefix=~%2FDoc');
  });

  it('turns API errors into AdminApiError with the server code and message', async () => {
    fetchSpy.mockResolvedValue(
      json(400, { error: { code: 'invalid_path', message: 'that path is hidden' } }),
    );
    const error = await new HttpAdminClient()
      .createShare({ paths: ['/.x'] })
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(AdminApiError);
    expect(error).toMatchObject({
      status: 400,
      code: 'invalid_path',
      message: 'that path is hidden',
    });
  });

  it('reports an unreachable sender and non-JSON failures', async () => {
    fetchSpy.mockRejectedValueOnce(new TypeError('failed'));
    await expect(new HttpAdminClient().info()).rejects.toMatchObject({
      status: 0,
      code: 'network',
    });
    fetchSpy.mockResolvedValueOnce(new Response('oops', { status: 502 }));
    await expect(new HttpAdminClient().info()).rejects.toMatchObject({ status: 502 });
  });

  it('subscribe parses events, reports connection state and closes on unsubscribe', () => {
    const events: AdminEvent[] = [];
    const states: string[] = [];
    const stop = new HttpAdminClient().subscribe(
      (e) => events.push(e),
      (s) => states.push(s),
    );
    const es = FakeEventSource.instances[0] as FakeEventSource;
    expect(es.url).toBe('/admin/api/events');
    es.onopen?.();
    es.emit(JSON.stringify({ type: 'aggregate_rate', bps: 5 }));
    es.emit('not json');
    es.onerror?.();
    es.readyState = FakeEventSource.CLOSED;
    es.onerror?.();
    expect(events).toEqual([{ type: 'aggregate_rate', bps: 5 }]);
    expect(states).toEqual(['open', 'reconnecting', 'closed']);
    stop();
    expect(es.closed).toBe(true);
  });
});
