import { expect, test } from '@playwright/test';
import { demoHome } from '../../../frontend/src/screens/job-copy/demoHome';
import { demoOwnerTodo } from '../../../frontend/src/screens/job-copy/demoOwnerTodo';
import { contractCatalog, contractDetail, stageSchema, contractValues } from '../../../frontend/src/screens/job-copy/dealContract.testFixtures';
import { login } from './helpers/login';

test.use({ locale: 'ja-JP' });
test('要対応の理由をまとめ、予定をvalueで保存し、ホームと案件に反映する', async ({ page }) => {
  await page.setViewportSize({ width: 1580, height: 1300 });
  let due = '2026-10-15'; let content = 'old'; let stageId = 'stage-demo';
  const patches: { base: unknown; set: unknown; operation_id: string; stage?: { pipeline_id: string; stage_id: string } }[] = [];
  const options = [{ label: '応募状況を確認する', value: 'review_value' }, { label: '電話する', value: 'old' }];
  const reasons = demoOwnerTodo.signals![0]!.reasons!;
  await page.route('**/api/crm/edit-schema?*', route => route.fulfill({ json: { ...stageSchema, deal_id: '106', editable: [...stageSchema.editable,
    { object: 'deal', name: 'actionyotei', label: '予定日', type: 'date', field_type: 'date', options: [] },
    { object: 'deal', name: 'actionnaiyou', label: '内容', type: 'enumeration', field_type: 'select', options },
  ] } }));
  await page.route('**/api/crm/property-catalog', route => route.fulfill({ json: contractCatalog }));
  await page.route('**/api/crm/workspace/deals/*', route => {
    const detail = contractDetail({ ...contractValues, contract_start_date: '2026-08-17', contract_expiration_date: '2026-11-15', ...({ actionyotei: due, actionnaiyou: content }) });
    return route.fulfill({ json: { ...detail, deal: { ...detail.deal, id: '106', stage_id: stageId, stage_label: stageSchema.stages.find(s => s.id === stageId)?.label } } });
  });
  await page.route('**/api/crm/deals/106', async route => {
    expect(route.request().method()).toBe('PATCH');
    const body = route.request().postDataJSON(); patches.push(body);
    if (body.stage) stageId = body.stage.stage_id;
    else { due = body.set.actionyotei; content = body.set.actionnaiyou; }
    await route.fulfill({ json: { status: 'saved', operation_id: body.operation_id, values: body.set, objects_values: {} } });
  });
  await page.route('**/api/job-copy/deals/106/refresh', route => route.fulfill({ json: { status: 'refreshed' } }));
  await page.route('**/api/job-copy/deals/106/todo', route => route.fulfill({ json: { status: 'ready', reasons, refresh_failed: false } }));
  await page.route('**/api/job-copy/home*', route => {
    const signal = { ...demoOwnerTodo.signals![0]!, actionyotei: due, content: options.find(o => o.value === content)?.label ?? '' };
    return route.fulfill({ json: { ...demoHome, work: { ...demoOwnerTodo, signals: [signal], actions: { overdue: due === '2026-10-15' ? [signal] : [], today: [], week: [], later: due !== '2026-10-15' ? [signal] : [] } } } });
  });
  await page.route('**/api/job-copy/recent-changes*', route => route.fulfill({ json: { status: 'ready', refresh_failed: false, report: { count: 0, listings: [] } } }));
  await page.route('**/api/job-copy/moc', route => route.fulfill({ json: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', capture_bundle: { schemaVersion: 1, capturedAt: '2026-10-16T00:00:00Z', jobs: [] }, results: [] } }));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: { status: 'ready', total: 0, listings: [], deals: [], titles: [], index_built_at: '2026-10-16T00:00:00Z' } }));
  await page.route('**/api/job-copy/company-deals?*', route => route.fulfill({ json: { company: { id: '901', name: '合成事業所' }, deals: [], index_ready: true } }));
  const dir = process.env.TODO_SIGNALS_SCREENSHOT_DIR;
  await login(page); await page.goto('/app/job-copy');
  await expect(page.locator('.jh-todo-cards .jh-card')).toHaveCount(7);
  for (const card of ['満了まで60日以内', '接触が空いている', '応募が止まっている']) {
    const button = page.getByRole('button', { name: new RegExp(card) });
    await expect(button.locator('.jh-count')).toHaveText('1件');
    // タグが付いた案件は注意（橙）。
    await expect(button).toHaveClass(/jh-warn/);
  }
  // 初回で成果が出ていないは別の画面（案件一覧）で見るので、「→ 案件一覧で見る」の行にする。
  await expect(page.locator('.jh-go-line')).toHaveText('初回で成果が出ていない 1件→ 案件一覧で見る');
  if (dir) await page.locator('.jc-main').screenshot({ path: `${dir}/home.png` });
  await page.getByRole('button', { name: /接触が空いている/ }).click();
  const list = page.getByRole('region', { name: '接触が空いているの一覧' });
  await expect(list.locator('tbody tr')).toHaveCount(1);
  await expect(list.locator('.nt-reason')).toHaveText(reasons.map(r => r.text));
  if (dir) await page.locator('.jc-main').screenshot({ path: `${dir}/signals.png` });
  await list.getByRole('button', { name: 'この予定を済みにして、次の予定を入れる…' }).click();
  const dialog = page.getByRole('dialog', { name: 'この予定を済みにして、次の予定を入れる' });
  await expect(dialog).toContainText('保存すると HubSpot の案件の次の予定（日付と内容）が書き換わります。');
  await dialog.getByLabel('日付').fill('2026/10/23');
  await dialog.getByRole('combobox', { name: '内容', exact: true }).selectOption('review_value');
  if (dir) await dialog.screenshot({ path: `${dir}/next-plan.png` });
  await dialog.getByRole('button', { name: '保存', exact: true }).click();
  await expect(dialog.getByText('保存済み', { exact: true })).toBeVisible();
  expect(patches).toHaveLength(1);
  expect(patches[0]!.base).toEqual({ actionyotei: '2026-10-15', actionnaiyou: 'old' });
  expect(patches[0]!.set).toEqual({ actionyotei: '2026-10-23', actionnaiyou: 'review_value' });
  expect(patches[0]!.operation_id).toMatch(/^[0-9a-f-]{36}$/);
  await dialog.getByRole('button', { name: '閉じる' }).click();
  // 日付と内容の間には、過ぎていれば「◯日過ぎています」の札が入る
  await expect(list.locator('tbody tr')).toContainText('2026/10/23'); await expect(list.locator('tbody tr')).toContainText('応募状況を確認する');
  await expect(page.getByRole('button', { name: /期限切れ/ }).locator('.jh-count')).toHaveText('0件');
  await list.locator('tr', { hasText: '合成案件106' }).getByRole('link', { name: '案件詳細' }).click();
  const next = page.getByRole('region', { name: '次の予定' });
  await expect(next).toContainText('2026/10/23'); await expect(next).toContainText('応募状況を確認する');
  await expect(page.locator('#job-details .nt-deal-tags .nt-reason')).toHaveText(reasons.map(r => r.text));
  await expect(page.getByRole('region', { name: '契約・成果', exact: true }).getByText('¥240,000', { exact: true })).toBeVisible();
  // ステージは文字で出し、「ステージを変える…」を押したときだけ選ぶ欄を開く
  const contract = page.getByRole('region', { name: '契約・成果', exact: true });
  await expect(contract.locator('.dc-stage-now strong')).toHaveText(stageSchema.stages[0]!.label);
  await expect(contract).not.toContainText('HubSpot の案件のステージが変わります。');
  await contract.getByRole('button', { name: 'ステージを変える…' }).click();
  await expect(contract).toContainText('HubSpot の案件のステージが変わります。次の画面で確かめてから保存します。');
  const stage = page.getByRole('combobox', { name: '移す先のステージ' });
  await expect(stage).toBeEnabled();
  await expect(stage).toHaveValue('stage-demo');
  await expect(stage.locator('option')).toHaveText(stageSchema.stages.map(s => s.id === 'stage-demo' ? `${s.label}（今のステージ）` : s.label));
  if (dir) await page.locator('.jc-main').screenshot({ path: `${dir}/deal.png` });
  await stage.selectOption('delivery-done');
  const move = page.getByRole('dialog');
  await expect(move).toContainText('納品完了');
  await move.getByRole('button', { name: 'やめる' }).click();
  expect(patches).toHaveLength(1);
  await stage.selectOption('delivery-done');
  await page.getByRole('dialog').getByRole('button', { name: '移す', exact: true }).click();
  await expect(page.getByRole('region', { name: '契約・成果', exact: true }).getByText('保存済み', { exact: true })).toBeVisible();
  // 移したら選ぶ欄は閉じ、文字のステージが新しいものになる
  await expect(stage).toHaveCount(0);
  await expect(contract.locator('.dc-stage-now strong')).toHaveText('納品完了');
  expect(patches).toHaveLength(2);
  expect(patches[1]).toMatchObject({ base: {}, set: {}, stage: { pipeline_id: '21596025', stage_id: 'delivery-done' } });
});
