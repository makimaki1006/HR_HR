// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ConsultingTesterContext, NavAdminContext } from '../../shell/consultingTester';
import { ConsultantMenu } from './ConsultantMenu';
import { WeeklyReview, WEEKLY_REVIEW_FORBIDDEN_NOTE, WEEKLY_REVIEW_SAVING_OFF_NOTE, lastContactText } from './WeeklyReview';
import type { WeeklyReviewResponse, WeeklyReviewRow } from './WeeklyReview';

afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

const row: WeeklyReviewRow = {
  deal_id: '101', name: '架空の採用支援A', company: '架空の運輸A', consultant: '架空の担当A', score: 9,
  reasons: [
    { key: 'applications_drop', text: '応募が急に減った（前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%））', points: 3 },
    { key: 'mtg_gap', text: 'MTG が 45 日無い', points: 3 },
    { key: 'expiry', text: '満了まで 52 日で継続のヨミが無い', points: 3 },
  ],
  days_left: 52, days_since_contact: 12, n_contact: 4, mtg_days: 45,
  actionyotei: '2026-10-21', actionnaiyou: '電話',
};
const noContact: WeeklyReviewRow = { ...row, deal_id: '102', name: '架空の採用支援B', days_since_contact: null, n_contact: 0, reasons: [{ key: 'expiry', text: '満了まで 30 日で継続のヨミが無い', points: 4 }], days_left: 30 };
const unread: WeeklyReviewRow = { ...row, deal_id: '103', name: '架空の採用支援C', days_since_contact: null, n_contact: null, reasons: [{ key: 'negative_renewal', text: '継続に否定的（Tヨミ：10％未満）', points: 4 }], days_left: null };
/** 上限（10 件）より多い担当を作るための行。 */
const filler = (id: number): WeeklyReviewRow => ({ ...row, deal_id: String(id), name: `架空の採用支援${String(id)}`, score: 1, reasons: [{ key: 'flag', text: '採用目標の半分に届いていない', points: 1 }], days_left: null, days_since_contact: null, mtg_days: null });

const response = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'content-type': 'application/json' } });
const weekly = (patch: Partial<WeeklyReviewResponse> = {}): WeeklyReviewResponse => ({
  status: 'ready', as_of: '2026-12-30', writes_enabled: false, applications_status: 'ready', applications_period: '11/23〜12/20',
  zoom_status: 'ready', zoom_last_success_at: '2026-12-30 08:30', problems: [], limit: 10, hubspot_portal_id: '123',
  groups: [{ consultant: '架空の担当A', total: 3, rows: [row, noContact, unread] }], ...patch,
});

function mock(patch: Partial<WeeklyReviewResponse> = {}) {
  const calls: string[] = [];
  vi.stubGlobal('fetch', vi.fn((input: string) => {
    calls.push(input);
    const path = new URL(input, window.location.origin);
    if (path.pathname === '/api/job-copy/weekly-review') return Promise.resolve(response(weekly(patch)));
    if (path.pathname === '/api/crm/edit-schema') return Promise.resolve(response({ writes_enabled: true, editable: [
      { object: 'deal', name: 'actionyotei', label: 'CSアクション予定日', type: 'date', field_type: 'date', options: [] },
      { object: 'deal', name: 'actionnaiyou', label: 'CSアクション内容', type: 'enumeration', field_type: 'select', options: [{ value: 'call', label: '電話' }] },
    ] }));
    if (path.pathname.startsWith('/api/crm/workspace/deals/')) return Promise.resolve(response({ hubspot_portal_id: '123', selected: { deal: { actionyotei: '2026-10-21', actionnaiyou: 'call' } }, partial: [] }));
    return Promise.resolve(response({ status: 'ready', owner: '11', owner_field: 'consultant', notice: null, owners: [{ id: '11', name: '架空の担当A', archived: false }] }));
  }));
  return calls;
}

function renderReview({ tester = true, admin = false } = {}) {
  return render(
    <ConsultingTesterContext.Provider value={tester}>
      <NavAdminContext.Provider value={admin}><WeeklyReview /></NavAdminContext.Provider>
    </ConsultingTesterContext.Provider>,
  );
}

