// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { CompanyNotice } from '../../generated/CompanyNotice';
import { ApiHttpError } from '../../api/client';
import { CallQueueScreen } from './CallQueueScreen';
import { NOTICE_FAILED_NOW, NOTICE_LOADING } from './CompanyNotice';
import { NOTICE_FAILED, STALE_MS } from './useCompanyNotices';
import type { NoticesFetch } from './useCompanyNotices';
import { makeItem, makeResponse, okCatalogFetch, okUserFetch, resetDockStorage } from './queueTestUtil';
import type { QueueFetch } from './useCallQueue';

beforeEach(() => { resetDockStorage(); });
afterEach(() => { cleanup(); vi.useRealTimers(); });

const notice = (deal_id: string, over: Partial<CompanyNotice> = {}): CompanyNotice => ({ deal_id, blocked: false, read: true, notices: [], deals: [], deals_total: 0, ...over });
const BLOCKED = '同じ会社に架電禁止の取引があります';
const blocked = (id: string) => notice(id, {
  blocked: true, notices: [BLOCKED], deals_total: 3,
  deals: ['甲', '乙', '丙'].map(n => ({ name: `架空取引${n}`, kinds: ['架電禁止理由'], url: `https://example.invalid/${n}` })),
});
const rows: QueueFetch = filters => Promise.resolve({ ok: true, data: makeResponse(filters, ['101', '102', '103'].map(id => makeItem(id))) });

function show(noticesFetcher: NoticesFetch) {
  render(<CallQueueScreen catalogFetcher={okCatalogFetch} userFetcher={okUserFetch} fetcher={rows}
    noticesFetcher={noticesFetcher} initialSearch="?view=queue" />);
}
const rowOf = async (n: number) => {
  const li = (await screen.findByRole('list', { name: '架電キュー' })).querySelectorAll<HTMLElement>('.cq-row')[n];
  if (!li) throw new Error('row');
  return li;
};

it('行は待たせず、確かめている間はそう出し、後から注意と取引のリンクが付く', async () => {
  let resolve: ((v: Awaited<ReturnType<NoticesFetch>>) => void) | undefined;
  const f = vi.fn<NoticesFetch>(() => new Promise(r => { resolve = r; }));
  show(f);
  const first = await rowOf(0);
  expect(within(first).getByText(NOTICE_LOADING)).toBeTruthy();
  // 「確かめています」は行と同時に出て、聞くのはその直後（描画の後の処理）なので、呼ばれるまで待つ
  await waitFor(() => { expect(f.mock.calls.map(c => c[0])).toEqual([['101', '102', '103']]); });
  await act(async () => { resolve?.({ ok: true, data: { items: [blocked('101'), notice('102', { notices: ['同じ会社が契約中です'] }), notice('103')] } }); await Promise.resolve(); });
  expect(first.textContent).toContain(`⚠ ${BLOCKED}（架電禁止理由）`);
  expect(within(first).getByRole('link', { name: '架空取引甲' }).getAttribute('href')).toBe('https://example.invalid/甲');
  expect(first.textContent).toContain('ほか 1 件');
  expect((await rowOf(1)).textContent).toContain('⚠ 同じ会社が契約中です');
  expect((await rowOf(2)).textContent).not.toMatch(/⚠|確かめ/);
});

it('開いた取引の発信ボタンのそばにも出し、発信は止めない', async () => {
  render(<CallQueueScreen catalogFetcher={okCatalogFetch} userFetcher={okUserFetch} initialSearch="?view=queue&mode=fixture"
    noticesFetcher={ids => Promise.resolve({ ok: true, data: { items: ids.map(blocked) } })} />);
  const first = await rowOf(0);
  await waitFor(() => { expect(first.textContent).toContain(BLOCKED); });
  const button = first.querySelector('button');
  if (!button) throw new Error('button');
  fireEvent.click(button);
  const box = (await screen.findAllByTestId('company-notice'))[0];
  if (!box) throw new Error('box');
  expect(box.textContent).toContain(BLOCKED);
  expect(within(box).getAllByRole('link')).toHaveLength(3);
  expect(screen.queryByTestId('dial-disabled-reason')?.textContent ?? '').not.toContain('架電禁止');
});

it('読めなかったら、印が無いようには見せない。間をあけてもう一度聞く', async () => {
  vi.useFakeTimers();
  const f = vi.fn<NoticesFetch>(() => Promise.resolve({ ok: false, error: new ApiHttpError(503, { error_kind: 'hubspot_busy' }) }));
  show(f);
  await act(async () => { await vi.advanceTimersByTimeAsync(10); });
  expect(screen.getAllByText(NOTICE_LOADING)).toHaveLength(3);
  await act(async () => { await vi.advanceTimersByTimeAsync(20_000); });
  expect(f).toHaveBeenCalledTimes(3);
  expect(screen.getAllByText(`⚠ ${NOTICE_FAILED}`)).toHaveLength(3);
});

it('印のあった取引は、次に読み取れなくても前の印と取引の名前を残し、今は確かめられていないと添える', async () => {
  vi.useFakeTimers();
  let unread = false;
  const f = vi.fn<NoticesFetch>(ids => Promise.resolve({ ok: true, data: { items: ids.map(id => unread ? notice(id, { read: false, notices: [NOTICE_FAILED] }) : blocked(id)) } }));
  render(<CallQueueScreen catalogFetcher={okCatalogFetch} userFetcher={okUserFetch} noticesFetcher={f} initialSearch="?view=queue&mode=fixture" />);
  await act(async () => { await vi.advanceTimersByTimeAsync(500); });
  const button = (await vi.waitFor(() => screen.getByRole('list', { name: '架電キュー' }))).querySelector<HTMLButtonElement>('.cq-row button');
  if (!button) throw new Error('button');
  fireEvent.click(button);
  await act(async () => { await vi.advanceTimersByTimeAsync(500); });
  unread = true;
  await act(async () => { await vi.advanceTimersByTimeAsync(STALE_MS + 60_000); });
  const box = screen.getAllByTestId('company-notice')[0];
  expect(box?.textContent).toContain(BLOCKED);
  expect(box?.textContent).toContain('架空取引甲');
  expect(box?.textContent).toContain(NOTICE_FAILED_NOW);
  expect(box?.textContent).not.toContain(NOTICE_FAILED);
  expect(box?.textContent).toContain('もう一度確かめる');
});
