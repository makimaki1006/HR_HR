import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test } from '@playwright/test';
import { boardFixture, boardRows, firstRows } from '../../../frontend/src/screens/job-copy/dealBoard.testFixtures';
import { demoHome } from '../../../frontend/src/screens/job-copy/demoHome';
import { demoOwnerTodo } from '../../../frontend/src/screens/job-copy/demoOwnerTodo';
import { login } from './helpers/login';

test('案件一覧の印・日付・並べ替え・絞り込み・20件送りと戻る', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  const requests: string[] = [];
  await page.route('**/api/job-copy/deals?*', route => {
    requests.push(route.request().url());
    const owner = new URL(route.request().url()).searchParams.get('owner') ?? '11';
    return route.fulfill({ json: { ...boardFixture, rows: owner === '22' ? [] : boardRows, work: { ...demoOwnerTodo, owner } } });
  });
  // 「いい」の印: いい案件の集計にある案件（100 と 105）だけを出す
  await page.route('**/api/job-copy/consultant-good?*', route => route.fulfill({ json: { status: 'ready', data_day: '2026-10-15', previous_day: null, comparison: 'unavailable', rows: ['100', '105'].map(id => ({ deal_id: id, name: `架空の採用支援${String(Number(id) - 99).padStart(2, '0')}`, company: null, consultant: '合成担当A', flags: [], risk_flags: [], good_flags: [{ key: 'applications', label: '応募 3 → 7', new: false, since: null }], days_left: null, days_since_contact: null, mtg_last: null, actionyotei: null, actionnaiyou: null })) } }));
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: { ...demoHome, work: demoOwnerTodo } }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capture_bundle: { schemaVersion: 1, jobs: [] }, results: [] } }));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 0, listings: [], deals: [], titles: [] } }));
  await login(page); await page.goto('/app/job-copy?owner=11&owner_field=consultant');
  await page.getByRole('navigation', { name: '案件管理のメニュー' }).getByRole('button', { name: '案件一覧', exact: true }).click();
  await expect(page).toHaveURL(/view=deals/);
  await expect(page.getByRole('heading', { name: '案件一覧' })).toBeVisible();
  const table = page.locator('.db-table');
  await expect(table.locator('tbody > tr')).toHaveCount(20);
  await expect(table.locator('tbody > tr').first()).toContainText('架空の採用支援01');
  await expect(page.getByText('23件・1 / 2ページ')).toBeVisible();
  // 集計の日付は「数え方」に畳んである。開いて確かめ、閉じて先へ進む。
  const rules = page.locator('details.db-rules > summary');
  await rules.click();
  await expect(page.getByText(/2026\/10\/15 時点（前日の集計）/)).toBeVisible();
  await rules.click();
  await expect(table.locator('.db-reason-urgent', { hasText: 'MTGが60日以上' })).toHaveAttribute('title', 'MTGが60日以上空いている（最後のMTGから 107 日）');
  await expect(page.getByRole('checkbox', { name: '終わった案件も出す' })).not.toBeChecked();
  await expect(page.getByRole('combobox', { name: '並べ替え' })).toHaveCount(0);
  await expect(page.getByText('並び: タグが多い順', { exact: true })).toBeVisible();
  await expect(table.locator('thead th[aria-sort="descending"]')).toHaveCount(0);
  const crumbs = page.getByRole('navigation', { name: '現在地' });
  await expect(crumbs).toContainText('案件管理案件一覧');
  const controls = page.locator('.db-filters');
  const layout = await controls.locator('select, input[type=checkbox]').evaluateAll(elements => elements.map(el => ({ top: el.getBoundingClientRect().top, center: el.getBoundingClientRect().top + el.getBoundingClientRect().height / 2 })));
  expect(Math.max(...layout.map(box => box.center)) - Math.min(...layout.map(box => box.center))).toBeLessThan(3);
  const rowHeight = await table.locator('tbody > tr').first().evaluate(el => el.getBoundingClientRect().height);
  // 応募動機の状況を案件名の下に1行足す。
  expect(rowHeight).toBeLessThan(90);
  expect(await page.locator('.db-board').evaluate(el => el.scrollWidth > el.clientWidth)).toBe(false);
  const dir = process.env.BOARD_SCREENSHOT_DIR;
  if (dir) await page.screenshot({ path: `${dir}/deals-1440.png`, fullPage: true });
  const marks = page.getByRole('group', { name: 'タグで絞る' });
  const nps = marks.getByRole('button', { name: '定期の満足度が低い 1', exact: true });
  await nps.click();
  await expect(nps).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByText('1件・1 / 1ページ')).toBeVisible();
  await expect(table.locator('tbody > tr')).toHaveCount(1);
  await expect(marks.getByRole('button', { name: 'MTGが60日以上空いている 1', exact: true })).toBeVisible();
  if (dir) await page.screenshot({ path: `${dir}/deals-filtered.png`, fullPage: true });
  await nps.click();
  await expect(page.getByText('23件・1 / 2ページ')).toBeVisible();
  await marks.getByRole('button', { name: '定期の満足度が低い 1', exact: true }).click();
  await marks.getByRole('button', { name: 'すべて 23', exact: true }).click();
  const zero = marks.getByRole('button', { name: '採用単価が高い 0', exact: true });
  await expect(zero).toHaveClass(/db-zero/);
  await zero.click();
  await expect(table).toContainText('条件に合う案件はありません');
  await marks.getByRole('button', { name: 'すべて 23', exact: true }).click();
  // 既定の列は 8 つ。採用・採用単価・金額・採用目標は「詳しい数字」を開くと出る
  await expect(page.getByRole('region', { name: '絞り込み中の応募数' }).locator('strong')).toHaveText(['24件', '1件', '+23件']);
  await expect(table.locator('thead th')).toHaveText(['案件・顧客 ⇅', '契約回数', 'タグ ⇅', '応募（HubSpot・直近4週） ⇅', '契約期間・経過日数', '満了まで ⇅', '最後の接触 ⇅', '最後のMTG ⇅', '満足度 ⇅', '担当 ⇅', '詳しい数字・詳細']);
  // 「順調」は印の先頭（すべての次）に並ぶ
  await expect(marks.getByRole('button').nth(1)).toHaveText(/^順調\s*2$/);
  const good = marks.getByRole('button', { name: '順調 2', exact: true });
  await good.click();
  await expect(table.locator('tbody > tr')).toHaveCount(2);
  await expect(table.locator('tbody > tr').first()).toContainText('架空の採用支援01');
  await expect(page).toHaveURL(/deals_reason=good/);
  await expect(page.getByRole('region', { name: '絞り込み中の応募数' }).locator('strong')).toHaveText(['6件', '1件', '+5件']);
  await good.click();
  await expect(page.getByText('23件・1 / 2ページ')).toBeVisible();
  await table.locator('tbody > tr').first().getByRole('button', { name: '架空の採用支援01の詳しい数字を開く' }).click();
  await expect(table.locator('.db-detail').getByRole('columnheader', { name: /定期の満足度/ })).toBeVisible();
  await expect(table.locator('.db-detail tbody td').nth(3)).toHaveText('4');
  await expect(table.locator('.db-detail')).toContainText('媒体の応募（直近4週） 50件');
  await expect(table.locator('.db-detail')).toContainText('案件に記録された応募');
  await expect(table.locator('.db-detail tbody td').nth(7)).toHaveText('¥50,000');
  await expect(table.locator('.db-detail tbody td').nth(8)).toHaveText('¥100,000');
  await expect(table.locator('.db-detail tbody td').last()).toContainText('2 / 10人');
  await table.getByRole('button', { name: '架空の採用支援01の詳しい数字を開く' }).click();
  await expect(table.locator('.db-detail')).toHaveCount(0);
  await table.getByRole('columnheader', { name: /応募（HubSpot・直近4週）/ }).getByRole('button').click();
  await expect(table.getByRole('columnheader', { name: /応募（HubSpot・直近4週）/ })).toHaveAttribute('aria-sort', 'descending');
  await expect(table.locator('tbody > tr').first()).toContainText('架空の採用支援24');
  await table.getByRole('columnheader', { name: /応募（HubSpot・直近4週）/ }).getByRole('button').click();
  await expect(table.getByRole('columnheader', { name: /応募（HubSpot・直近4週）/ })).toHaveAttribute('aria-sort', 'ascending');
  await expect(table.locator('tbody > tr').first()).toContainText('架空の採用支援01');
  await table.getByRole('columnheader', { name: /応募（HubSpot・直近4週）/ }).getByRole('button').click();
  await page.getByRole('button', { name: '次の20件' }).click();
  await expect(page.getByText('23件・2 / 2ページ')).toBeVisible();
  await expect(table.locator('tbody > tr:not(.db-detail)')).toHaveCount(3);
  await page.getByLabel('終わった案件も出す').check();
  await expect(page.getByText('24件・1 / 2ページ')).toBeVisible();
  await page.getByRole('combobox', { name: 'パイプライン', exact: true }).selectOption('743961896');
  await expect(table.locator('tbody > tr')).toHaveCount(1);
  await expect(table).toContainText('記録なし（対象外）');
  await page.getByRole('combobox', { name: '担当者', exact: true }).fill('合成担当B（退職）'); await await page.getByRole('combobox', { name: '担当者', exact: true }).press('Enter');
  await expect(table).toContainText('条件に合う案件はありません');
  expect(requests.some(url => new URL(url).searchParams.get('owner') === '22')).toBe(true);
  await page.getByRole('combobox', { name: '担当者', exact: true }).fill('合成担当A'); await await page.getByRole('combobox', { name: '担当者', exact: true }).press('Enter');
  await page.getByRole('combobox', { name: 'パイプライン', exact: true }).selectOption('all');
  await page.getByRole('button', { name: '標準の並びに戻す' }).click();
  const overflow = await page.locator('.db-board').evaluate(el => el.scrollWidth > el.clientWidth);
  expect(overflow).toBe(false);

  // 案件名は案件のページへのリンク、小窓は「詳細 ▸」で開く。
  await expect(page.getByRole('link', { name: '架空の採用支援01', exact: true })).toHaveAttribute('href', /[?&]deal=100(?:&|$)/);
  await page.getByRole('button', { name: '架空の採用支援01の詳細を開く', exact: true }).click();
  await expect(page).toHaveURL(/risk_deal=100/);
  const detail = page.getByRole('dialog');
  await expect(detail).toBeVisible();
  await expect(detail.getByRole('link', { name: '案件のページを開く' })).toHaveAttribute('href', /[?&]deal=100(?:&|$)/);
  await page.goBack();
  await expect(page.getByRole('heading', { name: '案件一覧' })).toBeVisible();
  await page.goBack();
  await expect(page.getByText('23件・1 / 2ページ')).toBeVisible();
  await page.goBack();
  await expect(page.getByRole('heading', { level: 1, name: /^サマリー/ })).toBeVisible();
  await page.goForward();
  await expect(page.getByRole('heading', { name: '案件一覧' })).toBeVisible();
  await page.getByRole('navigation', { name: '現在地' }).getByRole('button', { name: '案件管理', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: /^サマリー/ })).toBeVisible();
});

