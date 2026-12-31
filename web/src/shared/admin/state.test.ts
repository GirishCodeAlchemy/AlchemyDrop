import type { AdminEvent } from '../api/generated/AdminEvent';
import type { ShareStatus } from '../api/generated/ShareStatus';
import { initialState, reducer, sessionBytes, sessionRate, type AdminState } from './state';

function status(id = 'abc'): ShareStatus {
  return {
    summary: {
      id,
      roots: [],
      url: `http://x/s/${id}#k=t`,
      created_at: 0,
      password_set: false,
      downloads_completed: 0,
      receivers: 0,
      active_transfers: 0,
      bytes_sent: 0,
    },
    sessions: [],
    transfers: [],
    totals: {
      receivers: 0,
      active_transfers: 0,
      downloads_completed: 0,
      bytes_sent: 0,
      rate_bps: 0,
    },
    qr_svg: '',
  };
}

const session = {
  id: 's1',
  share: 'abc',
  ip: '10.0.0.5',
  user_agent: 'Chrome/macOS',
  connected_at: 0,
  bytes_sent: 0,
  rate_bps: 0,
  active_transfers: 0,
};

function run(events: AdminEvent[], from?: AdminState): AdminState {
  let state = from ?? reducer(initialState, { type: 'loaded', statuses: [status()] });
  for (const event of events) state = reducer(state, { type: 'event', event });
  return state;
}

describe('dashboard state', () => {
  it('follows a download from sign-in to completion', () => {
    const mid = run([
      { type: 'session_opened', share: 'abc', session },
      {
        type: 'transfer_started',
        share: 'abc',
        transfer: {
          id: 7,
          session: 's1',
          kind: 'zip',
          label: 'All.zip',
          sent: 0,
          total: 1000,
          rate_bps: 0,
        },
      },
      {
        type: 'transfer_progress',
        share: 'abc',
        session: 's1',
        transfer: 7,
        sent: 400,
        total: 1000,
        rate_bps: 200,
      },
      { type: 'aggregate_rate', bps: 200 },
    ]);
    const view = mid.shares.abc?.status;
    expect(view?.sessions).toHaveLength(1);
    expect(view?.transfers[0]).toMatchObject({ sent: 400, rate_bps: 200 });
    expect(view?.summary).toMatchObject({ receivers: 1, active_transfers: 1 });
    expect(mid.aggregateBps).toBe(200);
    expect(sessionRate(session, view?.transfers ?? [])).toBe(200);
    expect(sessionBytes(session, view?.transfers ?? [])).toBe(400);

    const done = run(
      [
        {
          type: 'transfer_finished',
          share: 'abc',
          session: 's1',
          transfer: 7,
          outcome: 'completed',
          sent: 1000,
          duration_ms: 5,
        },
      ],
      mid,
    );
    expect(done.shares.abc?.status.transfers).toEqual([]);
    expect(done.shares.abc?.status.summary.active_transfers).toBe(0);
  });

  it('closing a session removes its transfers too', () => {
    const state = run([
      { type: 'session_opened', share: 'abc', session },
      {
        type: 'transfer_started',
        share: 'abc',
        transfer: { id: 1, session: 's1', kind: 'file', label: 'a', sent: 0, rate_bps: 0 },
      },
      { type: 'session_closed', share: 'abc', session: 's1', reason: 'kicked' },
    ]);
    expect(state.shares.abc?.status.sessions).toEqual([]);
    expect(state.shares.abc?.status.transfers).toEqual([]);
  });

  it('a stopped share stays on screen as ended until dismissed, and refreshes cannot revive it', () => {
    const stopped = run([
      { type: 'session_opened', share: 'abc', session },
      { type: 'share_stopped', id: 'abc', reason: 'expired' },
    ]);
    expect(stopped.shares.abc?.ended).toBe('expired');
    expect(stopped.shares.abc?.status.sessions).toEqual([]);
    const stale = status();
    stale.sessions = [session];
    const refreshed = reducer(stopped, { type: 'loaded', statuses: [stale] });
    expect(refreshed.shares.abc?.ended).toBe('expired');
    expect(refreshed.shares.abc?.status.sessions).toEqual([]);
    const dismissed = reducer(refreshed, { type: 'dismiss', id: 'abc' });
    expect(dismissed.order).toEqual([]);
    expect(dismissed.shares).toEqual({});
  });

  it('a refresh drops shares that vanished without an event and keeps creation order', () => {
    let state = reducer(initialState, { type: 'loaded', statuses: [status('a'), status('b')] });
    expect(state.order).toEqual(['a', 'b']);
    state = reducer(state, { type: 'loaded', statuses: [status('b'), status('c')] });
    expect(state.order).toEqual(['b', 'c']);
  });

  it('settings changes arrive with share_updated', () => {
    const updated = { ...status().summary, password_set: true, max_downloads: 3 };
    const state = run([{ type: 'share_updated', share: updated }]);
    expect(state.shares.abc?.status.summary).toMatchObject({
      password_set: true,
      max_downloads: 3,
    });
  });
});
