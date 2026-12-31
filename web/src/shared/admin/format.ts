/** Decimal sizes, matching the terminal UI (`1.2 GB`, `680 MB`). */
export function formatBytes(n: number): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  let value = n;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  const name = units[unit] ?? 'B';
  return unit === 0 || value >= 10 ? `${Math.round(value)} ${name}` : `${value.toFixed(1)} ${name}`;
}

/** Speed, e.g. `85 MB/s`. */
export function formatRate(bps: number): string {
  return `${formatBytes(bps)}/s`;
}

/** A length of time: `45s`, `12m 05s`, `1h 59m`, `2d 3h`. */
export function formatSpan(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s`;
  if (s < 172_800)
    return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, '0')}m`;
  return `${Math.floor(s / 86_400)}d ${Math.floor((s % 86_400) / 3600)}h`;
}

/** Remaining time of a transfer, `ETA 4s`, or `ETA —` when unknown. */
export function formatEta(sent: number, total: number | undefined, rate: number): string {
  if (total === undefined || rate <= 0 || total <= sent) return 'ETA —';
  return `ETA ${formatSpan(Math.ceil((total - sent) / rate) * 1000)}`;
}

/** Whole percent, or `undefined` when the total is unknown. */
export function percent(sent: number, total: number | undefined): number | undefined {
  if (total === undefined || total <= 0) return undefined;
  return Math.min(100, Math.floor((sent * 100) / total));
}

/** `Expires in 1h 45m`, `No expiry` or `Expiring now`. */
export function expiryText(expiresAt: number | undefined, now: number): string {
  if (expiresAt === undefined) return 'No expiry';
  const left = expiresAt - now;
  return left <= 0 ? 'Expiring now' : `Expires in ${formatSpan(Math.ceil(left / 1000) * 1000)}`;
}

/** Local time `HH:MM:SS` of a Unix timestamp in milliseconds. */
export function formatClock(ms: number): string {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/** Expiry choices offered by the forms (seconds; `null` = never). */
export const EXPIRY_PRESETS: readonly { label: string; secs: number | null }[] = [
  { label: 'Never', secs: null },
  { label: '15 minutes', secs: 900 },
  { label: '1 hour', secs: 3600 },
  { label: '2 hours', secs: 7200 },
  { label: '8 hours', secs: 28_800 },
  { label: '24 hours', secs: 86_400 },
];
