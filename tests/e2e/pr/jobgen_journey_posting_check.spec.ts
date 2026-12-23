import { expect, test } from '@playwright/test';
import fixture from '../../fixtures/jobgen/journey_posting_check.json';
import { login } from './helpers/login';

// 求人票案の「確かめる一覧」(応募者ジャーニー診断)。AI が作る求人票案は決まった応答で代わりにし
// (サーバの /api/jobgen/journey-posting-e2e-fixture。debug ビルドで JOBGEN_E2E_FIXTURE=1 のときだけ動く)、
// 一覧を作る処理とコピーの API は本物を通す。画面のスクリプトが壊れたら (構文エラーなど) ここで止まる。
test('確かめる一覧: 1 件ずつ確かめるまでコピーできず、サーバも途中で文を返さない', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await login(page);
  await page.goto('/jobgen/applicant-journey-beta');
  await page.waitForLoadState('domcontentloaded');
  expect(errors, '画面のスクリプトが読み込めていない').toEqual([]);

  const caseId = 'e2e-posting-check';
  // 求人票案の作成 (AI) の代わりに、決まった応答から一覧を作る入口へ回す
  await page.route('**/api/jobgen/journey-posting-draft', async (route) => {
    const response = await route.fetch({
      url: new URL('/api/jobgen/journey-posting-e2e-fixture', page.url()).toString(),
      postData: JSON.stringify({ ...fixture, case_id: caseId }),
    });
    await route.fulfill({ response });
  });
  await page.evaluate(({ caseId, facts }) => {
    // 診断済みの状態だけを作る (診断の AI は通さない)
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const S = (globalThis as any).eval('S');
    S.data = { case_id: caseId, facts, result: { personas: [{ id: 'P1', label: '架空の求職者' }] } };
    S.details.set('P1', {});
    document.getElementById('journeyContent')!.innerHTML =
      '<button class="btn2 postingdraftbtn" data-persona="P1">求人票案を作成</button><div id="postingStatus"></div><div id="postingContent"></div>';
    // 診断前は結果の欄が隠れているので出す
    for (let el: HTMLElement | null = document.getElementById('journeyContent'); el; el = el.parentElement) {
      el.hidden = false;
      if (getComputedStyle(el).display === 'none') el.style.display = 'block';
    }
    let copied: string | null = null;
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (t: string) => { copied = t; } },
    });
    (window as unknown as { __copied: () => string | null }).__copied = () => copied;
  }, { caseId, facts: fixture.facts });
  await page.locator('.postingdraftbtn').click();

  const list = page.locator('#postingChecks');
  await expect(list).toBeVisible();
  const items = list.locator('.chkitem');
  const total = await items.count();
  expect(total).toBeGreaterThanOrEqual(4);
  const copy = page.locator('#postingCopyBtn');
  await expect(copy).toBeDisabled();
  await expect(copy).toHaveText(`求人に載せる文をコピー（残り ${total} 件）`);

  // 勤務先が決まっていない求人は勤務先の件が先頭。次に、条件が違いそうな件 (※・試用期間) が来て、色が付く
  await expect(items.nth(0)).toContainText('入社時の勤務先（止めています）');
  await expect(items.nth(1).locator('.chkwhy')).toContainText('試用期間');
  await expect(items.nth(1).locator('mark.chkflag', { hasText: '試用期間' })).toHaveCount(1);
  // 中身が同じ文 (キャッチ・仕事内容・募集要項の月給) は 1 つにまとまる
  await expect(items.nth(1)).toContainText('3 か所で使用');
  // 短い文も、元の行と完全に同じでなければ一覧に出る (元は「月給 26万円 以上 - 正社員」の行)
  await expect(list.locator('.chktext', { hasText: /^正社員$/ }).first()).toBeVisible();
  // 確かめる前の下書きには、載せないよう印が出る
  await expect(page.locator('#postingDraftBanner')).toContainText('確認前の下書きです。このまま載せないでください。');

  // 勤務先以外を 1 件ずつ確かめる。お昼休みの文だけ「外す」
  const lunch = list.locator('.chksent', { hasText: 'お昼休みは12:00からです。' });
  await lunch.locator('input[value="remove"]').check();
  for (let i = 1; i < total; i++) {
    await items.nth(i).locator('button[data-role="confirm"]').click();
  }
  await expect(copy).toBeDisabled();
  await expect(copy).toHaveText('求人に載せる文をコピー（残り 1 件）');

  // サーバも、判断がそろっていなければ文を返さない (画面の止めを外して直接送っても)
  const partial = await page.evaluate(async (caseId) => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const S = (globalThis as any).eval('S');
    const draft = S.postingDrafts.get('P1');
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const payload = (globalThis as any).eval('checkPayload')(draft);
    const r = await fetch('/api/jobgen/journey-posting-copy', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ case_id: caseId, review_id: draft._review_id, decisions: payload }),
    });
    return r.json();
  }, caseId);
  expect(partial.status).toBe('error');
  expect(partial.text).toBeUndefined();
  expect(partial.missing).toEqual(['c1']);

  // 勤務先を入れると押せるようになり、サーバが判断を当てた文を返す
  await items.nth(0).locator('input[data-role="workplace"]').fill('北工場（架空市1-1）');
  await expect(copy).toBeEnabled();
  await copy.click();
  await expect(page.locator('#postingStatus')).toContainText('求人に載せる文をコピーしました');
  const text = await page.evaluate(() => (window as unknown as { __copied: () => string }).__copied());
  expect(text).toContain('勤務地（入社時）: 北工場（架空市1-1）');
  expect(text).toContain('月給26万円以上');
  expect(text).not.toContain('お昼休み');
  // 確認が済むと、プレビューは判断を当てた文に替わり、確認前の印が消える
  await expect(page.locator('#postingDraftBanner')).toContainText('確認済み');
  await expect(page.locator('#postingContent')).not.toContainText('確認前の下書きです');
  await expect(page.locator('#postingContent .notecard')).not.toContainText('お昼休み');
  expect(errors).toEqual([]);
});
