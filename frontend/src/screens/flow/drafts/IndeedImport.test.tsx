// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowIndeedDealResponse } from '../../../generated/FlowIndeedDealResponse';
import type { FlowIndeedSet } from '../../../generated/FlowIndeedSet';
import { IndeedPanel, readCsvFile, setSummary, UNKNOWN } from './IndeedImport';

const set = (over: Partial<FlowIndeedSet>): FlowIndeedSet => ({
  key: 'company:hs:9', kind: 'company', label: '架空運輸株式会社', company_name: '架空運輸株式会社',
  company_key: 'hs:9', deal_id: '9001', jobs: [], has_jobs: true, items_at: '2026-12-30 11:05',
  searched: null, search_done: null, searched_at: '', imported_by: 'yamada@example.test',
  imported_at: '2026-12-31T01:00:00Z', file_name: '', assigned_by: '', assigned_at: '', base_key: 'company:hs:9', same_base_deals: [], ...over,
});
const job = (side: 'own' | 'rival' | 'check') => ({
  side, title: '架空の求人', company: '架空', location: '', salary: '', employment: '', url: '', posted: '', collected_at: '',
});
const json = (value: unknown, status = 200) =>
  new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('区分ごとの件数・0 件・一覧がまだを分ける', () => {
  expect(setSummary(set({ jobs: [job('own'), job('rival'), job('rival')] }))).toBe('相手の会社 1 件・競合 2 件');
  expect(setSummary(set({ has_jobs: false, searched: 0 }))).toBe('調べたが 0 件');
  expect(setSummary(set({ has_jobs: false, searched: 0, search_done: false }))).toBe('調べたが 0 件（検索は途中）');
  expect(setSummary(set({ jobs: [job('own')], searched: 0, searched_at: '2026-12-31 10:00' }))).toBe('相手の会社 1 件・2026-12-31 10:00 に調べ直して 0 件');
  expect(setSummary(set({ has_jobs: false, searched: 4 }))).toBe('検索で 4 件（求人の一覧はまだ入っていません）');
});

it('止まっている間は欄を出さない', async () => {
  const fetch = vi.fn(() => Promise.resolve(json({ enabled: false, sets: [], hidden: [], pending: [], pending_more: 0 })));
  vi.stubGlobal('fetch', fetch);
  const { container } = render(<IndeedPanel dealId="9001" />);
  await waitFor(() => { expect(fetch).toHaveBeenCalled(); });
  expect(container.textContent).toBe('');
});

it('貼り付けた表を入れ、人が選ぶ一覧から取引に付ける', async () => {
  const pending = set({ key: 'market:x', kind: 'market', label: 'ドライバー・群馬県', company_key: null, deal_id: null, jobs: [job('rival')] });
  let state: FlowIndeedDealResponse = { enabled: true, sets: [], hidden: [], pending: [{ ...pending, kind: 'company', same_base_deals: ['77'] }], pending_more: 2 };
  const posts: [string, unknown][] = [];
  const changed = vi.fn(() => Promise.resolve());
  vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
    if (init?.method === 'POST') {
      posts.push([url, JSON.parse(init.body as string)]);
      if (url.endsWith('/import')) {
        state = { ...state, sets: [set({ key: 'table:9001:1', kind: 'table', label: '貼り付けた表', company_key: null, jobs: [job('own')] })] };
        return Promise.resolve(json({ file_kind: '表', rows: 1, skipped: 0, sets: 1, attached: 1, other_company: 0, pending: 0, unchanged: 0, jobs_cut: 0 }));
      }
      state = { ...state, sets: [...state.sets, { ...pending, deal_id: '9001' }], pending: [] };
      return Promise.resolve(json({ ok: true }));
    }
    return Promise.resolve(json(state));
  }));
  render(<IndeedPanel dealId="9001" onChanged={changed} />);
  expect(await screen.findByText('まだありません（無くても進められます）')).toBeTruthy();
  fireEvent.change(screen.getByLabelText('表の貼り付け'), { target: { value: '会社名\t給与\n架空\t月給 25万円' } });
  fireEvent.click(screen.getByRole('button', { name: '貼り付けた表を入れる' }));
  await waitFor(() => { expect(posts[0]).toEqual(['/api/flow/indeed/9001/import', { text: '会社名\t給与\n架空\t月給 25万円', file_name: '' }]); });
  expect((await screen.findByRole('status')).textContent).toBe('表を 1 行読み、調べもの 1 件を入れました。この取引に付いたもの 1 件。');
  expect(await screen.findByText(/貼り付けた表: 貼り付けた表 相手の会社 1 件（2026-12-30 11:05 に集めた・yamada が/)).toBeTruthy();
  expect(screen.getByText(/同じ名前・同じ条件の調べものが、ほかの取引（1 件）に付いています/)).toBeTruthy();
  // 選ぶ前に求人の中身が見える
  expect(screen.getByText('架空の求人 / 架空')).toBeTruthy();
  expect(screen.getByText('ほかに 2 件あります（新しい 100 件だけを出しています）。')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'この取引に付ける' }));
  await waitFor(() => { expect(posts[1]).toEqual(['/api/flow/indeed/9001/assign', { set_key: 'market:x' }]); });
  await waitFor(() => { expect(screen.queryByRole('button', { name: 'この取引に付ける' })).toBeNull(); });
  expect(changed).toHaveBeenCalledTimes(2);
});

