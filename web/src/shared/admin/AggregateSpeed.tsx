import { formatRate } from './format';

/** Combined speed of every transfer, for the page header. */
export function AggregateSpeed({ bps }: { bps: number }) {
  return (
    <span className="adm-speed" role="status" aria-label="Total speed">
      <span aria-hidden="true">▼</span> {formatRate(bps)}
    </span>
  );
}
