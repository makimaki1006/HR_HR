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
/** これより古い答えは信用しない。「注意なし」なら、読み直すまで「確かめています」に戻す */
export const STALE_MS = 10 * 60_000;
/** 取引を開いたとき・一覧を読み直したときは、これより古ければ聞き直す（サーバに控えがあれば HubSpot は読まない） */
export const ASK_AGAIN_MS = 60_000;
/** 開いたままの取引の答えが古くなっていないかを見る間隔（見るだけで、古くなければ聞かない） */
const CHECK_AGE_MS = 60_000;
/** 失敗したときに、間をあけてもう一度聞く（サーバは読み取りを続けていることがある） */
const RETRY_MS = [4_000, 15_000];

/**
 * 行・取引に渡す状態。`checking` = 確かめている途中、`failed` = 確かめられていない。
 * `data` はその間も残した前の注意（古くても、注意があったものは消さない。「注意なし」は残さない）
 */
export interface NoticeState { data: CompanyNotice | null; checking: boolean; failed: boolean }
const PENDING: NoticeState = { data: null, checking: true, failed: false };
/** 前の答えのうち、古くなっても残すもの */
const kept = (s: NoticeState | undefined) => (s?.data && s.data.notices.length > 0 ? s.data : null);
/** サーバが「読み取れませんでした」と返すときの文（`company_notice.rs` の UNREAD と同じ） */
export const NOTICE_FAILED = '会社では確かめられていません（読み取れませんでした）';
/**
 * 受け取った答えを状態にする。読めなかった・一部しか読めなかった答えなら、前の注意も残す
 * （架電禁止のある方を元にし、もう片方にだけある文を足す）
 */
function received(data: CompanyNotice, prev: NoticeState | undefined): NoticeState {
  const before = kept(prev);
  const known = before?.notices.filter(x => x !== NOTICE_FAILED) ?? [];
  if (data.read || before === null || known.length === 0) return { data, checking: false, failed: false };
  const now = data.notices.filter(x => x !== NOTICE_FAILED);
  const [base, first, second] = data.blocked && !before.blocked ? [data, now, known] : [before, known, now];
  return { data: { ...base, notices: [...new Set([...first, ...second])] }, checking: false, failed: true };
}
/** await の後に読み直す（型の絞り込みを避ける） */
const isAborted = (s: AbortSignal) => s.aborted;

/** `at`・`seq` は最後に受け取った答えの時刻と、その要求の番号（無ければ 0） */
interface Meta { at: number; seq: number; read: boolean; inflight: number }

