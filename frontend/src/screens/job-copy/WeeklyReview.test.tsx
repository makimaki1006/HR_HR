// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ConsultingTesterContext, NavAdminContext } from '../../shell/consultingTester';
import { ConsultantMenu } from './ConsultantMenu';
import { WeeklyReview, WEEKLY_REVIEW_FORBIDDEN_NOTE, WEEKLY_REVIEW_SAVING_OFF_NOTE, lastContactText } from './WeeklyReview';
import type { WeeklyReviewResponse, WeeklyReviewRow } from './WeeklyReview';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const row: WeeklyReviewRow = {
  deal_id: '101', name: '架空の採用支援A', company: '架空の運輸A', consultant: '架空の担当A', score: 5,
  reasons: [
    { key: 'applications_drop', text: '応募が急に減った（前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%））', points: 3 },
    { key: 'mtg_gap', text: 'MTG が 45 日無い', points: 3 },
    { key: 'expiry', text: '満了まで 52 日', points: 2 },
  ],
  days_left: 52, days_since_contact: 12, n_contact: 4, mtg_days: 45,
  actionyotei: '2026-10-21', actionnaiyou: '電話',
};
const noContact: WeeklyReviewRow = { ...row, deal_id: '102', name: '架空の採用支援B', days_since_contact: null, n_contact: 0, reasons: [{ key: 'expiry', text: '満了まで 30 日', points: 2 }], days_left: 30 };
const unread: WeeklyReviewRow = { ...row, deal_id: '103', name: '架空の採用支援C', days_since_contact: null, n_contact: null, reasons: [{ key: 'flag', text: '接触の記録が無い', points: 1 }], days_left: null };

const response = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'content-type': 'application/json' } });
const weekly = (patch: Partial<WeeklyReviewResponse> = {}): WeeklyReviewResponse => ({
  status: 'ready', as_of: '2026-12-30', writes_enabled: false, applications_status: 'ready', applications_period: '11/23〜12/20',
  problems: [], groups: [{ consultant: '架空の担当A', rows: [row, noContact, unread] }], hubspot_portal_id: '123', ...patch,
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
  expect(within(group).getByRole('heading', { level: 2 }).textContent).toBe('架空の担当A 3件');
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

it('問題をそのまま見せる（応募の減り方がまだ読み込めていない等）', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=weekly');
  mock({ applications_status: 'preparing', problems: ['応募の減り方はまだ読み込んでいません。'] });
  renderReview();
  expect(await screen.findByText('応募の減り方はまだ読み込んでいません。')).toBeTruthy();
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