test('シート未取得でも案件とHubSpotの値を表示する', async ({ page }) => {
  await page.route('**/api/job-copy/deals?*', route => route.fulfill({ json: { ...boardFixture, sheet_as_of: null, rows: [{ ...boardRows[0], mtg_status: 'unavailable', last_mtg: null, reasons: [{ kind: 'nps', text: '定期の満足度が4以下' }] }] } }));
  await login(page); await page.goto('/app/job-copy?view=deals&owner=11');
  await expect(page.locator('.db-table')).toContainText('不明');
  await expect(page.locator('.db-table .db-reason')).toHaveText('満足度が低い');
  await expect(page.locator('.db-table .db-reason')).toHaveAttribute('title', '定期の満足度が4以下');
});


test('初回案件の立ち上がり・要約・URL・ホームのカード', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.route('**/api/job-copy/deals?*', route => route.fulfill({ json: { ...boardFixture, rows: firstRows } }));
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: { ...demoHome, work: { ...demoOwnerTodo, signals: firstRows.filter(row => row.first_contract && row.launch.status === 'below').map(row => ({ ...demoOwnerTodo.signals?.[0], id: row.id, name: row.name, reasons: row.reasons })) } } }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capture_bundle: { schemaVersion: 1, jobs: [] }, results: [] } }));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 0, listings: [], deals: [], titles: [] } }));
  await login(page); await page.goto('/app/job-copy?view=deals&owner=11');
  await page.getByRole('group', { name: '表示を切り替える' }).getByRole('button', { name: '初回案件の立ち上がり', exact: true }).click();
  await expect(page).toHaveURL(/deals_first=yes/);
  await expect(page.getByText('5件・1 / 1ページ', { exact: true })).toBeVisible();
  const table = page.locator('.db-table');
  await expect(table.locator('tbody > tr').first()).toContainText('架空の採用支援04');
  await expect(table).not.toContainText('架空の採用支援06');
  await expect(table.getByRole('columnheader', { name: '金額', exact: true })).toHaveCount(0);
  await expect(table.locator('tbody > tr').nth(1)).toContainText('9件目安より少ない（あと1件）');
  await expect(table.locator('tbody > tr').nth(1)).toContainText('開始から8日目');
  await expect(table.getByRole('img').nth(1)).toHaveAttribute('aria-label', '1週目 0件、2週目 2件、3週目 1件、4週目 0件、5週目 1件、6週目 0件、7週目 0件、8週目 5件');
  const summary = page.getByRole('group', { name: '初回案件の応募で絞る' });
  await expect(summary.getByRole('button')).toHaveText(['初回案件 5件：', '立ち上がり中 1', '目安どおり 1', '目安より少ない 2', '不明 1']);
  expect(await page.locator('.db-board').evaluate(el => el.scrollWidth > el.clientWidth)).toBe(false);
  const dir = process.env.BOARD_SCREENSHOT_DIR;
  if (dir) await page.screenshot({ path: `${dir}/first-contracts-1440.png`, fullPage: true });
  await summary.getByRole('button', { name: '目安より少ない 2', exact: true }).click();
  await expect(page.getByText('2件・1 / 1ページ', { exact: true })).toBeVisible();
  await page.reload();
  await expect(page.getByText('2件・1 / 1ページ', { exact: true })).toBeVisible();
  await page.getByRole('group', { name: 'タグで絞る' }).getByRole('button', { name: '定期の満足度が低い 1', exact: true }).click();
  await expect(page.getByText('1件・1 / 1ページ', { exact: true })).toBeVisible();
  await page.getByRole('combobox', { name: 'パイプライン', exact: true }).selectOption('743961896');
  await expect(table).toContainText('条件に合う案件はありません');
  await page.goto('/app/job-copy?owner=11');
  // 別の画面（案件一覧）へ移るものは「→ 案件一覧で見る」の青い下線。
  await expect(page.locator('.jh-go-line')).toHaveText('初回で成果が出ていない 2件→ 案件一覧で見る');
  await page.locator('.jh-go-line').getByRole('button', { name: '案件一覧で見る', exact: true }).click();
  await expect(page).toHaveURL(/view=deals/);
  await expect(page.getByRole('group', { name: '表示を切り替える' }).getByRole('button', { name: '初回案件の立ち上がり', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByText('2件・1 / 1ページ', { exact: true })).toBeVisible();
  if (dir) await page.screenshot({ path: `${dir}/first-from-home-1440.png`, fullPage: true });
  await page.getByRole('group', { name: '初回案件の応募で絞る' }).getByRole('button', { name: '不明 1', exact: true }).click();
  await expect(table.locator('tbody > tr')).toContainText('不明');
  await expect(table.locator('tbody > tr')).not.toContainText('0件');
});