export interface CompanyNotices {
  /** 聞いていない取引（架電一覧の外など）も「確かめている途中」として返す */
  of: (id: string) => NoticeState;
  /** もう一度読む（控えを使わない） */
  retry: (id: string) => void;
  /** 保存した後に、持っている答えを全部読み直す（読んでいる途中のものは、終わったらもう一度読む） */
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
  /** 要求の番号。`changed` より前の番号の答えは、保存の前に読み始めたもの */
  const seqRef = useRef({ last: 0, changed: 0 });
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
    const seqs = seqRef.current;
    const key = (id: string) => `${mode}|${id}`;
    const metaOf = (id: string): Meta => meta.get(key(id)) ?? { at: 0, seq: 0, read: false, inflight: 0 };
    const old = new Set<string>();
    for (const id of ids) {
      const m = metaOf(id);
      if (fresh || Date.now() - m.at > STALE_MS) old.add(id);
      meta.set(key(id), { ...m, inflight: m.inflight + 1 });
    }
    setView(prev => {
      const next = new Map(prev);
      for (const id of old) next.set(key(id), { data: kept(prev.get(key(id))), checking: true, failed: false });
      return next;
    });
    const attempt = async (n: number): Promise<void> => {
      const seq = ++seqs.last;
      const r = await fetchRef.current(ids, fresh, ctl.signal);
      if (isAborted(ctl.signal)) return;
      const wait = RETRY_MS[n];
      if (!r.ok && wait !== undefined) {
        await new Promise(resolve => { window.setTimeout(resolve, wait); });
        if (!isAborted(ctl.signal)) await attempt(n + 1);
        return;
      }
      const got = new Map(r.ok ? r.data.items.map(x => [x.deal_id, x]) : []);
      const changes = new Map<string, CompanyNotice | null>();
      for (const id of ids) {
        const data = got.get(id);
        const m = metaOf(id);
        const inflight = m.inflight - 1;
        // 後から始めた要求の答えがあれば、そちらを残す。失敗なら、まだ古くない答えを残す
        const keep = m.seq > seq || (!data && m.read && m.seq > seqs.changed && Date.now() - m.at <= STALE_MS);
        if (keep) { meta.set(key(id), { ...m, inflight }); continue; }
        meta.set(key(id), { at: Date.now(), seq, read: data?.read === true, inflight });
        changes.set(id, data ?? null);
      }
      setView(prev => {
        const next = new Map(prev);
        for (const [id, data] of changes) {
          next.set(key(id), data ? received(data, prev.get(key(id))) : { data: kept(prev.get(key(id))), checking: false, failed: true });
        }
        return next;
      });
      // 読んでいる途中に保存した: 保存の前の答えかもしれないので、もう一度読む
      if (seq < seqs.changed) setEpoch(e => e + 1);
    };
    void attempt(0);
  }, [mode]);

  /** 無い・`maxAge` より古い・読めなかった・保存の前に読んだもの */
  const needs = useCallback((id: string, maxAge: number) => {
    const m = metaRef.current.get(`${mode}|${id}`);
    return m === undefined || !m.read || m.seq < seqRef.current.changed || Date.now() - m.at > maxAge;
  }, [mode]);

  useEffect(() => {
    // 一覧の分としてまだ読んでいる途中でも、開いた取引は待たせずに読む
    if (openId !== null && needs(openId, ASK_AGAIN_MS)) load([openId], false);
  }, [openId, epoch, needs, load]);
  // 開いたまま置いた取引: 画面に戻ったときは 1 分、出したままなら 10 分より古ければ聞き直す。隠れている間は聞かない
  useEffect(() => {
    if (openId === null) return undefined;
    const ask = (maxAge: number) => {
      const m = metaRef.current.get(`${mode}|${openId}`);
      if (document.visibilityState === 'hidden' || m === undefined || m.inflight > 0 || Date.now() - m.at <= maxAge) return;
      load([openId], false);
    };
    const back = () => { ask(ASK_AGAIN_MS); };
    const timer = window.setInterval(() => { ask(STALE_MS); }, CHECK_AGE_MS);
    document.addEventListener('visibilitychange', back);
    window.addEventListener('focus', back);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', back);
      window.removeEventListener('focus', back);
    };
  }, [openId, mode, load]);
  const rowKey = rowIds.join(',');
  const seenList = useRef(listKey);
  useEffect(() => {
    const maxAge = seenList.current === listKey ? STALE_MS : ASK_AGAIN_MS;
    seenList.current = listKey;
    const ids = (rowKey === '' ? [] : rowKey.split(','))
      .filter(id => (metaRef.current.get(`${mode}|${id}`)?.inflight ?? 0) === 0 && needs(id, maxAge));
    for (let i = 0; i < ids.length; i += BATCH) load(ids.slice(i, i + BATCH), false);
  }, [rowKey, listKey, mode, epoch, needs, load]);

  const of = useCallback((id: string) => view.get(`${mode}|${id}`) ?? PENDING, [view, mode]);
  const retry = useCallback((id: string) => { load([id], true); }, [load]);
  const refresh = useCallback(() => {
    seqRef.current.changed = ++seqRef.current.last;
    setEpoch(e => e + 1);
  }, []);
  return { of, retry, refresh };
}