it('最後の接触は、記録なし・未取得を 0 日と区別する', () => {
  expect(lastContactText(row)).toBe('12日前');
  expect(lastContactText(noContact)).toBe('記録なし');
  expect(lastContactText(unread)).toBe('未取得');
});

it('理由・満了まで・最後の接触・次の手を、担当ごとに上から並べる', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly&owner=11');
  mock();
  renderReview();
  const group = await screen.findByRole('region', { name: '架空の担当Aの今週の見直し' });
  expect(within(group).getByRole('heading', { level: 2 }).textContent).toBe('架空の担当A 理由のある案件 3 件のうち 3 件');
  const rows = within(group).getAllByRole('row');
  const first = rows[1];
  expect(first).toBeDefined();
  if (!first) throw new Error('1 行目が無い');
  expect(within(first).getAllByRole('listitem').map(el => el.textContent)).toEqual(row.reasons.map(r => r.text));
  expect(within(first).getAllByRole('cell')[1]?.textContent).toBe('52日');
  expect(within(first).getAllByRole('cell')[2]?.textContent).toBe('12日前');
  expect(within(first).getByRole('link', { name: '架空の採用支援A' }).getAttribute('href')).toContain('deal=101');
  expect(first.textContent).toContain('2026/10/21');
  expect(rows[2]?.textContent).toContain('記録なし');
  expect(rows[3]?.textContent).toContain('未取得');
  expect(screen.getByText(/2026\/12\/30のデータ/)).toBeTruthy();
  expect(screen.queryByRole('button', { name: /残り/ })).toBeNull();
});

it('上限は 10 件のまま、理由のある案件の件数と「残りを見る」を出す', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly');
  const rows = [row, noContact, unread, ...Array.from({ length: 9 }, (_, i) => filler(200 + i))];
  mock({ groups: [{ consultant: '架空の担当A', total: rows.length, rows }] });
  renderReview();
  const group = await screen.findByRole('region', { name: '架空の担当Aの今週の見直し' });
  expect(within(group).getByRole('heading', { level: 2 }).textContent).toBe('架空の担当A 理由のある案件 12 件のうち 10 件');
  expect(within(group).getAllByRole('row')).toHaveLength(11);
  fireEvent.click(within(group).getByRole('button', { name: '残り 2 件を見る' }));
  expect(within(group).getByRole('heading', { level: 2 }).textContent).toBe('架空の担当A 理由のある案件 12 件のうち 12 件');
  expect(within(group).getAllByRole('row')).toHaveLength(13);
  expect(within(group).queryByRole('button', { name: /残り/ })).toBeNull();
});

it('保存の栓が閉じているときは「まだ保存されません」と出し、保存ボタンは出さない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly');
  mock({ writes_enabled: false });
  renderReview();
  expect(await screen.findByText(WEEKLY_REVIEW_SAVING_OFF_NOTE)).toBeTruthy();
  const open = screen.getAllByRole('button', { name: '次の手を入れる' })[0];
  if (!open) throw new Error('次の手を入れるボタンが無い');
  fireEvent.click(open);
  expect(await screen.findByText('現在の予定：2026/10/21 ・ 電話')).toBeTruthy();
  expect(screen.getAllByText(WEEKLY_REVIEW_SAVING_OFF_NOTE).length).toBeGreaterThan(0);
  expect(screen.queryByRole('button', { name: '保存' })).toBeNull();
  expect(screen.getByRole('button', { name: '閉じる' })).toBeTruthy();
});

it('下書きは別の行を開いても、この画面を離れるまでは残る', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly');
  mock({ writes_enabled: false });
  renderReview();
  const group = await screen.findByRole('region', { name: '架空の担当Aの今週の見直し' });
  const openOf = (index: number) => {
    const target = within(group).getAllByRole('row')[index + 1];
    if (!target) throw new Error('行が無い');
    const button = within(target).getByRole('button', { name: '次の手を入れる' });
    fireEvent.click(button);
  };
  openOf(0);
  fireEvent.change(await screen.findByLabelText('日付'), { target: { value: '2027/02/01' } });
  fireEvent.change(screen.getByLabelText('内容'), { target: { value: 'call' } });
  fireEvent.click(screen.getByRole('button', { name: '閉じる' }));
  openOf(1);
  expect((await screen.findByLabelText<HTMLInputElement>('日付')).value).not.toBe('2027/02/01');
  fireEvent.click(screen.getByRole('button', { name: '閉じる' }));
  openOf(0);
  expect((await screen.findByLabelText<HTMLInputElement>('日付')).value).toBe('2027/02/01');
  expect(screen.getByLabelText<HTMLSelectElement>('内容').value).toBe('call');
});

