// @vitest-environment happy-dom
import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { CompanyNotice } from '../../generated/CompanyNotice';
import { ApiHttpError } from '../../api/client';
import { ASK_AGAIN_MS, NOTICE_FAILED, STALE_MS, useCompanyNotices } from './useCompanyNotices';
import type { NoticesFetch } from './useCompanyNotices';

type Reply = Awaited<ReturnType<NoticesFetch>>;
const clear = (deal_id: string): CompanyNotice => ({ deal_id, blocked: false, read: true, notices: [], deals: [], deals_total: 0 });
const blocked = (id: string): CompanyNotice => ({ ...clear(id), blocked: true, notices: ['印あり'] });
const ok = (...items: CompanyNotice[]): Reply => ({ ok: true, data: { items } });
const ng: Reply = { ok: false, error: new ApiHttpError(504, { error_kind: 'crm_timeout' }) };

/** 要求ごとに、答える関数をためる */
let calls: { ids: string[]; reply: (r: Reply) => Promise<void> }[] = [];
const fetcher: NoticesFetch = ids => new Promise(resolve => {
  calls.push({ ids, reply: async r => { await act(async () => { resolve(r); await vi.advanceTimersByTimeAsync(0); }); } });
});
const call = (i: number) => { const c = calls[i]; if (!c) throw new Error(`call ${String(i)}`); return c; };
const pass = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

beforeEach(() => { calls = []; vi.useFakeTimers(); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); });

const ROWS = ['1', '2'];
function setup() {
  const initialProps: { open: string | null; list: string } = { open: null, list: 'a' };
  return renderHook((p: typeof initialProps) => useCompanyNotices(ROWS, p.open, p.list, 'live', fetcher), { initialProps });
}

it('10 分より古い「印なし」は、読み直しの間は確かめている途中、失敗したら確かめられていない', async () => {
  const h = setup();
  await call(0).reply(ok(clear('1'), clear('2')));
  expect(h.result.current.of('1')).toEqual({ data: clear('1'), checking: false, failed: false });
  await pass(STALE_MS + 1);
  h.rerender({ open: '1', list: 'a' });
  expect(h.result.current.of('1')).toEqual({ data: null, checking: true, failed: false });
  // 3 回とも応答が無い
  for (const wait of [4_000, 15_000, 0]) { await call(calls.length - 1).reply(ng); await pass(wait); }
  expect(calls.map(c => c.ids)).toEqual([['1', '2'], ['1'], ['1'], ['1']]);
  expect(h.result.current.of('1')).toEqual({ data: null, checking: false, failed: true });
});

it('印のあった答えは、古くても、読み直しに失敗しても残す', async () => {
  const h = setup();
  await call(0).reply(ok(blocked('1'), clear('2')));
  await pass(STALE_MS + 1);
  h.rerender({ open: '1', list: 'a' });
  expect(h.result.current.of('1')).toEqual({ data: blocked('1'), checking: true, failed: false });
  for (const wait of [4_000, 15_000, 0]) { await call(calls.length - 1).reply(ng); await pass(wait); }
  expect(h.result.current.of('1')).toEqual({ data: blocked('1'), checking: false, failed: true });
  // 読めて印が無くなっていれば消す
  act(() => { h.result.current.retry('1'); });
  await call(calls.length - 1).reply(ok(clear('1')));
  expect(h.result.current.of('1')).toEqual({ data: clear('1'), checking: false, failed: false });
});

it('読んでいる途中に保存したら、終わった後にもう一度読む', async () => {
  const h = setup();
  act(() => { h.result.current.refresh(); });
  expect(calls).toHaveLength(1);
  await call(0).reply(ok(clear('1'), clear('2')));
  expect(calls.map(c => c.ids)).toEqual([['1', '2'], ['1', '2']]);
  await call(1).reply(ok(blocked('1'), clear('2')));
  expect(h.result.current.of('1').data?.blocked).toBe(true);
  expect(calls).toHaveLength(2);
});

it('先に始めた要求の答えが後から届いても、新しい答えを消さない', async () => {
  const h = setup();
  h.rerender({ open: '1', list: 'a' });
  expect(calls.map(c => c.ids)).toEqual([['1', '2'], ['1']]);
  await call(1).reply(ok(blocked('1')));
  await call(0).reply(ok(clear('1'), clear('2')));
  expect(h.result.current.of('1').data?.blocked).toBe(true);
  expect(h.result.current.of('2').data).toEqual(clear('2'));
});