test('応募を集計中のときは0件として表示しない', async ({ page }) => {
  await page.route('**/api/job-copy/deals?*', route => route.fulfill({ json: { ...boardFixture, applications_status: 'preparing', rows: firstRows.filter(row => row.launch.status === 'unavailable') } }));
  await login(page); await page.goto('/app/job-copy?view=deals&owner=11&deals_first=yes');
  const row = page.locator('.db-table tbody > tr');
  await expect(row).toContainText('集計中');
  await expect(row).not.toContainText('0件');
  await expect(row.getByRole('img')).toHaveCount(0);
});

test('求人と応募の前回集計をやることと案件一覧に残して日時を表示する', async ({ page }) => {
  const saved = { facts_built_at: '2026-10-15T15:10:00Z', facts_stale: true, refreshing: true };
  // 集計の時点から6時間未満の「今」に固定する（それ以上古いと文言が変わるため）。
  await page.clock.setFixedTime(new Date('2026-10-15T17:00:00Z'));
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: { ...demoHome, work: { ...demoOwnerTodo, ...saved } } }));
  await page.route('**/api/job-copy/deals?*', route => route.fulfill({ json: { ...boardFixture, ...saved } }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capture_bundle: { schemaVersion: 1, jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy?owner=11&owner_field=consultant');
  await expect(page.getByText('2026/10/16 00:10 時点の集計です。新しい集計を作っています。')).toBeVisible();
  await expect(page.locator('.jh-todo-cards').getByRole('button', { name: /満了まで60日以内/ }).locator('.jh-count')).toHaveText('1件');
  await page.getByRole('navigation', { name: '案件管理のメニュー' }).getByRole('button', { name: '案件一覧', exact: true }).click();
  await expect(page.getByText('2026/10/16 00:10 時点の集計です。新しい集計を作っています。')).toBeVisible();
  await expect(page.locator('.db-table tbody > tr')).toHaveCount(20);
  await expect(page.locator('.db-table tbody > tr').first()).toContainText('架空の採用支援01');
});

test('面接が1件も無い案件と、期間を指定した応募ゼロ（面接の数が空・応募日が不明な案件は別に数える）', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  const urls: string[] = [];
  // 100: 面接 0・期間 0 件、101: 面接が空・期間 2 件、102: 面接 0・応募日が不明、103: 面接 3・求人票なし
  const rows = [
    { ...boardRows[0], interviews: 0, listing_count: 2, contract_applications: 0, period_applications: 0, first_contract: true },
    { ...boardRows[1], interviews: null, listing_count: 1, contract_applications: 5, period_applications: 2, first_contract: true },
    { ...boardRows[2], interviews: 0, listing_count: 1, contract_applications: null, period_applications: null },
    { ...boardRows[3], interviews: 3, listing_count: null },
  ];
  await page.route('**/api/job-copy/deals?*', route => { urls.push(route.request().url()); return route.fulfill({ json: { ...boardFixture, rows, work: demoOwnerTodo } }); });
  await page.route('**/api/job-copy/consultant-good?*', route => route.fulfill({ json: { status: 'ready', data_day: '2026-10-15', previous_day: null, comparison: 'unavailable', rows: [] } }));
  await login(page); await page.goto('/app/job-copy?view=deals&owner=11&owner_field=consultant');
  const table = page.locator('.db-table');
  await expect(table.locator('tbody > tr')).toHaveCount(4);
  await page.getByRole('checkbox', { name: '面接が1件も無い案件だけ' }).check();
  await expect(page).toHaveURL(/deals_interview=zero/);
  await expect(table.locator('tbody > tr')).toHaveCount(2);
  await expect(table.locator('tbody > tr').nth(0)).toContainText('架空の採用支援01');
  await expect(table.locator('tbody > tr').nth(1)).toContainText('架空の採用支援03');
  await expect(page.getByText('面接の数が入っていない1件は、0件とは別に数えて含めていません。')).toBeVisible();
  await page.getByRole('checkbox', { name: '面接が1件も無い案件だけ' }).uncheck();
  await page.getByRole('group', { name: '表示を切り替える' }).getByRole('button', { name: '応募ゼロの案件', exact: true }).click();
  await page.getByRole('combobox', { name: '応募ゼロを調べる期間' }).selectOption('weeks');
  await expect(table.locator('tbody > tr')).toHaveCount(1);
  await expect(table.locator('tbody > tr').first()).toContainText('架空の採用支援01');
  await expect(page.getByText('応募日も作成日も分からない応募がある1件は、期間の応募数を数えられないため含みません。')).toBeVisible();
  expect(urls.some(url => /period_from=\d{4}-\d{2}-\d{2}&period_to=\d{4}-\d{2}-\d{2}/.test(url))).toBe(true);
  await page.getByRole('combobox', { name: '応募ゼロを調べる期間' }).selectOption('contract');
  await expect(page.getByRole('heading', { name: /初回契約の期間中/ })).toBeVisible();
  await expect(table.locator('tbody > tr')).toHaveCount(1);
  await page.getByRole('combobox', { name: '応募ゼロを調べる期間' }).selectOption('dates');
  await page.getByLabel('から').fill('2026-10-01');
  await page.getByLabel('まで').fill('2026-10-15');
  await expect.poll(() => urls.some(url => url.includes('period_from=2026-10-01') && url.includes('period_to=2026-10-15'))).toBe(true);
});

