import { expect, test, type Page } from '@playwright/test';
import { E2E_EMAIL } from './helpers/fixture_values';
import { login } from './helpers/login';

// /app/dummy の React 描画には frontend の build (static/app) が要る。
// ナビは旧シェル (dashboard_inline.html) と React (AppShell) が同じ Rust 定義 (src/handlers/nav.rs) から描く。
test.describe('AppShell', () => {
  test('/app/dummy が React で描画され、ヘッダーにログインメールが出る', async ({ page }) => {
    await login(page);
    await page.goto('/app/dummy');
    await expect(page.locator('#app-root header')).toContainText(E2E_EMAIL);
  });

  // 上の段と、まとまりごとの中身を [名前, [中の画面...]] にする
  const menu = (page: Page) =>
    page.locator('nav.sm-nav').evaluate((nav) =>
      Array.from(nav.children).map((el) => [
        (el.querySelector('summary') ?? el).textContent?.replace('▾', '').trim(),
        Array.from(el.querySelectorAll('.sm-item .sm-label')).map((i) => i.textContent),
      ]),
    );

  test('旧シェル・React・独立ページのメニューが同じになる', async ({ page }) => {
    await login(page);
    const legacy = await menu(page);
    // fixture のサーバは GEMINI/キーワード系 env 無し・非 admin・パスワードログイン
    expect(legacy).toEqual([
      ['案件管理', []],
      ['求人チェック', []],
      ['調べる', ['媒体分析', '競合調査', '採用市場', '地域分析', '地図', '企業検索', '職種辞典', '資格辞書']],
      ['数字', ['営業KPI', 'コンサルKPI', 'コンサルKPI（前の画面）']],
    ]);
    for (const path of ['/app/dummy', '/app/consulting-v2', '/sales-kpi', '/consulting']) {
      await page.goto(path);
      await page.locator('nav.sm-nav').waitFor();
      expect(await menu(page), path).toEqual(legacy);
    }
    // 今の画面とまとまりに印が付く
    await expect(page.locator('.sm-nav .sm-current summary')).toContainText('数字');
    await expect(page.locator('.sm-nav [aria-current=page] .sm-label')).toHaveText('コンサルKPI（前の画面）');
  });

  test('CRM ではふだん隠れ、画面の高さを変えずに、最上端とキーボードで降りてくる', async ({ page }) => {
    await login(page);
    await page.goto('/app/crm?mode=fixture');
    const nav = page.locator('#site-menu-slot .sm-nav');
    await nav.waitFor({ state: 'attached' });
    await page.locator('#app-root > .crm-app').waitFor(); // 読み込み中の文は余白を持つので、画面が出てから測る
    await page.mouse.move(600, 400);
    await expect(nav).not.toBeInViewport();
    expect(await page.locator('#app-root').evaluate((e) => e.getBoundingClientRect().top)).toBe(0);
    await page.mouse.move(600, 2);
    await expect(nav).toBeInViewport();
    await nav.locator('[data-group-id="numbers"] summary').click();
    await page.mouse.move(600, 600);
    await expect(nav.getByRole('link', { name: '営業KPI' })).toBeInViewport(); // 開いている間は隠れない
    await page.keyboard.press('Escape');
    await expect(nav.locator('[data-group-id="numbers"]')).not.toHaveAttribute('open');
  });

  test('キーボードで開いて選べ、Esc と外のクリックで閉じ、狭い画面でもはみ出さない', async ({ page }) => {
    await login(page);
    await page.goto('/app/dummy');
    const group = page.locator('.sm-nav [data-group-id="numbers"]');
    await group.locator('summary').focus();
    await page.keyboard.press('Enter');
    await expect(group).toHaveAttribute('open');
    await page.keyboard.press('ArrowDown');
    await expect(group.getByRole('link', { name: '営業KPI' })).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(group).not.toHaveAttribute('open');
    await expect(group.locator('summary')).toBeFocused();
    await group.locator('summary').click();
    await page.locator('#app-root h1').first().click();
    await expect(group).not.toHaveAttribute('open');

    await page.setViewportSize({ width: 375, height: 700 });
    for (const g of await page.locator('.sm-nav summary').all()) {
      await g.click();
      const over = await page.evaluate(() => {
        const wide = document.documentElement.clientWidth;
        return Array.from(document.querySelectorAll('.sm-nav .sm-top, .sm-nav [open] .sm-panel')).filter((e) => {
          const r = e.getBoundingClientRect();
          return r.left < 0 || r.right > wide;
        }).length;
      });
      expect(over).toBe(0);
    }
  });

  test('/app/dummy の React シェルが配信される (未ビルドの注記ではない)', async ({ page }) => {
    await login(page);
    const res = await page.goto('/app/dummy');
    expect(res?.status()).toBe(200);
    await expect(page.locator('#app-root')).toBeAttached();
    await expect(page.getByRole('heading', { name: 'フロントエンド未ビルド' })).toHaveCount(0);
  });
});
