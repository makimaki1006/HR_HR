// @vitest-environment happy-dom
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { RecallListResponse } from '../../generated/RecallListResponse';
import { CallQueueScreen } from './CallQueueScreen';
import { modeUrl } from './CrmModeSwitch';
import { DEFAULT_FILTERS, scopeMatches } from './queueModel';
import { deferredFetcher, makeItem, makeResponse, okCatalogFetch, okMetadataFetch, okUserFetch, resetDockStorage } from './queueTestUtil';
import { RECALL_SECTION_LABELS, addRecall, recallFetch, recallHeadAt, recallList, recallOld, recallUrl } from './recallList';

beforeEach(() => { resetDockStorage(); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const partial = { missing_contacts: 0, missing_companies: 0, failed: [], excluded: { no_phone: 0, stop_reason: 0, out_of_scope: 0 }, unknown_stages: 0 };
const recalled = (id: string, status: 'not_called' | 'called' | 'unverified', notices: string[] = []) => makeItem(id, {
  recall: { recall_on: '2026-10-03', recall_time: '10', status, called_on: status === 'called' ? '2026-10-04' : null, notices },
});

it('URL を見分け、取引へ移ると外れる。担当と 30 日より前の切り替えは URL に残す', () => {
  expect(recallList('?list=recall')).toBe(true);
  expect(recallOld('?list=recall&old=1')).toBe(true);
  expect(recallUrl(true, '9001')).toBe('?list=recall&old=1&owner=9001');
  expect(modeUrl('?list=recall&old=1', false)).toBe('?');
});

it('応答を架電一覧の形に直し、担当・続き・30 日より前を渡す', async () => {
  const body: RecallListResponse = {
    items: [recalled('1', 'not_called')], next_after: 0, next_mark: 'called', owner: '9001',
    partial: { ...partial, recall: { called: 2, unverified: 1, no_phone: 0, stopped: 1, older: 5, daily_limit: null } },
    generated_at: '2026-10-05T03:00:00Z',
  };
  const urls: string[] = [];
  vi.stubGlobal('fetch', (url: string) => {
    urls.push(url);
    return Promise.resolve(new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } }));
  });
  const r = await recallFetch(true)({ ...DEFAULT_FILTERS, owner: '9001' }, '25:held', new AbortController().signal);
  expect(urls[0]).toContain('/api/crm/call-queue/recall?old=1&owner=9001&after=25&mark=held');
  if (!r.ok) throw new Error('fetch');
  expect(r.data.next_cursor).toBe('0:called');
  expect(scopeMatches(r.data.scope, { ...DEFAULT_FILTERS, owner: '9001' })).toBe(true);
  // 30 日より前の件数は 1 ページ目の値を残す
  expect(addRecall({ called: 1, unverified: 0, no_phone: 0, stopped: 0, older: 5, daily_limit: null }, { called: 2, unverified: 1, no_phone: 1, stopped: 0, older: null, daily_limit: null }))
    .toEqual({ called: 3, unverified: 1, no_phone: 1, stopped: 0, older: 5, daily_limit: null });
});

it('まだかけていない分とかけた分の前に区切りを出し、かけた分には入れ直しの文を出す', async () => {
  const items = [recalled('1', 'not_called'), recalled('2', 'unverified', ['かけたかを確かめられていません']),
    recalled('3', 'called', ['再架電日の当日以降（10/04）に連絡の記録があります。次の日付を入れ直してください'])];
  expect(items.map((_, i) => recallHeadAt(items, i))).toEqual(['open', null, 'called']);
  // 1 日の件数の所でも区切る (かけた分の中では区切らない)
  expect(items.map((_, i) => recallHeadAt(items, i, 1))).toEqual(['open', 'rest', 'called']);
  expect(recallHeadAt(items, 2, 2)).toBe('called');
  const { calls, fetcher } = deferredFetcher();
  render(<CallQueueScreen recall catalogFetcher={okCatalogFetch} metadataFetcher={okMetadataFetch} userFetcher={okUserFetch} fetcher={fetcher} initialSearch="?list=recall" />);
  await act(async () => {
    calls[0]?.resolve({ ok: true, data: makeResponse(calls[0].filters, items, { total: null,
      partial: { ...partial, recall: { called: 1, unverified: 1, no_phone: 0, stopped: 0, older: 4, daily_limit: null } } }) });
    await Promise.resolve();
  });
  expect(screen.getAllByTestId('recall-section').map(e => e.textContent)).toEqual([RECALL_SECTION_LABELS.open, RECALL_SECTION_LABELS.called]);
  expect(screen.getByRole('link', { name: '再架電日が来た' }).getAttribute('aria-current')).toBe('page');
  expect(screen.queryByRole('form', { name: '絞り込みと並び替え' })).toBeNull();
  expect(screen.getAllByTestId('queue-row-recall')[0]?.textContent).toContain('2026/10/03 10時');
  expect(screen.getByText(/次の日付を入れ直してください/)).toBeTruthy();
  expect(screen.getByTestId('recall-older').getAttribute('href')).toBe('?list=recall&old=1');
  expect(screen.getByTestId('recall-older').textContent).toContain('4 件');
  // かけた分は、ページを送らなくても上の入口から開ける
  expect(screen.getByTestId('recall-called-link').getAttribute('href')).toBe('?list=recall&part=called');
  expect(screen.getByTestId('recall-called-link').textContent).toContain('1 件');
});

it('かけた分だけを開くときは、かけた分の先頭から読む', async () => {
  const urls: string[] = [];
  vi.stubGlobal('fetch', (url: string) => {
    urls.push(url);
    return Promise.resolve(new Response(JSON.stringify({ items: [], next_after: null, next_mark: null, owner: 'all', partial, generated_at: '2026-10-05T03:00:00Z' }),
      { headers: { 'content-type': 'application/json' } }));
  });
  await recallFetch(false, true)(DEFAULT_FILTERS, null, new AbortController().signal);
  expect(urls[0]).toContain('/api/crm/call-queue/recall?after=0&mark=called');
  expect(recallUrl(false, '', true)).toBe('?list=recall&part=called');
});