test('案件の行に応募動機の上位2件、詳しい数字に全選択肢と優先順位を表示する', async ({ page }) => {
  const application_reasons = JSON.parse(readFileSync(resolve(__dirname, '../../../scripts/e2e/deal_application_reasons.json'), 'utf8'));
  await page.route('**/api/job-copy/deals?*', route => route.fulfill({ json: { ...boardFixture, rows: [{ ...boardRows[0], application_reasons }] } }));
  await page.route('**/api/job-copy/consultant-good?*', route => route.fulfill({ json: { status: 'ready', rows: [] } }));
  await login(page); await page.goto('/app/job-copy?view=deals&owner=11');
  const row = page.locator('.db-table > tbody > tr').first();
  await expect(row).toContainText('多い応募動機：休日 2件 ／ 給与 2件');
  await expect(row).toContainText('応募動機を聞けた 3件／2026/09/14 以降の応募 5件');
  await row.getByRole('button', { name: '架空の採用支援01の詳しい数字を開く' }).click();
  const motives = page.getByRole('table', { name: '応募動機の選択件数' });
  await expect(motives.locator('tbody tr')).toHaveText(['休日2件', '給与2件', '通勤0件', '旧選択肢（いまの選択肢にない値）1件']);
  const priorities = page.getByRole('table', { name: '勤務条件の優先順位の選択件数' });
  await expect(priorities.locator('thead th')).toHaveText(['選択肢', '①', '②', '③']);
  await expect(priorities.locator('tbody tr')).toHaveText(['休日2件0件0件', '給与1件2件0件', '通勤0件0件1件', '旧選択肢（いまの選択肢にない値）0件0件0件']);
});
