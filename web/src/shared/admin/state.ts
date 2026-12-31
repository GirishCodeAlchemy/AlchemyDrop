import type { AdminEvent } from '../api/generated/AdminEvent';
import type { SessionInfo } from '../api/generated/SessionInfo';
import type { ShareStatus } from '../api/generated/ShareStatus';
import type { StopReason } from '../api/generated/StopReason';
import type { TransferInfo } from '../api/generated/TransferInfo';
import type { ConnectionState } from './client';

/** A share on screen: its status, and why it ended once it has. */
export interface ShareView {
  status: ShareStatus;
  ended?: StopReason;
}

export interface AdminState {
  /** Share ids in creation order. */
  order: string[];
  shares: Record<string, ShareView>;
  aggregateBps: number;
  connection: ConnectionState;
  loaded: boolean;
}

export const initialState: AdminState = {
  order: [],
  shares: {},
  aggregateBps: 0,
  connection: 'reconnecting',
  loaded: false,
};

export type Action =
  | { type: 'loaded'; statuses: ShareStatus[] }
  | { type: 'status'; status: ShareStatus }
  | { type: 'event'; event: AdminEvent }
  | { type: 'connection'; state: ConnectionState }
  | { type: 'dismiss'; id: string };

function withShare(
  state: AdminState,
  id: string,
  change: (view: ShareView) => ShareView,
): AdminState {
  const view = state.shares[id];
  if (!view) return state;
  return { ...state, shares: { ...state.shares, [id]: change(view) } };
}

/** Counters in `summary`/`totals` follow the lists they summarize. */
function recount(status: ShareStatus): ShareStatus {
  const rate = status.transfers.reduce((sum, t) => sum + t.rate_bps, 0);
  return {
    ...status,
    summary: {
      ...status.summary,
      receivers: status.sessions.length,
      active_transfers: status.transfers.length,
    },
    totals: {
      ...status.totals,
      receivers: status.sessions.length,
      active_transfers: status.transfers.length,
      rate_bps: rate,
    },
  };
}

function setStatus(state: AdminState, status: ShareStatus): AdminState {
  const id = status.summary.id;
  const existing = state.shares[id];
  if (existing?.ended) return state;
  return {
    ...state,
    order: state.order.includes(id) ? state.order : [...state.order, id],
    shares: { ...state.shares, [id]: { status } },
  };
}

function applyEvent(state: AdminState, event: AdminEvent): AdminState {
  switch (event.type) {
    case 'aggregate_rate':
      return { ...state, aggregateBps: event.bps };
    case 'share_updated':
      return withShare(state, event.share.id, (v) => ({
        ...v,
        status: { ...v.status, summary: event.share },
      }));
    case 'session_opened':
      return withShare(state, event.share, (v) => ({
        ...v,
        status: recount({
          ...v.status,
          sessions: [...v.status.sessions.filter((s) => s.id !== event.session.id), event.session],
        }),
      }));
    case 'session_closed':
      return withShare(state, event.share, (v) => ({
        ...v,
        status: recount({
          ...v.status,
          sessions: v.status.sessions.filter((s) => s.id !== event.session),
          transfers: v.status.transfers.filter((t) => t.session !== event.session),
        }),
      }));
    case 'transfer_started':
      return withShare(state, event.share, (v) => ({
        ...v,
        status: recount({
          ...v.status,
          transfers: [
            ...v.status.transfers.filter((t) => t.id !== event.transfer.id),
            event.transfer,
          ],
        }),
      }));
    case 'transfer_progress':
      return withShare(state, event.share, (v) => ({
        ...v,
        status: recount({
          ...v.status,
          transfers: v.status.transfers.map((t) =>
            t.id === event.transfer
              ? { ...t, sent: event.sent, total: event.total, rate_bps: event.rate_bps }
              : t,
          ),
        }),
      }));
    case 'transfer_finished':
      return withShare(state, event.share, (v) => ({
        ...v,
        status: recount({
          ...v.status,
          transfers: v.status.transfers.filter((t) => t.id !== event.transfer),
        }),
      }));
    case 'share_stopped':
      return {
        ...withShare(state, event.id, (v) => ({
          ended: event.reason,
          status: recount({ ...v.status, sessions: [], transfers: [] }),
        })),
        aggregateBps: 0,
      };
    default:
      // share_created / warning / resync are handled by the hook (they need a fetch or a toast).
      return state;
  }
}

export function reducer(state: AdminState, action: Action): AdminState {
  switch (action.type) {
    case 'loaded': {
      let next: AdminState = { ...state, loaded: true };
      const live = new Set(action.statuses.map((s) => s.summary.id));
      // Shares that vanished without an event are dropped; ended ones stay until dismissed.
      const keep = next.order.filter((id) => live.has(id) || next.shares[id]?.ended);
      next = {
        ...next,
        order: keep,
        shares: Object.fromEntries(
          keep.flatMap((id) => (next.shares[id] ? [[id, next.shares[id]]] : [])),
        ),
      };
      for (const status of action.statuses) next = setStatus(next, status);
      return next;
    }
    case 'status':
      return setStatus(state, action.status);
    case 'event':
      return applyEvent(state, action.event);
    case 'connection':
      return { ...state, connection: action.state };
    case 'dismiss': {
      const rest = { ...state.shares };
      delete rest[action.id];
      return { ...state, order: state.order.filter((id) => id !== action.id), shares: rest };
    }
  }
}

/** Speed of one receiver: the sum of its transfers (the API's snapshot lags). */
export function sessionRate(session: SessionInfo, transfers: readonly TransferInfo[]): number {
  return transfers.filter((t) => t.session === session.id).reduce((sum, t) => sum + t.rate_bps, 0);
}

/** Bytes of one receiver: the snapshot, plus anything its live transfers report beyond it. */
export function sessionBytes(session: SessionInfo, transfers: readonly TransferInfo[]): number {
  const live = transfers
    .filter((t) => t.session === session.id)
    .reduce((sum, t) => sum + t.sent, 0);
  return Math.max(session.bytes_sent, live);
}
