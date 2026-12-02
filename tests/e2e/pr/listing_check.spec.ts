import { expect, test } from '@playwright/test';
import { login } from './helpers/login';

test('求人チェックを最新にすると、消えた指摘区分を解除して現在の求人を表示する', async ({ page }) => {
  await login(page);
  await page.route('**/api/listing-check/salary*', (r) => {
    const category = new URL(r.request().url()).searchParams.has('fresh') ? 'B' : 'A';
    const label = `給与区分${category}`;
    return r.fulfill({ json: {
      checked_at: '2026-12-01T00:00:00Z', total_listings: 1, flagged_listings: 1, ended_listings: 0,
      unconfirmed_listings: 0, min_wage_source: 'fixture', counts: [{ category, label, severity: 'strong', count: 1 }],
      findings: [{ category, category_label: label, severity: 'strong', listing_id: category, hrh_id: category, hrh_url: null,
        hubspot_url: '', name: `求人${category}`, detail: '給与を確認', prefecture: '東京都' }],
    } });
  });
  await page.goto('/app/listing-check');
  const filter = page.getByRole('group', { name: '区分で絞り込む' });
  await filter.getByRole('button', { name: /給与区分A/ }).click();
  await expect(filter.getByRole('button', { name: /給与区分A/ })).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: '最新にする' }).click();
  await expect(page.getByText('求人B', { exact: true })).toBeVisible();
  await expect(filter.getByRole('button', { name: 'すべて' })).toHaveAttribute('aria-pressed', 'true');
});
