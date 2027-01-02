import { expect, test } from '@playwright/test';
import { login } from './helpers/login';
import { readFile } from 'node:fs/promises';

test('ナビの競合調査は新画面 /app/competitor を開く', async ({ page }) => {
  await login(page);
  await page.locator('.sm-nav [data-group-id="explore"] summary').click();
  await page.getByRole('link', { name: '競合調査', exact: true }).click();
  await expect(page).toHaveURL(/\/app\/competitor$/);
});

test('競合調査を旧画面から作成し5タブと最低賃金を確認する', async ({ page }) => {
  await login(page);
  await page.goto('/competitor');
  await page.locator('#survey-title').fill('大阪府・施設長');
  await page.locator('#prefecture').selectOption('大阪府');
  await page.locator('input[name="include_google"]').uncheck();
  await page.locator('#csv-file').setInputFiles({
    name: 'competitors.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('タイトル,会社名,勤務地,給与,雇用形態\n施設長,A社,大阪府大阪市,月給 25万円 ~ 30万円,正社員\n施設長,B社,大阪府大阪市,月給 35万円 ~ 40万円,正社員\n'),
  });
  await page.getByRole('button', { name: '画面で確認' }).click();
  await expect(page).toHaveURL(/\/report\/competitor$/);
  await expect(page.locator('#panel-excel')).toBeVisible();
  await expect(page.locator('[role="tab"]')).toHaveCount(5);
  await expect(page.locator('[role="tab"]')).toHaveText(['給与・待遇', 'キーワード', 'Google検索需要', 'Indeed採用レポート', '人口・地域データ']);
  for (const name of ['keyword', 'google', 'indeed', 'population', 'excel']) {
    await page.locator(`#tab-${name}`).click();
    await expect(page.locator(`#panel-${name}`)).toBeVisible();
    await expect(page.locator('[role="tabpanel"]:visible')).toHaveCount(1);
    await expect(page.locator(`#tab-${name}`)).toHaveAttribute('aria-selected', 'true');
  }
  await expect(page.locator('#tab-consultation')).toHaveCount(0);
  await expect(page.locator('#panel-consultation')).toHaveCount(0);
  await page.locator('#tab-population').click();
  const region = page.locator('#panel-population');
  await expect(region).toContainText('1,231');
  await expect(region).toContainText('2026-10-01');
  await expect(region).toContainText('厚生労働省の公式改定一覧');
  await page.locator('#tab-population').focus();
  await page.keyboard.press('Home');
  await expect(page.locator('#panel-excel')).toBeVisible();
});

test('固定PDFを画面遷移せずダウンロードし、CSVエラー後も再試行できる', async ({ page }) => {
  await login(page);
  await page.goto('/competitor');
  await page.locator('#prefecture').selectOption('大阪府');
  await page.locator('input[name="include_google"]').uncheck();
  await page.locator('#csv-file').setInputFiles({
    name: 'empty.csv', mimeType: 'text/csv', buffer: Buffer.from(''),
  });
  const button = page.getByRole('button', { name: 'PDFをダウンロード', exact: true });
  await button.click();
  await expect(page.locator('#submit-status')).toContainText('求人一覧CSVを選択してください');
  await expect(button).toBeEnabled();
  await expect(page).toHaveURL(/\/competitor$/);
  await page.locator('#csv-file').setInputFiles({
    name: 'competitors.csv', mimeType: 'text/csv',
    buffer: Buffer.from('タイトル,会社名,勤務地,給与,雇用形態\n施設長,A社,大阪府大阪市,月給 25万円 ~ 30万円,正社員\n'),
  });
  const downloadEvent = page.waitForEvent('download');
  const responseEvent = page.waitForResponse(r => r.url().endsWith('/report/competitor') && r.request().method() === 'POST');
  await button.click();
  const response = await responseEvent;
  expect(response.status(), await response.text()).toBe(200);
  expect(response.headers()['content-type']).toContain('application/pdf');
  const download = await downloadEvent;
  expect(download.suggestedFilename()).toBe('competitor-report.pdf');
  expect(await download.failure()).toBeNull();
  const bytes = await readFile((await download.path())!);
  expect(bytes.subarray(0, 5).toString()).toBe('%PDF-');
  expect(bytes.length).toBeGreaterThan(10_000);
  await expect(page).toHaveURL(/\/competitor$/);
  await expect(page.locator('#submit-status')).toContainText('PDFをダウンロードしました');
  await expect(button).toBeEnabled();
  await expect(page.locator('#prefecture')).toHaveValue('大阪府');
});
