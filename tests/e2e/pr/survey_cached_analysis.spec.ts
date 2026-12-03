import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';
import { login } from './helpers/login';
import { PR_BASE_URL } from './helpers/fixture_values';

test('媒体分析は同じアップロードの集計を再表示し、未指定と期限切れを区別する', async ({ page }) => {
  await login(page);
  const path = '/api/survey/analyze';
  const empty = await page.request.get(path);
  expect(await empty.text()).toContain('CSVをアップロードしてください');

  const upload = await page.request.post('/api/survey/upload', {
    headers: { Origin: PR_BASE_URL, 'X-Requested-With': 'fetch' },
    multipart: {
      csv_file: {
        name: 'sample.csv',
        mimeType: 'text/csv',
        buffer: readFileSync(join(__dirname, '../../fixtures/competitor/sp_utf8.csv')),
      },
      source_type: 'indeed_sp',
      wage_mode: 'monthly',
    },
  });
  expect(upload.ok()).toBe(true);
  const first = await upload.text();
  expect(first).toContain('data-total="60"');
  const sessionId = /data-session-id="([^"]+)"/.exec(first)?.[1];
  if (!sessionId) throw new Error('媒体分析のアップロードにセッションIDがありません');

  await page.goto(`${path}?session_id=${encodeURIComponent(sessionId)}`);
  await expect(page.locator('#survey-executive-summary')).toHaveAttribute('data-total', '60');
  await expect(page.locator('#survey-action-bar')).toHaveAttribute('data-session-id', sessionId);
  const missing = await page.request.get(path, { params: { session_id: 's_expired_fixture' } });
  expect(await missing.text()).toContain('保持期限が切れました');
});
