// 架電一覧の行と、開いた取引の発信ボタンのそばに出す、同じ会社の取引の注意（D284・D285）。
// 一覧とは別に後から読む。読めるまでは「確かめています」、読めなければ「確かめられていません」と出す（印が無いことと取り違えない）。
import { useCallback, useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { ApiResult } from '../../api/client';
import type { CompanyNotice } from '../../generated/CompanyNotice';
import type { CompanyNoticesResponse } from '../../generated/CompanyNoticesResponse';
import type { QueueMode } from './queueModel';

export type NoticesFetch = (ids: string[], fresh: boolean, signal: AbortSignal) => Promise<ApiResult<CompanyNoticesResponse>>;

export const liveNoticesFetch: NoticesFetch = (ids, fresh, signal) =>
  apiGet<CompanyNoticesResponse>(`/api/crm/call-queue/company-notices?ids=${ids.join(',')}${fresh ? '&fresh=1' : ''}`, { signal, timeoutMs: 30_000 });

const clear = (deal_id: string): CompanyNotice => ({ deal_id, blocked: false, read: true, notices: [], deals: [], deals_total: 0 });
/** 架空サンプル: 番号の終わりが 1 と 2 の取引に注意を付ける（HubSpot は読まない） */
export const fixtureNoticesFetch: NoticesFetch = async ids => {
  await Promise.resolve();
  return {
    ok: true,
    data: {
      items: ids.map(id => {
        const n = Number(id.slice(-1));
        if (n === 1) return { ...clear(id), blocked: true, notices: ['同じ会社に架電禁止の取引があります'], deals: [{ name: '架空の別取引', kinds: ['架電禁止理由', '担当者ブロック'], url: null }], deals_total: 1 };
        if (n === 2) return { ...clear(id), notices: ['同じ会社が契約中です'] };
        return clear(id);
      }),
    },
  };
};

/** 1 回に聞く件数（サーバの上限は 50） */
const BATCH = 25;
/** これより古い答えは、一覧・取引を開き直したときに読み直す */
const STALE_MS = 10 * 60_000;
/** 失敗したときに、間をあけてもう一度聞く（サーバは読み取りを続けていることがある） */
const RETRY_MS = [4_000, 15_000];

/** 行・取引に渡す状態。`data` が無い間は、`failed` なら確かめられていない、そうでなければ確かめている途中 */
export interface NoticeState { data: CompanyNotice | null; failed: boolean }
/** await の後に読み直す（型の絞り込みを避ける） */
const isAborted = (s: AbortSignal) => s.aborted;
const PENDING: NoticeState = { data: null, failed: false };
const FAILED: NoticeState = { data: null, failed: true };

/** 読んだ時刻と、もう読み直さなくてよいか */
interface Meta { at: number; loading: boolean; ok: boolean; shown: boolean }

export interface CompanyNotices {
  /** 聞いていない取引（架電一覧の外など）も「確かめている途中」として返す */
  of: (id: string) => NoticeState;
  /** もう一度読む（控えを使わない） */
  retry: (id: string) => void;
  /** 保存した後など、持っている答えを古いものとして読み直す */
  refresh: () => void;
}

/**
 * `rowIds` はまとめて、`openId` は 1 件だけ先に読む。
 * `listKey` が変わったとき・取引を開いたときに、無い・古い・読めなかったものだけを読む
 */
export function useCompanyNotices(rowIds: readonly string[], openId: string | null, listKey: string, mode: QueueMode, fetcher?: NoticesFetch): CompanyNotices {
  const fetchRef = useRef<NoticesFetch>(liveNoticesFetch);
  useEffect(() => { fetchRef.current = fetcher ?? (mode === 'fixture' ? fixtureNoticesFetch : liveNoticesFetch); }, [fetcher, mode]);
  // 鍵にモードを入れる（実データと架空サンプルを混ぜない）
  const [view, setView] = useState<ReadonlyMap<string, NoticeState>>(new Map());
  const metaRef = useRef(new Map<string, Meta>());
  const [epoch, setEpoch] = useState(0);
  const alive = useRef<AbortController | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    const meta = metaRef.current;
    alive.current = ctl;
    return () => { ctl.abort(); alive.current = null; meta.clear(); };
  }, []);

  const load = useCallback((ids: string[], fresh: boolean) => {
    const ctl = alive.current;
    if (ctl === null || ids.length === 0) return;
    const meta = metaRef.current;
    const key = (id: string) => `${mode}|${id}`;
    // 読み直しの間も、前に読めた答えは出したままにする
    for (const id of ids) meta.set(key(id), { at: 0, ok: false, shown: false, ...meta.get(key(id)), loading: true });
    const attempt = async (n: number): Promise<void> => {
      const r = await fetchRef.current(ids, fresh, ctl.signal);
      if (isAborted(ctl.signal)) return;
      const wait = RETRY_MS[n];
      if (!r.ok && wait !== undefined) {
        await new Promise(resolve => { window.setTimeout(resolve, wait); });
        if (!isAborted(ctl.signal)) await attempt(n + 1);
        return;
      }
      const got = new Map<string, CompanyNotice | null>(r.ok ? r.data.items.map(x => [x.deal_id, x]) : []);
      for (const id of ids) {
        const data = got.get(id);
        const m = meta.get(key(id));
        // 別の要求で読めていれば、この要求の失敗では消さない
        if (!data && m?.ok === true) { got.set(id, null); m.loading = false; continue; }
        meta.set(key(id), { at: Date.now(), loading: false, ok: data?.read === true, shown: true });
      }
      setView(prev => {
        const next = new Map(prev);
        for (const id of ids) {
          const data = got.get(id);
          if (data === null) continue;
          next.set(key(id), data ? { data, failed: false } : FAILED);
        }
        return next;
      });
    };
    void attempt(0);
  }, [mode]);

  /** 無い・古い・読めなかったもの（読んでいる途中は除く） */
  const due = useCallback((id: string) => {
    const m = metaRef.current.get(`${mode}|${id}`);
    return m === undefined || (!m.loading && (!m.ok || Date.now() - m.at > STALE_MS));
  }, [mode]);

  useEffect(() => {
    if (openId === null) return;
    // 一覧の分としてまだ読んでいる途中でも、開いた取引は待たせずに読む
    const m = metaRef.current.get(`${mode}|${openId}`);
    if (due(openId) || m?.shown === false) load([openId], false);
  }, [openId, mode, epoch, due, load]);
  const rowKey = rowIds.join(',');
  useEffect(() => {
    const ids = rowKey === '' ? [] : rowKey.split(',').filter(due);
    for (let i = 0; i < ids.length; i += BATCH) load(ids.slice(i, i + BATCH), false);
  }, [rowKey, listKey, epoch, due, load]);

  const of = useCallback((id: string) => view.get(`${mode}|${id}`) ?? PENDING, [view, mode]);
  const retry = useCallback((id: string) => {
    setView(prev => new Map(prev).set(`${mode}|${id}`, PENDING));
    load([id], true);
  }, [mode, load]);
  const refresh = useCallback(() => {
    for (const m of metaRef.current.values()) m.ok = false;
    setEpoch(e => e + 1);
  }, []);
  return { of, retry, refresh };
}
