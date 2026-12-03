import { expect, test } from '@playwright/test';
import { serveLegacyCdnLocally } from './helpers/legacy_cdn';
import { login } from './helpers/login';
import { applyReasonFixture } from '../../../frontend/src/screens/job-copy/applyReason.testFixtures';
import { riskFixture, scopeFixture } from '../../../frontend/src/screens/job-copy/consultantRisk.testFixtures';

test('応募理由の画面: 求人のメニューから開き、期間・地域・表の切り替えで値が変わる', async ({ page, context }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.route('**/api/job-copy/consultant-scope?*', route => route.fulfill({ json: scopeFixture }));
  await page.route('**/api/job-copy/consultant-risk?*', route => route.fulfill({ json: riskFixture }));
  await page.route('**/api/job-copy/apply-reasons?*', route => route.fulfill({ json: applyReasonFixture }));
  await serveLegacyCdnLocally(context);
  await login(page);
  await page.goto('/app/job-copy?view=risk&owner=11&owner_field=consultant');
  const menu = page.getByRole('navigation', { name: '案件管理のメニュー' });
  // 応募理由は「求人」のメニューの中の切り替えにある
  await menu.getByRole('button', { name: '求人一覧', exact: true }).click();
  await page.getByRole('group', { name: '求人のメニュー' }).getByRole('button', { name: '応募理由' }).click();
  await expect(page).toHaveURL(/view=reasons/);
  await expect(menu.getByRole('button', { name: '求人一覧', exact: true })).toHaveAttribute('aria-current', 'page');
  await expect(page.getByRole('heading', { level: 2, name: '応募理由の地域・職種別' })).toBeVisible();
  await expect(page.getByText('応募動機を聞けた応募 6 件／全応募 13,454 件（0.0%）')).toBeVisible();
  // 注意書きは ⓘ「数え方と注意」に畳んである。開くと読める
  await page.locator('summary', { hasText: '数え方と注意' }).click();
  await expect(page.getByText('応募動機は複数選べるので、1 件の応募が複数の列に入ることがあります。')).toBeVisible();
  await expect(page.getByText('選択式の記録は 2026/09/18 の応募からです。それより前の応募には値がありません。')).toBeVisible();
  await page.locator('summary', { hasText: '数え方と注意' }).click(); // 閉じて表を操作する
  const table = page.getByRole('table', { name: '地域別の応募動機' });
  await expect(table.getByRole('columnheader').nth(1)).toHaveText('給与／手当');
  await expect(table.getByRole('row').nth(1)).toContainText('神奈川県');
  await expect(table.getByRole('row').nth(1).getByRole('cell').last()).toHaveText('3');
  await page.getByRole('combobox', { name: '期間' }).selectOption('1');
  await expect(page).toHaveURL(/period=1/);
  await expect(page.getByText('応募動機を聞けた応募 4 件／全応募 2,914 件（0.1%）')).toBeVisible();
  await expect(table.getByRole('row').nth(1).getByRole('cell').last()).toHaveText('2');
  await page.getByRole('combobox', { name: '期間' }).selectOption('6');
  await page.getByRole('combobox', { name: '地域' }).selectOption('job');
  await expect(table.getByRole('row').nth(1).getByRole('cell').last()).toHaveText('4');
  await table.getByRole('button', { name: '神奈川県の市区町村を開く' }).click();
  await expect(table.getByRole('row').nth(2)).toContainText('横浜市');
  await expect(table.getByRole('row').nth(3)).toContainText('平塚市');
  await page.getByRole('button', { name: '勤務条件の優先順位' }).click();
  await expect(page).toHaveURL(/reason=priority/);
  await expect(page.getByText('勤務条件の優先順位を聞けた応募 3 件／全応募 13,454 件（0.0%）')).toBeVisible();
  await expect(page.getByRole('table', { name: '地域別の勤務条件の優先順位' })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(errors).toEqual([]);
});
