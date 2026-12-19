import { EmptyState } from '../ui';
import { ShareCard, type ShareCardProps } from './ShareCard';
import type { ShareView } from './state';

interface Props extends Omit<ShareCardProps, 'view'> {
  shares: readonly ShareView[];
}

/** Every share the sender is running (or has just ended). */
export function ShareList({ shares, ...handlers }: Props) {
  if (shares.length === 0) {
    return (
      <EmptyState title="Nothing is being shared">
        Add a file or folder above to get a link and a QR code for other devices on your network.
      </EmptyState>
    );
  }
  return (
    <div className="adm-shares">
      {shares.map((v) => (
        <ShareCard key={v.status.summary.id} view={v} {...handlers} />
      ))}
    </div>
  );
}
