import { expect, test } from '@playwright/test';
import { demoOwnerTodo, demoOwnerTodoVolume } from '../../../frontend/src/screens/job-copy/demoOwnerTodo';
import { demoHome } from '../../../frontend/src/screens/job-copy/demoHome';
import { login } from './helpers/login';
import { E2E_EMAIL } from './helpers/fixture_values';

test.use({ locale: 'ja-JP' });

// 外部サービスを使わず、5分類すべてと補助カードの合成データを返す。
test('ホームの常時2枚のカード・件数の1行と、変更求人の一覧・求人と案件への移動を確認する', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1500 });
  await page.route('**/api/job-copy/recent-changes', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 3, listings: [
    { id: '1', title: '合成終了求人', media: 'airwork', publication_status: '掲載終了', deals: [{ id: '10', name: '合成案件A', company: '合成事業所' }, { id: '20', name: '合成案件B', company: '合成事業所' }], fields: ['本文', '給与', '求人名'], last_changed_at: '2026-10-15T16:12:00Z' },
    { id: '3', title: '合成配送求人', media: 'hrh', publication_status: '掲載中', deals: [{ id: '20', name: '合成案件B', company: '合成事業所' }], fields: ['本文'], last_changed_at: '2026-10-12T03:00:00Z' },
    { id: '2', title: '合成掲載求人', media: 'hrh', publication_status: '掲載中', deals: [{ id: '10', name: '合成案件A', company: null }], fields: ['給与'], last_changed_at: '2026-10-09T15:00:00Z' },
  ] } } }));
  await page.route('**/api/job-copy/home', route => route.fulfill({ json: demoHome }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-15T01:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-15T01:00:00Z', jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy');
  // 常に出るカードは「応募がゼロになった」「課金が高いまま応募が少ない」の2枚。残りは件数だけの1行。
  const cards = page.locator('.jh-cards .jh-card');
  await expect(cards).toHaveCount(2);
  await expect(page.getByRole('button', { name: /市場の職種が未指定の求人/ })).toHaveCount(0);
  const home = demoHome.home.cards;
  const chip = (index: number) => page.getByRole('button', { name: `${home[index]!.title} ${home[index]!.count}件`, exact: true });
  const opener = (index: number) => index === 1 ? cards.nth(0) : index === 5 ? cards.nth(1) : chip(index);
  await expect(page.getByRole('button', { name: '直近7日に変更 3件', exact: true })).toBeVisible();
  for (const [slot, index] of [[0, 1], [1, 5]] as const) {
    await expect(cards.nth(slot).locator('.jh-count')).toHaveText(`${home[index]!.count}件`);
    await expect(cards.nth(slot).locator('.jh-card-title')).toHaveText(home[index]!.title);
  }
  for (const index of [0, 2, 3, 4, 6]) await expect(chip(index)).toBeVisible();
  await expect(cards.locator('.jh-rule')).toHaveCount(0);
  // 応募・課金のカードは注意（橙）。押せる手がかりとして右下に「一覧を見る ▾」。
  await expect(cards.nth(0)).toHaveClass(/jh-warn/);
  await expect(cards.nth(0).locator('.jh-card-cue')).toHaveText('一覧を見る ▾');
  const howTo = page.locator('section[aria-labelledby="jh-look"] .jh-section-head summary');
  await expect(howTo).toHaveText('ⓘ 数え方を見る');
  await expect(page.getByText(/2件以上、または20%以上の差を増減/)).toBeHidden();
  await howTo.click();
  await expect(page.getByText(/2件以上、または20%以上の差を増減/)).toBeVisible();
  for (const card of home) await expect(page.locator('.jc-infotip-body li').filter({ hasText: card.rule })).toBeVisible();
  await howTo.click();
  for (const [index, applications] of ['0 → 0 件', '1 → 0 件', '5 → 4 件', '0 → 1 件', '10 → 9 件'].entries()) {
    await opener(index).click();
    const list = page.getByRole('region', { name: `${home[index]!.title}の一覧` });
    await expect(list.getByRole('cell', { name: applications, exact: true }).first()).toBeVisible();
  }
  await opener(0).click();
  const list = page.getByRole('region', { name: '応募がゼロのままの求人の一覧' });
  await expect(list.getByRole('columnheader', { name: '課金（直近 4 週）' })).toBeVisible();
  await expect(list.locator('tbody tr').nth(0)).toContainText('¥24,000');
  await expect(list.locator('tbody tr').nth(1)).toContainText('¥0');
  await expect(page.locator('.jh-customer-table')).toHaveCount(0);
  await page.getByRole('button', { name: '顧客の一覧を開く ▾' }).click();
  await expect(page.getByRole('columnheader', { name: '応募（前の 4 週 → 直近 4 週）' })).toBeVisible();
  await page.getByRole('button', { name: /直近7日に変更/ }).click();
  const changes = page.getByRole('region', { name: '直近7日に変更の一覧' });
  await expect(changes.locator('tbody tr')).toHaveCount(3);
  await expect(changes.locator('tbody tr').nth(0)).toHaveText('合成事業所合成案件A・合成案件B合成終了求人AirWork掲載終了本文・給与・求人名2026/10/16 01:12');
  await expect(changes.locator('tbody tr').nth(1)).toHaveText('合成事業所合成案件B合成配送求人HRハッカー掲載中本文2026/10/12 12:00');
  await expect(changes.locator('tbody tr').nth(2)).toHaveText('—合成案件A合成掲載求人HRハッカー掲載中給与2026/10/10 00:00');
  if (process.env.HOME_TREND_SCREENSHOT) {
    // 認証用の合成メールアドレスも写さず、ホームの主領域を保存する。
    await page.mouse.move(1400, 100);
    await page.keyboard.press('Escape');
    await expect(page.locator('.jc-sidebar > .jc-list')).toBeHidden();
    await page.locator('.jc-workspace').screenshot({ path: process.env.HOME_TREND_SCREENSHOT });
  }
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 0, listings: [], deals: [], titles: [], index_built_at: '2026-10-16T00:00:00Z' } }));
  const ended = { id: '1', title: '合成終了求人', media: 'airwork', media_job_id: 'synthetic', account_id: null, publication_status: '掲載終了', prefecture: null, municipality: null, category: null, last_csv_detected_at: null, application_count: 0 };
  await page.route('**/api/job-copy/listings/1/versions', route => route.fulfill({ json: { listing: ended, current_fields: {}, versions: [{ written_at: '2026-10-15T16:12:00Z', body: '仕事内容：合成の検証用求人です。', image_urls: [] }], history_counts: {}, history_may_be_incomplete: false } }));
  await changes.getByRole('button', { name: '合成終了求人' }).click();
  await expect(page).toHaveURL(/listing=1/);
  await expect(page.getByRole('heading', { name: '合成終了求人', exact: true })).toBeVisible();
  await expect(page.locator('.jc-band-status')).toContainText('掲載終了');
  await page.goBack();
  await expect(changes).toBeVisible();
  expect(new URL(page.url()).searchParams.get('card')).toBe('recent_changes');
  await expect(changes.locator('tbody tr')).toHaveCount(3);
  await page.goForward();
  await expect(page.getByRole('heading', { name: '合成終了求人', exact: true })).toBeVisible();
  await page.goBack();
  await changes.getByRole('button', { name: '合成案件A' }).first().click();
  await expect(page).toHaveURL(/deal=10/);
  // 案件のページの大見出しは案件名。今日の画面から開いたので、戻るリンクは「サマリーに戻る」
  await expect(page.locator('.jc-deal-head h1')).toHaveText('合成案件A');
  await expect(page.getByRole('button', { name: 'サマリーに戻る', exact: true })).toBeVisible();
  await page.goBack();
  await expect(changes).toBeVisible();
  expect(new URL(page.url()).searchParams.get('card')).toBe('recent_changes');
  await expect(changes.locator('tbody tr')).toHaveCount(3);
  await page.goForward();
  // 進むで戻ったときも案件のページが開き、来た元（今日）を覚えている。案件名は読み直すので、ここでは確かめない。
  await expect(page).toHaveURL(/deal=10/);
  await expect(page.locator('.jc-deal-head h1')).toBeVisible();
  await expect(page.getByRole('button', { name: 'サマリーに戻る', exact: true })).toBeVisible();
});

