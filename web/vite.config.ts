import react from '@vitejs/plugin-react';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

type Entry = 'receiver' | 'admin' | 'desktop';

/** Asset base per entry: the server mounts each bundle at a different URL. */
const BASES: Record<Entry, string> = {
  receiver: '/',
  admin: '/admin/',
  desktop: './',
};

export default defineConfig(({ mode }) => {
  const entry: Entry = mode === 'admin' || mode === 'desktop' ? mode : 'receiver';
  return {
    root: fileURLToPath(new URL(`./src/${entry}`, import.meta.url)),
    base: BASES[entry],
    plugins: [react()],
    resolve: {
      alias: { '@shared': fileURLToPath(new URL('./src/shared', import.meta.url)) },
    },
    build: {
      outDir: fileURLToPath(new URL(`./dist/${entry}`, import.meta.url)),
      emptyOutDir: true,
      sourcemap: false,
    },
    test: {
      root: fileURLToPath(new URL('.', import.meta.url)),
      environment: 'jsdom',
      globals: true,
      setupFiles: ['./src/test-setup.ts'],
      include: ['src/**/*.test.{ts,tsx}'],
    },
  };
});
