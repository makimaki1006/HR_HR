// 架電一覧の中の「再契約の先」の一覧（/app/crm?list=winback）。
// 解約から決まった日数がたった取引を出すだけで、取引のステージも担当も変えない。
import { apiGet } from '../../api/client';
import type { CallQueuePartial } from '../../generated/CallQueuePartial';
import type { WinbackListResponse } from '../../generated/WinbackListResponse';
import type { WinbackSummary } from '../../generated/WinbackSummary';
import { selectedPipelineIds, selectedStageIds } from './queueModel';
import type { QueueFetch } from './useCallQueue';

export const WINBACK_URL = '?list=winback';
/** 一覧の説明。日数は応答の値を出す（読めるまでは書かない） */
export function winbackNote(days: number | null): string {
  return `${days === null ? '解約から決まった日数' : `解約から${String(days)}日`}がたった取引を、契約の満了日の新しい順に出しています。架電禁止・ブロックの取引がある会社、契約が続いている会社、解約のあとに新しい取引ができた会社は出しません。解約のあとに電話した会社は、一覧の下に回しています。取引のステージと担当は変わりません。`;
}
export const WINBACK_UNREAD_EMPTY = '確かめられなかった取引があります。読み直してください';
export const WINBACK_RESULT_NOTE = '再契約の先の一覧では、取引のステージと担当を変えないため、架電結果の入力欄はありません。話した内容は HubSpot の取引にメモで残してください。';

export function winbackList(search: string): boolean {
  return new URLSearchParams(search).get('list') === 'winback';
}

/** 一覧の部品をそのまま使えるように、架電一覧の応答の形に直す。絞り込みは無いので、条件は画面のものを返す */
export const winbackFetch: QueueFetch = async (filters, cursor, signal, fresh = false) => {
  const q = new URLSearchParams();
  if (cursor !== null) {
    const [after = '0', mark] = cursor.split(':');
    q.set('after', after);
    if (mark) q.set('mark', mark);
  }
  if (fresh) q.set('fresh', '1');
  const r = await apiGet<WinbackListResponse>(`/api/crm/call-queue/winback?${q.toString()}`, { signal, timeoutMs: 35_000 });
  if (!r.ok) return r;
  const d = r.data;
  return {
    ok: true,
    data: {
      items: d.items,
      next_cursor: d.next_after === null ? null : `${String(d.next_after)}:${d.next_mark ?? 'fresh'}`,
      // 外したあとの全体の件数は数えていない
      total: null,
      truncated: false,
      partial: {
        ...d.partial,
        excluded: { ...d.partial.excluded, no_phone: d.partial.winback?.no_phone ?? 0 },
      },
      scope: {
        pipeline: selectedPipelineIds(filters).join(','), owner: filters.owner === '' ? 'all' : filters.owner, role: 'admin', teams: [],
        stages: filters.stages.length > 0 ? filters.stages : selectedStageIds(filters),
        due: filters.due, sort: filters.sort, q: null, limit: 25, next_from: null, next_to: null, last_from: null, last_to: null,
      },
      generated_at: d.generated_at,
    },
  };
};

/** 続きのページの件数を足す */
export function addWinback(a: WinbackSummary | undefined, b: WinbackSummary | undefined): WinbackSummary | undefined {
  if (!a || !b) return b ?? a;
  return {
    days: b.days,
    blocked: a.blocked + b.blocked,
    contracted: a.contracted + b.contracted,
    newer_deal: a.newer_deal + b.newer_deal,
    unread: a.unread + b.unread,
    no_phone: a.no_phone + b.no_phone,
    called: a.called + b.called,
  };
}

/** 一覧から外した件数の文。理由ごとに分ける */
export function winbackExcludedNotes(p: CallQueuePartial | null): string[] {
  const w = p?.winback;
  if (!w) return [];
  const reasons: [number, string][] = [
    [w.blocked, '同じ会社に架電禁止・ブロックの取引があるため'],
    [w.contracted, '同じ会社の契約が続いているため'],
    [w.newer_deal, '解約のあとに同じ会社の取引ができたため'],
    [w.unread, '同じ会社の取引を確かめられなかったため'],
  ];
  const notes = reasons.filter(([n]) => n > 0).map(([n, why]) => `${why} ${String(n)} 件を除きました`);
  if (w.called > 0) notes.push(`解約のあとに電話した会社の ${String(w.called)} 件を、一覧の下に回しました`);
  return notes;
}
