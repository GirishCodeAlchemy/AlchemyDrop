import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { DesktopApp } from './DesktopApp';
import { TauriAdminClient } from './TauriAdminClient';

// The window handles dropped files natively; never let the webview navigate to a dropped file.
for (const type of ['dragover', 'drop'] as const) {
  window.addEventListener(type, (e) => e.preventDefault());
}

const root = document.getElementById('root');
if (!root) throw new Error('missing #root');
createRoot(root).render(
  <StrictMode>
    <DesktopApp client={new TauriAdminClient()} />
  </StrictMode>,
);
