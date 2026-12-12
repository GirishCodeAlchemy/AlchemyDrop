import { ESLint } from 'eslint';

describe('secure-context lint rule', () => {
  it('flags banned APIs in receiver code', async () => {
    const eslint = new ESLint({ cwd: process.cwd() });
    const [result] = await eslint.lintText(
      'export const a = navigator.clipboard;\nexport const b = window.showSaveFilePicker;\nexport const c = crypto.subtle;\nexport const d = navigator.serviceWorker;\n',
      { filePath: 'src/receiver/__banned.ts' },
    );
    const ruleIds = result?.messages.map((m) => m.ruleId) ?? [];
    expect(ruleIds.filter((r) => r === 'no-restricted-properties')).toHaveLength(4);
  });
});
