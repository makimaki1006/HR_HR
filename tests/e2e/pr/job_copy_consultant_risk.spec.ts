import { expect, test } from '@playwright/test';
import { login } from './helpers/login';
import { demoHome } from '../../../frontend/src/screens/job-copy/demoHome';
import { demoOwnerTodo } from '../../../frontend/src/screens/job-copy/demoOwnerTodo';
import { detailFixture, riskFixture, riskRow, scopeFixture } from '../../../frontend/src/screens/job-copy/consultantRisk.testFixtures';

test('危ない案件・詳細・次の予定・担当切替・URLの往復', async ({ page }) => {
  await page.route('**/api/job-copy/consultant-scope?*', route => route.fulfill({ json: { ...scopeFixture, owner: new URL(route.request().url()).searchParams.get('owner') ?? '11' } }));
  await page.route('**/api/job-copy/consultant-risk?*', route => {
    const other = new URL(route.request().url()).searchParams.get('owner') === '22';
    return route.fulfill({ json: { ...riskFixture, rows: other ? [{ ...riskRow, deal_id: '102', name: '架空の採用支援B', consultant: '架空の担当B', company: '架空の運輸B' }] : riskFixture.rows } });
  });
  await page.route('**/api/consulting/deal-detail?*', route => route.fulfill({ json: detailFixture }));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 1, next_offset: null, listings: [{ id: '501' }] } }));
  await page.route('**/api/crm/workspace/deals/101?*', route => route.fulfill({ json: { hubspot_portal_id: '123', selected: { deal: { actionyotei: '2026-10-21', actionnaiyou: 'call' } }, partial: [] } }));
  await page.route('**/api/crm/deals/101/edit-schema', route => route.fulfill({ json: { writes_enabled: true, editable: [{ object: 'deal', name: 'actionyotei', type: 'date' }, { object: 'deal', name: 'actionnaiyou', type: 'enumeration', options: [{ value: 'call', label: '電話' }] }] } }));
  await login(page);
  await page.goto('/app/job-copy?view=risk&owner=11&owner_field=consultant');
  // 既定はタグ2つ以上（1つだけの2件は件数だけ出して外す）
  await expect(page.getByRole('note')).toContainText('タグが2つ以上の案件 1件を出しています');
  await expect(page.getByRole('note')).toContainText('タグが1つだけの案件 2件は出していません');
  await expect(page.getByRole('link', { name: riskRow.name, exact: true })).toHaveCount(1);
  await expect(page.getByRole('link', { name: '架空の採用支援C' })).toHaveCount(0);
  await page.getByRole('checkbox', { name: 'タグが1つだけの案件も出す' }).check();
  await expect(page).toHaveURL(/risk_all=1/);
  const fresh = page.getByRole('region', { name: '新しくタグが付いた案件' });
  const ongoing = page.getByRole('region', { name: '前回から続いている案件' });
  await expect(fresh.getByRole('heading', { level: 2 })).toHaveText('新しくタグが付いた案件 2件');
  await expect(ongoing.getByRole('heading', { level: 2 })).toHaveText('前回から続いている案件 1件');
  const mixed = fresh.getByRole('row').filter({ has: page.getByRole('link', { name: riskRow.name, exact: true }) });
  await expect(mixed.getByRole('listitem')).toHaveText(['満足度が4以下新', '満了まで60日以内']);
  await expect(mixed.getByRole('listitem').nth(0)).toHaveClass('cr-new');
  await expect(mixed.getByRole('listitem').nth(1)).not.toHaveClass('cr-new');
  await expect(mixed.getByRole('cell').nth(3)).toHaveText('1日前');
  await expect(mixed.getByText('2026/10/16から')).toHaveCount(1);
  await expect(page.getByRole('link', { name: riskRow.name, exact: true })).toHaveCount(1);
  // 案件名は案件のページへのリンク、詳細は「詳細 ▸」で開く。
  await expect(ongoing.getByRole('link')).toHaveText(['架空の採用支援C']);
  await expect(ongoing.getByRole('button')).toHaveText(['詳細 ▸']);
  await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveCount(1);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const dir = process.env.CONSULTANT_SCREENSHOT_DIR;
  if (dir) await page.screenshot({ path: `${dir}/risk-list.png`, fullPage: false });
  await expect(fresh.getByRole('link', { name: riskRow.name, exact: true })).toHaveAttribute('href', /deal=101/);
  await fresh.getByRole('button', { name: `${riskRow.name}の詳細を開く`, exact: true }).click();
  const detail = page.getByRole('dialog');
  await expect(detail.getByText('採用状況を確認し、次の打ち合わせを決めた。')).toBeVisible();
  await expect(detail).toContainText('最後の接触1日前');
  await expect(detail).toContainText('最後のMTG2026/10/01');
  await expect(detail.getByRole('heading', { name: '2026/10/18 電話' })).toBeVisible();
  await expect(detail.getByRole('link', { name: '求人の画面を開く' })).toHaveAttribute('href', /deal=101&listing=501/);
  await expect(detail.getByRole('link', { name: 'HubSpotで開く' })).toHaveAttribute('href', /record\/0-3\/101$/);
  expect(await detail.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  if (dir) await page.screenshot({ path: `${dir}/risk-detail.png`, fullPage: false });
  await detail.getByRole('button', { name: 'この予定を済みにして、次の予定を入れる…' }).click();
  const plan = page.getByRole('dialog', { name: 'この予定を済みにして、次の予定を入れる' });
  await expect(plan.getByLabel('日付')).toBeVisible(); await expect(plan.getByLabel('内容')).toBeVisible();
  await plan.getByRole('button', { name: '閉じる' }).click();
  await detail.getByRole('button', { name: '閉じる' }).click();
  await page.getByRole('combobox', { name: '担当者', exact: true }).fill('架空の担当B'); await await page.getByRole('combobox', { name: '担当者', exact: true }).press('Enter');
  await expect(fresh).toContainText('架空の採用支援B'); await expect(fresh).not.toContainText('架空の採用支援A');
  await page.reload(); await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveValue('架空の担当B');
  await expect(fresh).toContainText('架空の採用支援B');
  if (dir) await page.screenshot({ path: `${dir}/risk-owner.png`, fullPage: false });
  await page.getByRole('navigation', { name: '案件管理のメニュー' }).getByRole('button', { name: '案件一覧', exact: true }).click();
  await expect(page).toHaveURL(/owner=22/); await expect(page).toHaveURL(/view=deals/);
  await page.goBack(); await expect(fresh).toContainText('架空の採用支援B');
  await expect(page.getByRole('combobox', { name: '担当の種類' })).toHaveValue('consultant');
});