it('会社の番号で出た調べものはこの取引に出さないようにでき、また出せる', async () => {
  let state: FlowIndeedDealResponse = { enabled: true, sets: [set({ jobs: [job('own')] })], hidden: [], pending: [], pending_more: 0 };
  const posts: [string, unknown][] = [];
  vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
    if (init?.method === 'POST') {
      posts.push([url, JSON.parse(init.body as string)]);
      state = url.endsWith('/detach')
        ? { ...state, sets: [], hidden: state.sets }
        : { ...state, sets: state.hidden, hidden: [] };
      return Promise.resolve(json({ ok: true }));
    }
    return Promise.resolve(json(state));
  }));
  render(<IndeedPanel dealId="9001" />);
  fireEvent.click(await screen.findByRole('button', { name: 'この取引に出さない' }));
  await waitFor(() => { expect(posts[0]).toEqual(['/api/flow/indeed/9001/detach', { set_key: 'company:hs:9' }]); });
  expect((await screen.findByRole('status')).textContent).toBe('この取引には出さないようにしました。入れ直しても戻りません。');
  expect(await screen.findByText('この取引に出さないことにした調べもの 1 件')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'また出す' }));
  await waitFor(() => { expect(posts[1]).toEqual(['/api/flow/indeed/9001/restore', { set_key: 'company:hs:9' }]); });
});

it('UTF-8 で読めないファイルは Shift_JIS として読む', async () => {
  // 「会社名」を Shift_JIS で書いたもの
  const sjis = new Uint8Array([0x89, 0xef, 0x8e, 0xd0, 0x96, 0xbc]);
  expect(await readCsvFile(new Blob([sjis]))).toBe('会社名');
  expect(await readCsvFile(new Blob(['会社名']))).toBe('会社名');
});

it('返事が無いときは、入ったか確かめられないと出す', async () => {
  vi.stubGlobal('fetch', vi.fn((_url: string, init?: RequestInit) =>
    init?.method === 'POST'
      ? Promise.reject(new TypeError('Failed to fetch'))
      : Promise.resolve(json({ enabled: true, sets: [], hidden: [], pending: [], pending_more: 0 })),
  ));
  render(<IndeedPanel dealId="9001" />);
  fireEvent.change(await screen.findByLabelText('表の貼り付け'), { target: { value: '会社名\n架空' } });
  fireEvent.click(screen.getByRole('button', { name: '貼り付けた表を入れる' }));
  expect((await screen.findByRole('status')).textContent).toBe(UNKNOWN);
});
