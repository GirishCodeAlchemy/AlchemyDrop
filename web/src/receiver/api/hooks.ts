import {
  keepPreviousData,
  useInfiniteQuery,
  useQuery,
  type InfiniteData,
} from '@tanstack/react-query';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import type { ListResponse } from '@shared/api/generated/ListResponse';
import type { SearchResponse } from '@shared/api/generated/SearchResponse';
import type { ShareInfo } from '@shared/api/generated/ShareInfo';
import { getInfo, listDir, openSession, searchFiles, type SortKey, type SortOrder } from './client';
import { ApiError } from './errors';

export const INFO_POLL_MS = 10_000;

/** Share info, polled to drive the connection pill and detect a stopped share. */
export function useInfo(shareId: string, enabled = true, reauthToken: string | null = null) {
  return useQuery<ShareInfo, ApiError>({
    queryKey: ['info', shareId],
    queryFn: async ({ signal }) => {
      const info = await getInfo(shareId, signal);
      // Expired session but the token still opens it (no password): re-login quietly.
      if (!info.share_id && !info.password_required && reauthToken) {
        try {
          await openSession(shareId, { token: reauthToken });
          return await getInfo(shareId, signal);
        } catch {
          return info;
        }
      }
      return info;
    },
    enabled,
    retry: false,
    refetchInterval: INFO_POLL_MS,
    refetchIntervalInBackground: false,
    staleTime: 5_000,
  });
}

export type Connection = 'connected' | 'reconnecting' | 'disconnected';

/** Maps the polling query onto the three-state connection pill. */
export function connectionOf(q: {
  isError: boolean;
  isSuccess: boolean;
  errorUpdateCount: number;
  error: unknown;
}): Connection {
  if (q.isSuccess) return 'connected';
  if (q.isError && q.error instanceof ApiError && q.error.app.kind === 'network') {
    return q.errorUpdateCount >= 3 ? 'disconnected' : 'reconnecting';
  }
  return q.isError ? 'disconnected' : 'connected';
}

export interface ListArgs {
  shareId: string;
  path: string;
  sort: SortKey;
  order: SortOrder;
}

/** Paged folder listing (cursor pagination, server-side sort). */
export function useList({ shareId, path, sort, order }: ListArgs) {
  return useInfiniteQuery<
    ListResponse,
    ApiError,
    InfiniteData<ListResponse, string | undefined>,
    readonly unknown[],
    string | undefined
  >({
    queryKey: ['list', shareId, path, sort, order],
    initialPageParam: undefined,
    queryFn: ({ pageParam, signal }) =>
      listDir(shareId, { path, sort, order, cursor: pageParam }, signal),
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    retry: (count, error) => error.app.kind === 'busy' && count < 3,
    staleTime: 15_000,
    placeholderData: keepPreviousData,
  });
}

/** All loaded entries of a listing, flattened. */
export function flatten(
  data: InfiniteData<ListResponse, string | undefined> | undefined,
): EntryDto[] {
  return data ? data.pages.flatMap((p) => p.entries) : [];
}

/** Filename search; disabled for empty queries. */
export function useSearch(shareId: string, q: string, scope: string) {
  return useQuery<SearchResponse, ApiError>({
    queryKey: ['search', shareId, q, scope],
    queryFn: ({ signal }) => searchFiles(shareId, q, scope, signal),
    enabled: q.trim().length > 0,
    retry: false,
    staleTime: 10_000,
    placeholderData: keepPreviousData,
  });
}
