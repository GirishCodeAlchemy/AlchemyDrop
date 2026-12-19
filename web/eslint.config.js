import js from '@eslint/js';
import reactHooks from 'eslint-plugin-react-hooks';
import globals from 'globals';
import tseslint from 'typescript-eslint';

/**
 * AGENTS.md §2.8: the receiver UI must work on plain http://192.168.x.x, which is
 * NOT a secure context. Ban the APIs that only exist (or only work) in secure contexts.
 */
const secureContextBans = {
  'no-restricted-properties': [
    'error',
    {
      object: 'navigator',
      property: 'clipboard',
      message: 'Secure-context only. Use a selectable-text fallback.',
    },
    { object: 'navigator', property: 'serviceWorker', message: 'Secure-context only.' },
    { object: 'crypto', property: 'subtle', message: 'Secure-context only.' },
    {
      object: 'window',
      property: 'showSaveFilePicker',
      message: 'File System Access API is secure-context only.',
    },
    {
      object: 'window',
      property: 'showOpenFilePicker',
      message: 'File System Access API is secure-context only.',
    },
    {
      object: 'window',
      property: 'showDirectoryPicker',
      message: 'File System Access API is secure-context only.',
    },
  ],
  'no-restricted-globals': [
    'error',
    { name: 'showSaveFilePicker', message: 'Secure-context only.' },
    { name: 'showOpenFilePicker', message: 'Secure-context only.' },
    { name: 'showDirectoryPicker', message: 'Secure-context only.' },
  ],
};

export default tseslint.config(
  {
    ignores: [
      'dist',
      'node_modules',
      'test-results',
      'playwright-report',
      'e2e/.auth',
      'src/shared/api/generated',
    ],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ['**/*.{ts,tsx}'],
    languageOptions: { globals: { ...globals.browser } },
    plugins: { 'react-hooks': reactHooks },
    rules: { ...reactHooks.configs.recommended.rules },
  },
  {
    files: ['src/receiver/**/*.{ts,tsx}', 'src/shared/**/*.{ts,tsx}'],
    rules: secureContextBans,
  },
  {
    // Only the native window talks to Tauri (plan.md §9.3); the shared components
    // and the other entries stay free of it so they keep working in a browser.
    files: ['src/receiver/**/*.{ts,tsx}', 'src/shared/**/*.{ts,tsx}', 'src/admin/**/*.{ts,tsx}'],
    rules: {
      'no-restricted-imports': [
        'error',
        {
          patterns: [
            {
              group: ['@tauri-apps/*'],
              message: 'Import @tauri-apps/api only in src/desktop.',
            },
          ],
        },
      ],
    },
  },
  {
    files: ['*.config.{js,ts}', 'scripts/**', 'e2e/**'],
    languageOptions: { globals: { ...globals.node } },
  },
);
