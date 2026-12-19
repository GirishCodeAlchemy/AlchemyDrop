import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { Gate } from './Gate';

const root = document.getElementById('root');
if (!root) throw new Error('missing #root');
createRoot(root).render(
  <StrictMode>
    <Gate />
  </StrictMode>,
);
