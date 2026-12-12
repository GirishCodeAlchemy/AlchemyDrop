import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { PlaceholderPage } from '@shared/PlaceholderPage';

const root = document.getElementById('root');
if (!root) throw new Error('missing #root');
createRoot(root).render(
  <StrictMode>
    <PlaceholderPage title="receiver" healthUrl="/healthz" />
  </StrictMode>,
);
