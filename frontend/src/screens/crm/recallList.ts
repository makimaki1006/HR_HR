// 架電一覧の中の「再架電日が来た」の並び（/app/crm?list=recall）。D195・D200。
// アポ前の取引で、再架電日が来ているものを「まだかけていない」「かけたが、日付が古いまま」に分けて出す。
import { apiGet } from '../../api/client';
import type { CallQueueItem } from '../../generated/CallQueueItem';
import type { CallQueuePartial } from '../../generated/CallQueuePartial';
import type { RecallListResponse } from '../../generated/RecallListResponse';
import type { RecallSummary } from '../../generated/RecallSummary';
import { selectedPipelineIds, selectedStageIds } from './queueModel';
import type { QueueFetch } from './useCallQueue';

export const RECALL_URL = '?list=recall';
/** 折りたたまずに出す日数（サーバと同じ） */
export const RECALL_RECENT_DAYS = 30;

export function recallList(search: string): boolean {
  return new URLSearchParams(search).get('list') === 'recall';
}
/** 30 日より前の再架電日を出しているか */
export function recallOld(search: string): boolean {
  return new URLSearchParams(search).get('old') === '1';
}
/** 「かけたが、日付が古いまま」の分だけを開いているか */
export function recallCalledOnly(search: string): boolean {
  return new URLSearchParams(search).get('part') === 'called';
}
/** 30 日以内と、それより前の切り替えの URL。担当は残す。`called` はかけた分だけを開く */
export function recallUrl(old: boolean, owner: string, called = false): string {
  const p = new URLSearchParams({ list: 'recall' });
  if (old) p.set('old', '1');
  if (owner) p.set('owner', owner);
  if (called) p.set('part', 'called');
  return `?${p.toString()}`;
}

export function recallNote(old: boolean): string {
  const range = old ? `再架電日が${String(RECALL_RECENT_DAYS)}日より前` : `再架電日が今日から${String(RECALL_RECENT_DAYS)}日前まで`;
  return `リクロジ受注管理_アポ前で、${range}の取引を、再架電日の新しい順に出しています。再架電日の当日以降に電話した記録（取引の架電日・最終架電日・最終コンタクトと、担当者への発信）がある取引は、「かけたが、日付が古いまま」として下に回しています。架電禁止・ブロック・架電禁止先の印の取引は出しません。`;
}
export const RECALL_EMPTY = '再架電日が来た取引はありません';

/** 一覧の部品をそのまま使えるように、架電一覧の応答の形に直す。`calledOnly` はかけた分の先頭から読む */
export function recallFetch(old: boolean, calledOnly = false): QueueFetch {
  return async (filters, cursor, signal, fresh = false) => {
    const q = new URLSearchParams();
    if (old) q.set('old', '1');
    if (filters.owner) q.set('owner', filters.owner);
    const at = cursor ?? (calledOnly ? '0:called' : null);
    if (at !== null) {
      const [after = '0', mark] = at.split(':');
      q.set('after', after);
      if (mark) q.set('mark', mark);
    }
    if (fresh) q.set('fresh', '1');
    const r = await apiGet<RecallListResponse>(`/api/crm/call-queue/recall?${q.toString()}`, { signal, timeoutMs: 35_000 });
    if (!r.ok) return r;
    const d = r.data;
    return {
      ok: true,
      data: {
        items: d.items,
        next_cursor: d.next_after === null ? null : `${String(d.next_after)}:${d.next_mark ?? 'fresh'}`,
        // 2 つに分けたあとの件数は数えていない
        total: null,
        truncated: false,
        partial: d.partial,
        scope: {
          pipeline: selectedPipelineIds(filters).join(','), owner: filters.owner === '' ? d.owner : filters.owner, role: 'bpo', teams: [],
          stages: filters.stages.length > 0 ? filters.stages : selectedStageIds(filters),
          due: filters.due, sort: filters.sort, q: null, limit: 25, next_from: null, next_to: null, last_from: null, last_to: null,
        },
        generated_at: d.generated_at,
      },
    };
  };
}

export function recallSummaryOf(p: CallQueuePartial | null): RecallSummary | undefined {
  return p?.recall;
}

/** 続きのページの件数を足す。30 日より前の件数は 1 ページ目の値を残す */
export function addRecall(a: RecallSummary | undefined, b: RecallSummary | undefined): RecallSummary | undefined {
  if (!a || !b) return b ?? a;
  return {
    called: a.called + b.called,
    unverified: a.unverified + b.unverified,
    no_phone: a.no_phone + b.no_phone,
    stopped: a.stopped + b.stopped,
    older: a.older ?? b.older,
    daily_limit: a.daily_limit ?? b.daily_limit,
  };
}

export function recallNotes(s: RecallSummary | undefined): string[] {
  if (!s) return [];
  const notes: string[] = [];
  if (s.unverified > 0) notes.push(`担当者への電話を読めなかったため、かけたかを確かめられていない取引が ${String(s.unverified)} 件あります（まだかけていない分と一緒に出しています）`);
  if (s.stopped > 0) notes.push(`架電禁止・ブロック・架電禁止先の印の取引 ${String(s.stopped)} 件を除きました`);
  return notes;
}

/** 行の区切り: まだかけていない分（確かめられていない分を含む）と、かけた分 */
export function recallSection(item: CallQueueItem): 'open' | 'called' | null {
  if (!item.recall) return null;
  return item.recall.status === 'called' ? 'called' : 'open';
}
/** i 番目の行の前に出す区切り (前の行と区切りが変わるとき。`limit` があれば、今日の分が終わる所にも出す。D247) */
export function recallHeadAt(items: readonly CallQueueItem[], i: number, limit: number | null = null): 'open' | 'rest' | 'called' | null {
  const cur = items[i];
  if (!cur) return null;
  // まだかけていない分は先頭にまとまっているので、i 番目がそのまま何件目か
  if (limit !== null && i === limit && recallSection(cur) === 'open') return 'rest';
  const now = recallSection(cur);
  const prev = i > 0 ? items[i - 1] : undefined;
  return now !== null && (prev === undefined || recallSection(prev) !== now) ? now : null;
}
export const RECALL_SECTION_LABELS = {
  open: 'まだかけていない',
  rest: '今日の分はここまで。この下は残りの分',
  called: 'かけたが、日付が古いまま（次の日付を入れ直す）',
} as const;