it('取引を開いた・一覧を読み直したときは、1 分より古ければ聞き直す（ほかの人が付けた印を出す）', async () => {
  const h = setup();
  await call(0).reply(ok(clear('1'), clear('2')));
  await pass(ASK_AGAIN_MS - 1_000);
  h.rerender({ open: '1', list: 'a' });
  expect(calls).toHaveLength(1);
  h.rerender({ open: null, list: 'a' });
  await pass(2_000);
  h.rerender({ open: '1', list: 'a' });
  expect(call(1).ids).toEqual(['1']);
  // まだ 10 分たっていない答えは、聞いている間も出したまま
  expect(h.result.current.of('1').checking).toBe(false);
  await call(1).reply(ok(blocked('1')));
  expect(h.result.current.of('1').data?.blocked).toBe(true);
  h.rerender({ open: '1', list: 'b' });
  expect(call(2).ids).toEqual(['2']);
});

const show = (v: 'hidden' | 'visible') => {
  vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(v);
  act(() => { document.dispatchEvent(new Event('visibilitychange')); });
};

it('開いたままの取引は、10 分を過ぎたら聞き直す。古い「印なし」は確かめている途中に戻る', async () => {
  const h = setup();
  await call(0).reply(ok(clear('1'), clear('2')));
  h.rerender({ open: '1', list: 'a' });
  await pass(STALE_MS);
  expect(calls).toHaveLength(1);
  await pass(60_000);
  expect(calls.map(c => c.ids)).toEqual([['1', '2'], ['1']]);
  expect(h.result.current.of('1')).toEqual({ data: null, checking: true, failed: false });
  // 答えを待っている間は重ねて聞かない
  await pass(STALE_MS * 2);
  expect(calls).toHaveLength(2);
  await call(1).reply(ok(blocked('1')));
  expect(h.result.current.of('1').data?.blocked).toBe(true);
  // 開いていなければ聞かない
  h.rerender({ open: null, list: 'a' });
  await pass(STALE_MS * 3);
  expect(calls).toHaveLength(2);
});

it('隠れている間は聞かず、画面に戻ったときに 1 分より古ければ聞き直す', async () => {
  const h = setup();
  await call(0).reply(ok(clear('1'), clear('2')));
  h.rerender({ open: '1', list: 'a' });
  show('hidden');
  await pass(30_000);
  show('visible');
  expect(calls).toHaveLength(1);
  show('hidden');
  await pass(4 * 60 * 60_000);
  expect(calls).toHaveLength(1);
  show('visible');
  act(() => { window.dispatchEvent(new Event('focus')); });
  expect(calls.map(c => c.ids)).toEqual([['1', '2'], ['1']]);
  expect(h.result.current.of('1').checking).toBe(true);
});

it('サーバが「読み取れませんでした」と返しても前の印を残す。続けて読めなくても同じ。読めたら入れ替える', async () => {
  const h = setup();
  const unread = (id: string, over: Partial<CompanyNotice> = {}): CompanyNotice => ({ ...clear(id), read: false, notices: [NOTICE_FAILED], ...over });
  await call(0).reply(ok(blocked('1'), clear('2')));
  const again = async (id: string, r: CompanyNotice) => { act(() => { h.result.current.retry(id); }); await call(calls.length - 1).reply(ok(r)); return h.result.current.of(id); };
  expect(await again('1', unread('1'))).toEqual({ data: blocked('1'), checking: false, failed: true });
  expect(await again('1', unread('1'))).toEqual({ data: blocked('1'), checking: false, failed: true });
  // 一部だけ読めた分の文は足す
  expect((await again('1', unread('1', { notices: ['契約中', NOTICE_FAILED] }))).data?.notices).toEqual(['印あり', '契約中']);
  expect(await again('1', clear('1'))).toEqual({ data: clear('1'), checking: false, failed: false });
  // 前に印が無かったものは、読めなかった答えをそのまま出す
  expect(await again('2', unread('2'))).toEqual({ data: unread('2'), checking: false, failed: false });
  // 一部だけ読めて新しく架電禁止が見つかったら、それを元にする
  await again('2', { ...clear('2'), notices: ['契約中'] });
  const s = await again('2', unread('2', { blocked: true, notices: ['印あり', NOTICE_FAILED] }));
  expect(s).toMatchObject({ failed: true, data: { blocked: true, notices: ['印あり', '契約中'] } });
});
