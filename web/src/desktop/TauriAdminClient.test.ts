import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AdminEvent } from '@shared/api/generated/AdminEvent';
import { AdminApiError } from '@shared/admin/client';
import { EVENTS, TauriAdminClient, toApiError } from './TauriAdminClient';

type Call = { cmd: string; args: unknown };

/** Installs a fake backend that records every command. */
function backend(handler: (cmd: string, args: unknown) => unknown = () => null): Call[] {
  const calls: Call[] = [];
  mockIPC(
    (cmd, args) => {
      if (cmd.startsWith('plugin:event|')) return undefined;
      calls.push({ cmd, args });
      return handler(cmd, args);
    },
    { shouldMockEvents: true },
  );
  return calls;
}

afterEach(() => {
  clearMocks();
});

describe('TauriAdminClient commands', () => {
  it('calls each admin command with camelCase arguments and returns the result', async () => {
    const calls = backend((cmd) => {
      switch (cmd) {
        case 'admin_info':
          return { host: 'mbp', iface: 'en0', ip: '10.0.0.2', port: 47800, mode: 'http' };
        case 'admin_list_shares':
          return [];
        case 'admin_create_share':
          return { id: 'abc', url: 'u', qr_svg: '', roots: [] };
        case 'admin_access_log':
          return [];
        default:
          return null;
      }
    });
    const client = new TauriAdminClient();

    expect((await client.info()).host).toBe('mbp');
    expect(await client.listShares()).toEqual([]);
    const created = await client.createShare({
      paths: ['/Users/me/Docs'],
      password: 'pw',
      expires_in_secs: 3600,
      max_downloads: 2,
      label: 'Docs',
    });
    expect(created.id).toBe('abc');
    await client.updateShare('abc', { password: null, max_downloads: 5 });
    await client.stopShare('abc');
    await client.kick('sess-1');
    await client.status('abc').catch(() => undefined);
    await client.accessLog('abc', 100);
    await client.openReceiverUrl('abc');

    expect(calls.map((c) => c.cmd)).toEqual([
      'admin_info',
      'admin_list_shares',
      'admin_create_share',
      'admin_update_share',
      'admin_stop_share',
      'admin_kick',
      'admin_status',
      'admin_access_log',
      'open_receiver_url',
    ]);
    expect(calls[2]?.args).toEqual({
      paths: ['/Users/me/Docs'],
      password: 'pw',
      expiresInSecs: 3600,
      maxDownloads: 2,
      label: 'Docs',
    });
    // The patch body keeps the server's snake_case names; `null` means "remove".
    expect(calls[3]?.args).toEqual({ id: 'abc', patch: { password: null, max_downloads: 5 } });
    expect(calls[5]?.args).toEqual({ sessionId: 'sess-1' });
    expect(calls[7]?.args).toEqual({ id: 'abc', limit: 100 });
    expect(calls[8]?.args).toEqual({ shareId: 'abc' });
  });

  it('picks files or folders through the native dialog command', async () => {
    const calls = backend(() => ['/Users/me/Docs', '/Users/me/Pics']);
    const client = new TauriAdminClient();
    expect(await client.pickPaths('folders')).toEqual(['/Users/me/Docs', '/Users/me/Pics']);
    await client.pickPaths('files');
    expect(calls.map((c) => c.args)).toEqual([{ kind: 'folders' }, { kind: 'files' }]);
  });

  it('copyText resolves false instead of throwing when the clipboard fails', async () => {
    backend(() => {
      throw { code: 'internal', message: 'no clipboard' };
    });
    expect(await new TauriAdminClient().copyText('x')).toBe(false);
    clearMocks();
    const calls = backend();
    expect(await new TauriAdminClient().copyText('http://x')).toBe(true);
    expect(calls[0]).toEqual({ cmd: 'copy_text', args: { text: 'http://x' } });
  });

  it('maps `{ code, message }` rejections to AdminApiError', async () => {
    backend(() => {
      throw { code: 'hidden_or_symlink_root', message: 'cannot share .ssh: hidden' };
    });
    const error = await new TauriAdminClient().createShare({ paths: ['/x/.ssh'] }).catch((e) => e);
    expect(error).toBeInstanceOf(AdminApiError);
    expect(error).toMatchObject({ code: 'hidden_or_symlink_root', status: 400 });
    expect(error.message).toContain('hidden');
  });

  it('toApiError copes with strings, errors and unknown values', () => {
    expect(toApiError('boom')).toMatchObject({ code: 'error', message: 'boom' });
    expect(toApiError(new Error('bad'))).toMatchObject({ message: 'bad' });
    expect(toApiError(42).message).toBe('Unexpected error');
    expect(toApiError({ code: 1, message: 2 }).code).toBe('error');
    const existing = new AdminApiError(404, 'not_found', 'x');
    expect(toApiError(existing)).toBe(existing);
    expect(toApiError({ code: 'not_found', message: 'nope' }).status).toBe(404);
  });
});

describe('TauriAdminClient events', () => {
  it('forwards admin events, turns a resync event into {type: resync}, and stops on unsubscribe', async () => {
    backend();
    const client = new TauriAdminClient();
    const seen: AdminEvent[] = [];
    const onState = vi.fn();
    const stop = client.subscribe((e) => seen.push(e), onState);
    expect(onState).toHaveBeenCalledWith('open');

    // `listen` registers asynchronously.
    await vi.waitFor(async () => {
      await emit(EVENTS.admin, { type: 'aggregate_rate', bps: 7 });
      expect(seen).toContainEqual({ type: 'aggregate_rate', bps: 7 });
    });
    await emit(EVENTS.resync, null);
    await vi.waitFor(() => expect(seen).toContainEqual({ type: 'resync' }));

    stop();
    const before = seen.length;
    await emit(EVENTS.admin, { type: 'aggregate_rate', bps: 8 });
    await new Promise((r) => setTimeout(r, 20));
    expect(seen).toHaveLength(before);
  });

  it('delivers drag state and drop results to their handlers', async () => {
    backend();
    const client = new TauriAdminClient();
    const drags: string[] = [];
    const drops: unknown[] = [];
    const stopDrag = client.onDrag((d) => drags.push(d.state));
    const stopDrop = client.onDropResult((r) => drops.push(r));

    await vi.waitFor(async () => {
      await emit(EVENTS.drag, { state: 'enter', count: 2 });
      expect(drags).toContain('enter');
    });
    await emit(EVENTS.drag, { state: 'leave' });
    const report = {
      created: 'abc',
      errors: [{ name: '.ssh', code: 'hidden_or_symlink_root', message: 'm' }],
    };
    await vi.waitFor(async () => {
      await emit(EVENTS.dropResult, report);
      expect(drops).toContainEqual(report);
    });
    stopDrag();
    stopDrop();
  });

  it('an unsubscribe before listen resolves still removes the listener', async () => {
    backend();
    const client = new TauriAdminClient();
    const seen: AdminEvent[] = [];
    client.subscribe((e) => seen.push(e))(); // immediately unsubscribed
    await new Promise((r) => setTimeout(r, 20));
    await emit(EVENTS.admin, { type: 'aggregate_rate', bps: 1 });
    await new Promise((r) => setTimeout(r, 20));
    expect(seen).toEqual([]);
  });
});