test('デプロイ直後で本人の判定が作り直し中（preparing）でも、分かった時点で「あなたの担当分」と「自分」に切り替わる', async ({ page }) => {
  let indexReady = false;
  const scopeCalls: string[] = [];
  await page.route('**/api/job-copy/consultant-scope?*', route => {
    // 本人の判定（owner=me）の問い合わせだけを数える。担当の欄の読み込みは数えない。
    if (new URL(route.request().url()).searchParams.get('owner') === 'me') scopeCalls.push(route.request().url());
    return route.fulfill({ json: indexReady ? { status: 'ready', owner: '11', owner_field: 'consultant', notice: null, owners: demoOwnerTodo.owners } : { status: 'preparing' } });
  });
  await page.route(/\/api\/job-copy\/home(?:\?|$)/, route => route.fulfill({ json: indexReady ? { ...demoHome, work: demoOwnerTodo } : { status: 'preparing' } }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy?owner=11&owner_field=consultant');
  await expect.poll(() => scopeCalls.length).toBeGreaterThanOrEqual(2);
  // 作り直しの間は「自分なし」に決めない（帯は出さない）。
  await expect(page.locator('.jh-scope-banner')).toHaveCount(0);
  indexReady = true;
  await expect(page.getByRole('heading', { level: 1, name: /^サマリー/ })).toHaveText('サマリー — あなたの担当分', { timeout: 20_000 });
  await expect(page.getByRole('button', { name: '自分', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.jh-scope-banner')).toHaveCount(0);
});

test('担当者の切替でホームのカードを絞り、案件・会社から戻って一覧を保つ', async ({ page }) => {
  await page.route(/\/api\/job-copy\/home(?:\?|$)/, route => {
    const query = new URL(route.request().url()).searchParams;
    const owner = query.get('owner') === 'all' ? 'all' : query.get('owner') === '22' ? '22' : '11';
    const field = query.get('owner_field') ?? 'consultant';
    const empty = owner === '22';
    return route.fulfill({ json: { ...demoHome, work: { ...demoOwnerTodo, owner, owner_field: field,
      actions: empty ? { overdue: [], today: [], week: [], later: [] } : demoOwnerTodo.actions, expirations: empty ? [] : demoOwnerTodo.expirations },
      home: { ...demoHome.home, cards: demoHome.home.cards.map(card => empty ? { ...card, count: 0, listings: [] } : card), customers: empty ? [] : demoHome.home.customers } } });
  });
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', jobs: [] }, results: [] } }));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 0, listings: [], deals: [], titles: [], index_built_at: '2026-10-16T00:00:00Z' } }));
  await page.route('**/api/job-copy/company-deals?*', route => route.fulfill({ json: { company: { id: '901', name: '合成事業所' }, deals: [], index_ready: true } }));
  // 本人の担当者は、ページの読み込みごとに1回だけ owner=me で確かめる。
  const selfChecks: string[] = [];
  await page.route('**/api/job-copy/consultant-scope?*', route => { selfChecks.push(route.request().url()); return route.fulfill({ json: { status: 'ready', owner: '11', owner_field: 'consultant', notice: null, owners: demoOwnerTodo.owners } }); });
  await login(page);
  await page.goto('/app/job-copy');
  await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveValue('合成担当A');
  await expect(page.getByLabel('担当の種類')).toHaveValue('consultant');
  await expect(page.getByRole('heading', { level: 1, name: /^サマリー/ })).toHaveText('サマリー — あなたの担当分');
  const overdueCard = page.locator('.jh-todo-cards').getByRole('button', { name: /期限切れ/ });
  await expect(overdueCard.locator('.jh-count')).toHaveText('2件');
  await expect(page.locator('.jh-todo-table')).toHaveCount(0);
  await overdueCard.click();
  const overdue = page.getByRole('region', { name: '期限切れの一覧' });
  await expect(overdue.locator('tbody tr')).toHaveCount(2);
  await expect(overdue.locator('tbody tr').first()).toContainText(/合成案件101(?: ↗)?合成事業所案件詳細求人一覧対応中2026\/10\/15\d+日過ぎています電話する合成担当A/);
  await page.getByRole('combobox', { name: '担当者', exact: true }).fill('合成担当B（退職）'); await await page.getByRole('combobox', { name: '担当者', exact: true }).press('Enter');
  await expect(overdueCard.locator('.jh-count')).toHaveText('0件');
  // ほかの人の分を見ている間だけ黄色の帯と「自分の担当分に戻す」。
  await expect(page.getByRole('heading', { level: 1, name: /^サマリー/ })).toHaveText('サマリー — 合成担当B（退職）さんの担当分');
  await expect(page.locator('.jh-scope-banner')).toContainText('ほかの人の担当分を表示中です');
  await expect(page.locator('.jh-customer-table')).toHaveCount(0);
  await page.getByRole('button', { name: '顧客の一覧を開く ▾' }).click();
  await expect(page.locator('.jh-customer-table tbody')).toContainText('契約中の案件がある顧客はありません');
  await page.getByRole('button', { name: '自分の担当分に戻す' }).click();
  await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveValue('合成担当A');
  await expect(overdueCard.locator('.jh-count')).toHaveText('2件');
  await expect(page.locator('.jh-scope-banner')).toHaveCount(0);
  expect(selfChecks.filter(url => url.includes('owner=me'))).toHaveLength(1);
  await page.getByLabel('担当の種類').selectOption('hubspot_owner_id');
  await expect(page).toHaveURL(/owner_field=hubspot_owner_id/);
  await page.getByRole('button', { name: '全員', exact: true }).click();
  await expect(page.getByRole('button', { name: '全員', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveValue('');
  await overdue.getByRole('link', { name: '案件詳細' }).first().click();
  await expect(page).toHaveURL(/deal=101/);
  expect(new URL(page.url()).searchParams.get('owner')).toBe('all');
  await page.goBack();
  await expect(overdue).toBeVisible();
  await overdue.getByRole('link', { name: '求人一覧' }).first().click();
  await expect(page).toHaveURL(/company=901/);
  await page.goBack();
  await expect(overdue).toBeVisible();
  await expect(page.getByRole('button', { name: '全員', exact: true })).toHaveAttribute('aria-pressed', 'true');
});

test('本人が解決できる既定画面と、198件の期限切れを20件ずつ開いた画面を日本語で確認する', async ({ page }) => {
  const syntheticOwners = [{ id: '11', email: E2E_EMAIL }, { id: '22', email: 'former@example.test' }];
  const self = syntheticOwners.find(owner => owner.email === E2E_EMAIL)?.id;
  expect(self).toBe('11');
  await page.setViewportSize({ width: 1440, height: 1600 });
  await page.route(/\/api\/job-copy\/home(?:\?|$)/, route => {
    const query = new URL(route.request().url()).searchParams;
    const selected = query.get('owner');
    return route.fulfill({ json: { ...demoHome, work: { ...demoOwnerTodoVolume, owner: !selected || selected === 'me' ? self : selected, owner_field: query.get('owner_field') ?? 'consultant' } } });
  });
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy');
  expect(await page.evaluate(() => navigator.language)).toBe('ja-JP');
  await expect(page.getByRole('combobox', { name: '担当者', exact: true })).toHaveValue('合成担当A');
  await expect(page.getByRole('combobox', { name: '担当の種類' })).toHaveValue('consultant');
  await expect(page).toHaveURL(/owner=11/);
  const cards = page.locator('.jh-todo-cards .jh-card');
  await expect(cards).toHaveCount(7);
  for (const [index, count] of [198, 95, 112, 1, 1, 1, 0].entries()) await expect(cards.nth(index).locator('.jh-count')).toHaveText(`${count}件`);
  await expect(page.locator('.jh-go-line')).toHaveText('初回の応募が少ない 1件→ 案件一覧で見る');
  await expect(page.locator('.jh-todo-table')).toHaveCount(0);
  await expect(page.getByRole('heading', { name: '気になる求人' })).toBeInViewport();
  const boxes = await cards.evaluateAll(elements => elements.map(el => ({ top: el.getBoundingClientRect().top, height: el.getBoundingClientRect().height })));
  expect(new Set(boxes.map(box => Math.round(box.top))).size).toBe(2);
  const filterLayout = await page.locator('.jh-owner').evaluate(el => {
    const controls = [...el.querySelectorAll('label')];
    return controls.map(label => ({ direction: getComputedStyle(label).flexDirection, top: label.getBoundingClientRect().top, height: label.getBoundingClientRect().height }));
  });
  expect(filterLayout.every(label => label.direction === 'row')).toBe(true);
  expect(new Set(filterLayout.map(label => Math.round(label.top))).size).toBe(1);
  const dir = process.env.OWNER_TODO_SCREENSHOT_DIR;
  if (dir) await page.locator('.jc-main').screenshot({ path: `${dir}/default.png` });
  await page.getByRole('button', { name: /期限切れ/ }).click();
  const list = page.getByRole('region', { name: '期限切れの一覧' });
  await expect(list.locator('tbody tr')).toHaveCount(20);
  await expect(list).toContainText('1〜20件 ／ 全198件');
  await expect(list.locator('tbody tr').first()).toContainText(/合成案件1000(?: ↗)?合成事業所案件詳細求人一覧対応中2026\/10\/15\d+日過ぎています応募状況を確認する合成担当A/);
  if (dir) await page.locator('.jc-main').screenshot({ path: `${dir}/overdue.png` });
  await list.getByRole('button', { name: '次の20件' }).click();
  await expect(list).toContainText('21〜40件 ／ 全198件');
  await expect(list.locator('tbody tr').first()).toContainText('合成案件1020');
  await expect(page).toHaveURL(/todo_page=2/);
  await page.goBack();
  await expect(list).toContainText('1〜20件 ／ 全198件');
  await page.goBack();
  await expect(page.locator('.jh-todo-table')).toHaveCount(0);
  await page.goForward();
  await expect(list.locator('tbody tr')).toHaveCount(20);
  await page.locator('.jh-todo-cards').getByRole('button', { name: /満了 60 日以内/ }).click();
  const expiration = page.getByRole('region', { name: '満了 60 日以内の一覧' });
  await expect(expiration.locator('tbody tr')).toHaveCount(1);
  await expect(expiration).toContainText('2026/11/15');
  await page.getByRole('button', { name: 'それ以降の予定 154件' }).click();
  await expect(page.getByRole('region', { name: 'それ以降の予定の一覧' }).locator('tbody tr')).toHaveCount(20);
});

test('変更求人の内訳を数え、説明・チップ・絞り込み・集計中の一覧を確認する', async ({ page }) => {
  let complete = false;
  const keys = ['less', 'to_zero', 'zero_stay', 'flat', 'more', 'costly', 'stale', 'out_of_scope', 'unknown'];
  const classifications = [['less', 'costly', 'stale'], ['more'], ['out_of_scope'], ['unknown']];
  const cards = keys.map(key => ({ key, title: key, rule: demoHome.home.cards.find(c => c.key === key)?.rule ?? '合成求人の説明。', count: classifications.filter(cs => cs.includes(key)).length }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: {
    count: 4,
    listings: classifications.map((cs, i) => ({ id: String(i + 1), title: `合成変更求人${i + 1}`, media: 'hrh', publication_status: i === 2 ? '掲載終了' : '掲載中', deals: [{ id: '10', name: '合成案件', company: '合成事業所' }], fields: ['本文'], last_changed_at: '2026-10-16T00:00:00Z', ...(complete ? { classifications: cs } : {}) })),
    breakdown: complete ? { status: 'ready', cards } : { status: 'preparing' },
  } } }));
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: demoHome }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy');
  await page.getByRole('button', { name: /直近7日に変更/ }).click();
  const list = page.getByRole('region', { name: '直近7日に変更の一覧' });
  await expect(list.getByText('内訳は集計中です。')).toBeVisible();
  await expect(list.locator('tbody tr')).toHaveCount(4);
  complete = true;
  const less = list.getByRole('button', { name: '応募が減った 1件', exact: true });
  await expect(less).toBeVisible();
  for (const [label, count] of [['ゼロになった', 0], ['ゼロのまま', 0], ['ほぼ同じ', 0], ['応募が増えた', 1], ['課金が高いまま応募が少ない', 1], ['データが止まっている', 1], ['対象外（掲載終了など）', 1], ['判定できない', 1]] as const) {
    await expect(list.getByRole('button', { name: `${label} ${count}件`, exact: true })).toBeVisible();
  }
  await expect(list.getByRole('button', { name: 'ほぼ同じ 0件' })).toHaveCSS('opacity', '0.5');
  await less.hover();
  await expect(list.locator('#recent-change-rule')).toHaveText(cards.find(c => c.key === 'less')!.rule);
  await less.click();
  await expect(less).toHaveAttribute('aria-pressed', 'true');
  await expect(list.locator('tbody tr')).toHaveCount(1);
  await expect(list.locator('tbody tr').first().locator('.jh-change-chip')).toHaveText(['応募が減った', '課金が高いまま応募が少ない', 'データが止まっている']);
  await page.mouse.move(0, 0);
  await expect(list.locator('#recent-change-rule')).toHaveText(cards.find(c => c.key === 'less')!.rule);
  await less.click();
  await expect(list.locator('tbody tr')).toHaveCount(4);
  await list.getByRole('button', { name: '判定できない 1件' }).click();
  await expect(list.getByRole('button', { name: '合成変更求人4', exact: true })).toBeVisible();
  await expect(list.locator('tbody tr')).toHaveCount(1);
  await list.getByRole('button', { name: 'すべて 4件' }).click();
  await expect(list.locator('tbody tr')).toHaveCount(4);
});

test('職種の一括指定は URL から引き続き開ける', async ({ page }) => {
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: {
    status: 'ready', listings: [], total: 0, index_built_at: '2026-10-16T00:00:00Z',
    offset: 0, next_offset: null, titles: [], refreshing: false, refresh_failed: false,
    indeed_title_counts: { set: 0, none: 0, unset: 0 },
  } }));
  await login(page);
  await page.goto('/app/job-copy?view=occupations');
  await expect(page.locator('.ob-crumb').getByText('職種の指定', { exact: true })).toBeVisible();
  await expect(page.getByRole('tab', { name: '未指定（0）' })).toBeVisible();
  await expect(page.getByText('職種が未指定の求人はありません。', { exact: true })).toBeVisible();
});

test('保存した前の集計と日時をすぐ表示し、新しい集計の完成後に入れ替える', async ({ page }) => {
  // 集計の時点から6時間未満の「今」に固定する（それ以上古いと文言が変わるため）。
  await page.clock.setFixedTime(new Date('2026-10-15T17:00:00Z'));
  let complete = false;
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: demoHome }));
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: {
    status: 'ready', refresh_failed: false, built_at: complete ? '2026-10-16T03:00:00Z' : '2026-10-15T15:10:00Z', stale: !complete, refreshing: !complete,
    report: { count: complete ? 0 : 1, listings: complete ? [] : [{ id: '123', title: '合成の前回求人', media: 'hrh', publication_status: '掲載中', deals: [{ id: '456', name: '合成案件', company: '合成事業所' }], fields: ['本文'], last_changed_at: '2026-10-15T03:00:00Z' }], breakdown: { status: 'ready', cards: [] } },
  } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', jobs: [] }, results: [] } }));
  await login(page);
  await page.goto('/app/job-copy');
  const card = page.locator('.jh-more').getByRole('button', { name: /直近7日に変更/ });
  await expect(card).toHaveText('直近7日に変更 1件');
  // 集計の時点は一覧を開くと出る（カードの下には出さない）。
  await expect(page.getByText(/時点の集計です。新しい集計を作っています/)).toHaveCount(0);
  await card.click();
  const list = page.getByRole('region', { name: '直近7日に変更の一覧' });
  await expect(list.getByRole('button', { name: '合成の前回求人' })).toBeVisible();
  await expect(list).toContainText('2026/10/16 00:10 時点の集計です。新しい集計を作っています。');
  complete = true;
  // 0件になっても札は薄く残す（並びを変えない）。
  await expect(card).toHaveText('直近7日に変更 0件');
  await expect(card).toHaveClass(/is-zero/);
  await expect(list).toContainText('該当する求人はありません。');
  await expect(page.getByText(/時点の集計です。新しい集計を作っています/)).toHaveCount(0);
});