// 危ない案件から開いた案件のページは、「← アラート案件に戻る」でアラート案件に戻る。
test('危ない案件から開いた案件のページから、アラート案件に戻る', async ({ page }) => {
  await page.route('**/api/job-copy/consultant-scope?*', route => route.fulfill({ json: { ...scopeFixture, owner: new URL(route.request().url()).searchParams.get('owner') ?? '11' } }));
  await page.route('**/api/job-copy/consultant-risk?*', route => route.fulfill({ json: riskFixture }));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 0, next_offset: null, listings: [], deals: [], titles: [] } }));
  await login(page);
  await page.goto('/app/job-copy?deal=101&from=risk&owner=11&owner_field=consultant');
  const menu = page.getByRole('navigation', { name: '案件管理のメニュー' });
  await expect(menu.getByRole('button', { name: 'アラート案件', exact: true })).toHaveAttribute('aria-current', 'page');
  await page.getByRole('button', { name: 'アラート案件に戻る', exact: true }).click();
  await expect(page).toHaveURL(/view=risk/);
  const params = new URL(page.url()).searchParams;
  expect(params.has('deal')).toBe(false); expect(params.has('from')).toBe(false);
  expect(params.get('owner')).toBe('11');
  await expect(page.getByRole('link', { name: riskRow.name, exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'アラート案件に戻る', exact: true })).toHaveCount(0);
});

// 共通メニューのホームは、固定一覧・求人の選択状態も解除する。
test('固定一覧・求人詳細からホームへ戻り、担当を保つ', async ({ page }) => {
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: { ...demoHome, work: { ...demoOwnerTodo, owner: '22' } } }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-19T00:00:00Z', capture_bundle: { schemaVersion: 1, jobs: [] }, results: [] } }));
  await page.route('**/api/job-copy/listings/501/versions', route => route.fulfill({ status: 503, json: {} }));
  await login(page);
  for (const query of ['source=fixed&data=actual', 'listing=501']) {
    await page.goto(`/app/job-copy?${query}&owner=22&owner_field=consultant`);
    await page.getByRole('navigation', { name: '案件管理のメニュー' }).getByRole('button', { name: 'サマリー', exact: true }).click();
    await expect(page.getByRole('heading', { level: 1, name: /^サマリー — / })).toHaveText('サマリー — 合成担当B（退職）さんの担当分');
    await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveValue('合成担当B（退職）');
    expect(new URL(page.url()).searchParams.has('listing')).toBe(false);
    expect(new URL(page.url()).searchParams.has('source')).toBe(false);
    expect(new URL(page.url()).searchParams.has('data')).toBe(false);
  }
});


test('求人作業中も担当選択が開いていて切り替えられる', async ({ page }) => {
  await page.route('**/api/job-copy/consultant-scope?*', route => route.fulfill({ json: { ...scopeFixture, owner: new URL(route.request().url()).searchParams.get('owner') ?? '11' } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-19T00:00:00Z', capture_bundle: { schemaVersion: 1, jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy?source=fixed&data=actual&owner=11&owner_field=consultant');
  const owner = page.getByRole('combobox', { name: '担当者', exact: true });
  await expect(owner).toHaveValue('架空の担当A');
  await owner.fill('架空の担当B'); await owner.press('Enter');
  await expect(owner).toHaveValue('架空の担当B');
  await expect(page).toHaveURL(/owner=22/);
  await expect(page).toHaveURL(/source=fixed/);
});
