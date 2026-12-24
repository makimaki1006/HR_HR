// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { ContactLinkRow } from '../../generated/ContactLinkRow';
import type { ContactLinks } from '../../generated/ContactLinks';
import { DealSummary } from './DealSummary';
const api = vi.hoisted(() => vi.fn<(path: string) => Promise<unknown>>());
vi.mock('../../api/client', async original => ({ ...await original<typeof import('../../api/client')>(), apiGet: api }));
vi.mock('../../components/EChart', () => ({ EChart: () => <div /> }));

const row = (over: Partial<ContactLinkRow>): ContactLinkRow => ({ key: '1.1.601', item_id: '601', kind: 'call', at: 1_700_000_100, person: '見本 花子', counterpart: null, direction: 'out', seconds: 75, term: 'in', subject: null, subject_hidden: false, can_open: false, ...over });
const page = (over: Partial<ContactLinks>): ContactLinks => ({ status: 'ready', as_of: '2026-12-24T01:00:00+09:00', access: 'limited', subjects_failed: false, rows: [], listed_ids: [], next: null, ...over });
const DETAIL = { meta: { found: true, elsewhere: 'ok' }, deal: {}, events: [
  { kind: 'call', call_id: '601', date: '2023-11-15', time: '07:15', duration_sec: 75, summary: { summary: '見本の要約' } },
  { kind: 'zoom_mtg', date: '2023-11-16', time: '10:00' },
] };
let detail: unknown = DETAIL;
let list: (path: string) => unknown = () => ({ ok: true, data: page({}) });
const ok = (data: unknown) => ({ ok: true, data });
beforeEach(() => {
  detail = DETAIL;
  api.mockImplementation(path => Promise.resolve(
    path.includes('/contacts') ? list(path)
      : path.includes('deal-detail') ? ok(detail)
        : path.includes('deal-applications') ? ok({ shared_applications: 0, listings: [] })
          : path.includes('listing-body-dates') ? ok({ dates: {} })
            : path.includes('/api/job-copy/listings') ? ok({ status: 'ready', total: 0, listings: [], titles: [], offset: 0, next_offset: null, refreshing: false, refresh_failed: false, index_built_at: '2026-10-12T00:00:00Z' })
              : { ok: false, error: new Error('x') }));
});
afterEach(() => { cleanup(); vi.resetAllMocks(); window.history.replaceState(null, '', '/'); });
const open = () => render(<DealSummary deal={{ id: '9', name: '案件', prefecture: '', title: '', media: '' }} billingByJob={{}} onOpenListing={vi.fn()} />);

it('担当でない人: 種類・日時・人は出し、件名と本文のボタンは出さない。今ある要約は同じ行から開ける', async () => {
  list = () => ok(page({ listed_ids: ['1.601', '2.501'], rows: [row({}), row({ key: '1.2.501', item_id: '501', kind: 'email', seconds: null, subject_hidden: true, direction: 'in', term: 'before' })] }));
  open();
  const table = await screen.findByRole('table', { name: '過去の連絡' });
  await waitFor(() => { expect(within(table).getAllByRole('button')).toHaveLength(1); });
  const cells = within(table).getAllByRole('row').slice(1).map(tr => [...tr.querySelectorAll('td')].map(td => td.textContent));
  expect(cells[0]?.slice(0, 8)).toEqual(['2023/11/15 07:15', '電話', 'こちらから', '非表示', '見本 花子', '1分15秒', '契約中', '要約あり']);
  expect(cells[1]?.slice(1, 8)).toEqual(['メール', '相手から', '非表示', '見本 花子', '—', '契約の前', '非表示']);
  expect(screen.queryByRole('button', { name: /本文を開く/ })).toBeNull();
  fireEvent.click(within(table).getByRole('button', { name: /要約を開く/ }));
  expect(within(table).getByText('見本の要約')).toBeTruthy();
  // 同じ電話は 1 回だけ。一覧に入っていない記録（録画の無い MTG）は消さずに下に出す。
  expect(await screen.findByText('上の一覧にまだ入っていない記録です。')).toBeTruthy();
  expect(screen.getByText('Zoom の開催記録')).toBeTruthy();
  expect(screen.getAllByText('見本の要約')).toHaveLength(1);
  expect(api.mock.calls.some(([path]) => path.includes('/contacts/body'))).toBe(false);
});

