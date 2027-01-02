import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import { serveLegacyCdnLocally } from './helpers/legacy_cdn';
import { login } from './helpers/login';

test.beforeEach(async ({ page, context }) => {
  await serveLegacyCdnLocally(context);
  await login(page);
});

test('タブの503を表示し、同じタブを再取得できる', async ({ page }) => {
  let requests = 0;
  await page.route('**/tab/regional_analysis', (route) => {
    requests++;
    return requests === 1
      ? route.fulfill({ status: 503, body: 'unavailable' })
      : route.fulfill({ contentType: 'text/html; charset=utf-8', body: '<h2>地域分析のテストデータ</h2>' });
  });
  await page.goto('/?tab=/tab/company');
  await page.locator('#company-search-input').waitFor();
  const explore = page.locator('.sm-nav [data-group-id="explore"]');
  await explore.locator('summary').click();
  await explore.getByRole('button', { name: '地域分析', exact: true }).click();
  await expect(explore).not.toHaveAttribute('open'); // 選んだら閉じる
  const alert = page.locator('#content [role="alert"]');
  await expect(alert).toContainText('503');
  await expect(page.locator('#content .skeleton')).toHaveCount(0);
  await alert.getByRole('button', { name: 'もう一度読み込む' }).click();
  await expect(page.getByRole('heading', { name: '地域分析のテストデータ' })).toBeVisible();
  expect(requests).toBe(2);
});

test('職種と資格の詳細の遷移・失敗・履歴で選択タブが本文に一致する', async ({ page }) => {
  // 本文の相互リンクだけを用意し、ナビ・キャッシュ・履歴は実シェルを通す。
  const job = '/tab/driver/71';
  const license = '/tab/license/test';
  const link = (url: string, text: string) =>
    `<a href="${url}" hx-get="${url}" hx-push-url="true" hx-target="#content">${text}</a>`;
  await page.route((url) => url.pathname === job, (route) => route.fulfill({
    contentType: 'text/html; charset=utf-8', body: '<h2>運転職</h2>' + link(license, '関連資格'),
  }));
  let failures = 1;
  await page.route((url) => url.pathname === license, (route) => failures-- > 0
    ? route.fulfill({ status: 503 })
    : route.fulfill({ contentType: 'text/html; charset=utf-8', body: '<h2>運転免許</h2>' + link(job, '関連職業') }));
  async function check(heading: string, tab: string) {
    await expect(page.getByRole('heading', { name: heading })).toBeVisible();
    await expect(page.locator('.sm-nav [aria-current=page] .sm-label')).toHaveText(tab);
    await expect(page.locator('.sm-nav .sm-current summary')).toContainText('調べる');
  }
  await page.goto('/?tab=' + job);
  await check('運転職', '職種辞典');
  await page.getByRole('link', { name: '関連資格' }).click();
  const alert = page.locator('#content [role="alert"]');
  await expect(alert).toContainText('503');
  await check('運転職', '職種辞典');
  await expect(page).toHaveURL(/\/$/);
  await alert.getByRole('button').click();
  await check('運転免許', '資格辞書');
  await expect(page).toHaveURL(new RegExp(license + '$'));
  await page.getByRole('link', { name: '関連職業' }).click();
  await check('運転職', '職種辞典');
  await expect(page).toHaveURL(new RegExp(job + '$'));
  await page.goBack();
  await check('運転免許', '資格辞書');
  await page.goBack();
  await check('運転職', '職種辞典');
  await page.goForward();
  await check('運転免許', '資格辞書');
});

for (const failedAsset of ['leaflet.js', 'leaflet.css']) {
  test(`地図の ${failedAsset} が失敗したとき再試行で一度だけ初期化する`, async ({ page }) => {
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    const requests = new Map<string, number>();
    await page.route('https://unpkg.com/leaflet@1.9.4/dist/*', (route) => {
      const asset = path.basename(new URL(route.request().url()).pathname);
      const count = (requests.get(asset) ?? 0) + 1;
      requests.set(asset, count);
      if (asset === failedAsset && count === 1) return route.abort();
      return route.fulfill({
        path: path.resolve(__dirname, '../../../node_modules/leaflet/dist', asset),
        contentType: asset.endsWith('.css') ? 'text/css' : 'application/javascript',
        headers: { 'access-control-allow-origin': '*' },
      });
    });
    await page.route('https://*.tile.openstreetmap.org/**', (route) => route.abort());
    await page.goto('/?tab=/tab/jobmap');
    const alert = page.locator('#jm-map-error');
    await expect(alert).toBeVisible();
    await expect(page.locator('#jm-search-btn')).toBeDisabled();
    const ready = page.locator('#jm-map');
    await ready.evaluate((map) => map.addEventListener('jobmap:ready', () => {
      map.dataset.readyCount = String(Number(map.dataset.readyCount ?? 0) + 1);
    }));
    await alert.getByRole('button').evaluate((button: HTMLButtonElement) => {
      button.click();
      button.click();
    });
    await expect(ready).toHaveAttribute('data-ready-count', '1');
    // HTMX can re-evaluate a partial's script. The same element retains its live map and layers.
    const script = await page.locator('script[src*="/postingmap.js"]').getAttribute('src');
    await page.addScriptTag({ url: script! });
    await alert.getByRole('button', { includeHidden: true }).evaluate((button: HTMLButtonElement) => button.click());
    await expect(ready).toHaveAttribute('data-ready-count', '1');
    await expect(ready.locator('.leaflet-map-pane')).toHaveCount(1);
    await expect(page.locator('#jm-search-btn')).toBeEnabled();
    await expect(alert).toBeHidden();
    expect(requests.get(failedAsset)).toBe(2);
    expect(requests.get(failedAsset === 'leaflet.js' ? 'leaflet.css' : 'leaflet.js')).toBe(1);
    expect(errors).toEqual([]);
  });
}

test('両シェルから説明書の直URLを開け、データ範囲とナビの説明が一致する', async ({ page }) => {
  async function guideText(page: Page, root: string) {
    await expect(page.locator(root).getByRole('heading', { name: '📖 取扱説明書' })).toBeVisible();
    return page.locator(root).locator('p, th, td, summary').allTextContents();
  }
  await page.goto('/?tab=/tab/guide');
  const legacy = await guideText(page, '#content');
  await expect(page.locator('header a[href*="guide"]')).toHaveCount(0);
  await page.goto('/app/dummy');
  await expect(page.locator('header')).toContainText('ログイン');
  await expect(page.locator('header a[href*="guide"]')).toHaveCount(0);
  await page.goto('/app/guide');
  const react = await guideText(page, '[data-testid="guide-root"]');
  expect(react).toEqual(legacy);
  expect(react.join(' ')).toContain('「採用市場」はIndeedの集計データ');
  expect(react.join(' ')).toContain('「媒体分析」はアップロードした');
  expect(react.join(' ')).not.toContain('全9タブ');
});