// 掲載の動きはテスターだけに出す。0 件の案件には、数えている媒体とほかの媒体の掲載を添える。
test('掲載の動きはテスターにだけ出て、止まっている媒体と数えている媒体が分かる', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1500 });
  let tester = false;
  await page.route('**/api/nav', async route => {
    const response = await route.fetch();
    await route.fulfill({ json: { ...await response.json(), consulting_tester: tester } });
  });
  const none = { last_seen: null, live: null, unseen: 0, accounts: null, stopped: 0, stopped_last_seen: null, stopped_companies: [], pages_gone: 0 };
  const deal = (id: string) => ({ id, name: `合成案件${id}`, company: `合成事業所${id}` });
  const moves = {
    published: [], ended: [['1', '10', null], ['2', '30', null], ['3', '40', 'same']].map(([id, to, replaced]) => ({ id, title: `合成求人${id ?? ''}`, place: '東京都港区', media: 'airwork', deals: [deal(to ?? '')], at: '2026-10-14T00:00:00Z', end_state: 'confirmed', replaced, first_seen: false, steps: [{ at: '2026-09-01T00:00:00Z', label: '掲載中' }, { at: '2026-10-14T00:00:00Z', label: '掲載終了' }] })), returned: [],
    zero_deals: [{ deal: deal('10'), at: '2026-10-14T00:00:00Z', end_state: 'unknown', ended: 1, elsewhere: ['bruru'], other_deals_live: 3 }, { deal: deal('20'), at: '2026-10-12T00:00:00Z', end_state: 'confirmed', ended: 2, elsewhere: [], other_deals_live: 0 }],
    zero_unknown: true, confirm_hours: 48, unseen_days: 7,
    sources: [{ ...none, media: 'hrh', state: 'ok', last_seen: '2026-10-15', live: 12, unseen: 2 }, { ...none, media: 'airwork', state: 'partial', last_seen: '2026-10-15', live: 6, accounts: 4, stopped: 1, stopped_last_seen: '2026-10-09', stopped_companies: ['合成事業所50'] }, { ...none, media: 'reclogi', state: 'ok', last_seen: '2026-10-15', live: 4, pages_gone: 1 }, { ...none, media: 'jobgear', state: 'unread' }, { ...none, media: 'bruru', state: 'not_tracked', last_seen: '2026-10-15', stopped: 2 }],
  };
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] }, moves } }));
  await page.route('**/api/job-copy/home*', route => route.fulfill({ json: demoHome }));
  await login(page);
  await page.goto('/app/job-copy');
  await expect(page.getByRole('button', { name: '直近7日に変更 0件', exact: true })).toBeVisible();
  await expect(page.getByText('掲載の確認（直近7日）')).toHaveCount(0);
  tester = true;
  await page.reload();
  const chips = page.getByRole('group', { name: /掲載の確認（直近7日）|そのほかの掲載の動き/ }).locator('.jc-chip');
  await expect(chips).toHaveText(['数えている媒体で掲載中が0件になった案件 2件', '掲載が終わった（代わりの求人なし） 2件', '載せ替え・入れ替え 1件', '新しく掲載 分からない', '掲載中に戻った 分からない']);
  await expect(page.getByRole('list', { name: '媒体ごとの確認した日' }).getByRole('listitem').nth(1)).toContainText('4アカウントのうち1つは取得できていません');
  // 確かめるものが少なければ、押さなくても出す。0件になった案件の求人は案件の行にまとめる。
  await expect(page.getByRole('list', { name: '確かめる案件と求人' }).getByRole('listitem')).toHaveCount(3);
  const shot = process.env.LISTING_MOVES_SCREENSHOT;
  const panel = page.locator('.jh-panel', { has: page.locator('#jh-look') });
  if (shot) await panel.screenshot({ path: shot.replace('.png', '-first.png') });
  await chips.first().click();
  const list = page.getByRole('region', { name: '数えている媒体で掲載中が0件になった案件の一覧' });
  await expect(list).toContainText('HRハッカー・AirWork・リクロジの掲載中の求人が');
  await expect(list.locator('tbody tr td:last-child')).toHaveText(['同じ会社のほかの案件で掲載中 3件・ブルルに同じ会社名の掲載あり', '分からない']);
  if (shot) await panel.screenshot({ path: shot });
});