it('保存の栓が開いているときは保存ボタンを出す（押すまで HubSpot には何も送らない）', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly');
  const calls = mock({ writes_enabled: true });
  renderReview();
  expect(await screen.findByRole('heading', { level: 1, name: '今週の見直し' })).toBeTruthy();
  expect(screen.queryByText(WEEKLY_REVIEW_SAVING_OFF_NOTE)).toBeNull();
  const open = screen.getAllByRole('button', { name: '次の手を入れる' })[0];
  if (!open) throw new Error('次の手を入れるボタンが無い');
  fireEvent.click(open);
  const save = await screen.findByRole('button', { name: '保存' });
  expect(save.hasAttribute('disabled')).toBe(true);
  expect(calls.some(url => url.includes('/next-action'))).toBe(false);
});

it('テスターでも管理者でもない人には何も読ませず、案内だけを出す', async () => {
  const calls = mock();
  renderReview({ tester: false, admin: false });
  expect(await screen.findByText(WEEKLY_REVIEW_FORBIDDEN_NOTE)).toBeTruthy();
  await waitFor(() => { expect(calls).toEqual([]); });
});

it('問題と Zoom の注意書きをそのまま見せる', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly');
  mock({ applications_status: 'preparing', problems: ['応募の減り方はまだ読み込めていません（応募が急に減った案件の画面と同じ集計です）。'], zoom_status: 'missing' });
  renderReview();
  expect(await screen.findByText('応募の減り方はまだ読み込めていません（応募が急に減った案件の画面と同じ集計です）。')).toBeTruthy();
  expect(screen.getByText(/Zoom 開催記録は未取得です/)).toBeTruthy();
});

it('集計中のまま止まらず、できたら読み直す', async () => {
  vi.useFakeTimers();
  try {
    window.history.replaceState(null, '', '/app/job-copy?view=weekly');
    let call = 0;
    vi.stubGlobal('fetch', vi.fn((input: string) => {
      const path = new URL(input, window.location.origin);
      if (path.pathname === '/api/job-copy/weekly-review') {
        call += 1;
        return Promise.resolve(response(call === 1 ? { status: 'preparing', writes_enabled: false } : weekly()));
      }
      return Promise.resolve(response({ status: 'ready' }));
    }));
    renderReview();
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    expect(screen.getByText('案件を集計しています…')).toBeTruthy();
    // 準備中の応答のあと、次の読み直しが自動で走る（止まったままにしない）。
    await act(async () => { await vi.advanceTimersByTimeAsync(2500); });
    expect(screen.getByRole('region', { name: '架空の担当Aの今週の見直し' })).toBeTruthy();
    expect(call).toBeGreaterThanOrEqual(2);
  } finally { vi.useRealTimers(); }
});

it('メニューの「今週の見直し」はテスターと管理者だけに出る', async () => {
  window.history.replaceState(null, '', '/app/job-copy');
  mock();
  const menu = (tester: boolean, admin: boolean) => render(
    <ConsultingTesterContext.Provider value={tester}>
      <NavAdminContext.Provider value={admin}><ConsultantMenu><p>画面</p></ConsultantMenu></NavAdminContext.Provider>
    </ConsultingTesterContext.Provider>,
  );
  menu(true, false);
  expect(await screen.findByRole('button', { name: '今週の見直し' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '今週の見直し' }));
  expect(new URLSearchParams(window.location.search).get('view')).toBe('weekly');
  cleanup();
  menu(false, true);
  expect(await screen.findByRole('button', { name: '今週の見直し' })).toBeTruthy();
  cleanup();
  menu(false, false);
  await screen.findByRole('button', { name: 'アラート案件' });
  expect(screen.queryByRole('button', { name: '今週の見直し' })).toBeNull();
});
