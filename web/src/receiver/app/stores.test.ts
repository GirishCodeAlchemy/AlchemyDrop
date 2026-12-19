import { beforeEach, describe, expect, it } from 'vitest';
import { etaOf, useDownloads } from './stores';

const started = (transfer: number, label: string, total = 1000) => ({
  transfer,
  kind: 'file' as const,
  label,
  total,
  range_start: 0,
});

describe('downloads store', () => {
  beforeEach(() => useDownloads.setState({ items: [], nextId: 1 }));

  it('a started transfer claims the matching click instead of adding a row', () => {
    const s = useDownloads.getState();
    s.add({ name: 'a.bin', vpath: 'a.bin', size: 1000 });
    s.onStarted(started(5, 'a.bin'));
    const items = useDownloads.getState().items;
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ state: 'active', transferId: 5, bytesDone: 0 });
  });

  it('two clicks on the same name are claimed one at a time, oldest first', () => {
    const s = useDownloads.getState();
    s.add({ name: 'a.bin', vpath: 'a.bin' });
    s.add({ name: 'a.bin', vpath: 'a.bin' });
    useDownloads.getState().onStarted(started(1, 'a.bin'));
    useDownloads.getState().onStarted(started(2, 'a.bin'));
    const items = useDownloads.getState().items;
    expect(items.map((i) => i.transferId).sort()).toEqual([1, 2]);
    expect(items.every((i) => i.state === 'active')).toBe(true);
  });

  it('a transfer without a click (other tab, resume) gets its own row; repeats are ignored', () => {
    useDownloads.getState().onStarted(started(9, 'x.zip', 50));
    useDownloads.getState().onStarted(started(9, 'x.zip', 50));
    const items = useDownloads.getState().items;
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ name: 'x.zip', size: 50, state: 'active' });
  });

  it('progress updates bytes, speed and ETA; finishing maps outcomes', () => {
    const s = useDownloads.getState();
    s.onStarted(started(1, 'a'));
    s.onStarted(started(2, 'b'));
    s.onStarted(started(3, 'c'));
    s.onStarted(started(4, 'd'));
    useDownloads.getState().onProgress({ transfer: 1, sent: 250, total: 1000, rate_bps: 50 });
    expect(useDownloads.getState().items.find((i) => i.transferId === 1)).toMatchObject({
      bytesDone: 250,
      bytesPerSecond: 50,
      etaSeconds: 15,
    });
    const f = (transfer: number, outcome: 'completed' | 'client_aborted' | 'cancelled' | 'error') =>
      useDownloads.getState().onFinished({ transfer, outcome, sent: 10, duration_ms: 1 });
    f(1, 'completed');
    f(2, 'client_aborted');
    f(3, 'cancelled');
    f(4, 'error');
    const by = (t: number) => useDownloads.getState().items.find((i) => i.transferId === t);
    expect(by(1)).toMatchObject({ state: 'done', etaSeconds: null });
    expect(by(2)).toMatchObject({ state: 'failed', note: 'Interrupted' });
    expect(by(3)).toMatchObject({ state: 'failed', note: 'The sender stopped sharing' });
    expect(by(4)).toMatchObject({ state: 'failed' });
    // late progress never resurrects a finished row
    useDownloads.getState().onProgress({ transfer: 1, sent: 999, total: 1000, rate_bps: 1 });
    expect(by(1)?.state).toBe('done');
  });

  it('clearFinished keeps only active rows', () => {
    const s = useDownloads.getState();
    s.add({ name: 'click-only', vpath: '' });
    s.onStarted(started(1, 'running'));
    s.onStarted(started(2, 'finished'));
    useDownloads
      .getState()
      .onFinished({ transfer: 2, outcome: 'completed', sent: 1, duration_ms: 1 });
    useDownloads.getState().clearFinished();
    expect(useDownloads.getState().items.map((i) => i.name)).toEqual(['running']);
  });

  it('etaOf handles unknown totals and idle transfers', () => {
    expect(etaOf(10, undefined, 5)).toBeNull();
    expect(etaOf(10, 100, 0)).toBeNull();
    expect(etaOf(100, 100, 5)).toBe(0);
    expect(etaOf(0, 100, 10)).toBe(10);
  });
});