it('担当: 本文は押したときだけ読み、危ない HTML は落とす。断られたら理由を出す', async () => {
  list = path => path.includes('/contacts/body')
    ? path.includes('501') ? ok({ title: '見本の件名', from: 'a@example.test', to: 'b@example.test', text: null, html: '<p>見本の本文<img src=x onerror="window.bad=1"></p><script>window.bad=1</script>', items: [] })
      : { ok: false, error: Object.assign(new Error('x'), { body: { code: 'contact_body_denied' } }) }
    : ok(page({ access: 'full', rows: [row({ key: '1.2.501', item_id: '501', kind: 'email', subject: '見本の件名', counterpart: '見本 次郎', can_open: true }), row({ can_open: true })] }));
  open();
  const table = await screen.findByRole('table', { name: '過去の連絡' });
  expect(within(table).getByText('見本の件名')).toBeTruthy();
  expect(within(table).getByText('見本 次郎')).toBeTruthy();
  expect(await within(table).findByText('見本の要約')).toBeTruthy();
  expect(api.mock.calls.some(([path]) => path.includes('/contacts/body'))).toBe(false);
  fireEvent.click(within(table).getByRole('button', { name: /のメールの本文を開く/ }));
  expect((await within(table).findByText('見本の本文')).closest('.cl-html')?.innerHTML).toBe('<p>見本の本文</p>');
  fireEvent.click(within(table).getByRole('button', { name: /の電話の本文を開く/ }));
  expect(await within(table).findByText('本文を見られるのは、この案件の担当と管理者だけです。')).toBeTruthy();
});

it('続きを見ると次の50件を足し、種類で絞ると読み直す', async () => {
  list = path => ok(path.includes('after=') ? page({ rows: [row({ key: '0.1.602', item_id: '602', person: '見本 次郎' })] })
    : path.includes('kind=mtg') ? page({}) : page({ rows: [row({})], next: '1.1.601' }));
  open();
  fireEvent.click(await screen.findByRole('button', { name: '続きを見る（次の50件）' }));
  expect(await screen.findByText('見本 次郎')).toBeTruthy();
  expect(screen.getByText('見本 花子')).toBeTruthy();
  expect(screen.queryByRole('button', { name: /続きを見る/ })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'MTG' }));
  expect(await screen.findByText('この種類の連絡の記録はありません。')).toBeTruthy();
});

it('一覧が読めないときは、そこだけ「いまは読めません」。今までの記録はそのまま出す', async () => {
  list = () => ok(page({ status: 'unavailable', as_of: null }));
  open();
  expect(await screen.findByText(/過去の連絡は、いまは読めません。/)).toBeTruthy();
  expect(await screen.findByText('Zoom の開催記録')).toBeTruthy();
  expect(screen.getByText('見本の要約')).toBeTruthy();
});

it('一覧に入っていない電話は、今までの欄に残す', async () => {
  list = () => ok(page({ rows: [row({ key: '1.1.777', item_id: '777' })], listed_ids: ['1.777'] }));
  open();
  expect(await screen.findByText('見本の要約')).toBeTruthy();
});

it('議事の無い MTG には、担当にもボタンを出さない', async () => {
  list = () => ok(page({ access: 'full', rows: [row({ key: '1.3.aa', item_id: 'aa', kind: 'mtg', seconds: null, can_open: false })], listed_ids: ['3.aa'] }));
  open();
  expect(await screen.findByText('議事はありません')).toBeTruthy();
  expect(screen.queryByRole('button', { name: /本文を開く/ })).toBeNull();
});

it('別の案件の記録は出さず、件数だけを伝える。確かめられないときは、そう書いて残す', async () => {
  const events = [{ kind: 'email', mail_id: '801', date: '2023-11-15', direction: '送った', subject: null, subject_hidden: true, elsewhere: true }, { kind: 'zoom_mtg', date: '2023-11-16' }];
  detail = { ...DETAIL, events };
  list = () => ok(page({}));
  open();
  expect(await screen.findByText('Zoom の開催記録')).toBeTruthy();
  expect(screen.getByText(/別の案件の記録になっているものが 1件あります/)).toBeTruthy();
  expect(screen.queryByText(/件名は非表示/)).toBeNull();
  cleanup();
  detail = { ...DETAIL, meta: { found: true, elsewhere: 'unknown' }, events: events.map(event => ({ ...event, elsewhere: undefined })) };
  open();
  expect(await screen.findByText(/別の案件の記録も混ざっていることがあります/)).toBeTruthy();
  expect(screen.getByText(/件名は非表示/)).toBeTruthy();
});
