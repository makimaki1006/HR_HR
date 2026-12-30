// 架電一覧の中の「再契約の先」の一覧（/app/crm?list=winback）。
// 解約から決まった日数がたった取引を出すだけで、取引のステージも担当も変えない。
import { apiGet } from '../../api/client';
import type { CallQueuePartial } from '../../generated/CallQueuePartial';
import type { WinbackListResponse } from '../../generated/WinbackListResponse';
import { selectedPipelineIds, selectedStageIds } from './queueModel';
import type { QueueFetch } from './useCallQueue';

export const WINBACK_URL = '?list=winback';
export const WINBACK_NOTE = '解約から90日たった取引を、契約の満了日の新しい順に出しています。架電禁止・ブロックの取引がある会社と、解約のあとに新しい取引ができた会社は出しません。取引のステージと担当は変わりません。';
export const WINBACK_RESULT_NOTE = '再契約の先の一覧では、取引のステージと担当を変えないため、架電結果の入力欄はありません。話した内容は HubSpot の取引にメモで残してください。';

export function winbackList(search: string): boolean {
  return new URLSearchParams(search).get('list') === 'winback';
}

/** 一覧の部品をそのまま使えるように、架電一覧の応答の形に直す。絞り込みは無いので、条件は画面のものを返す */
export const winbackFetch: QueueFetch = async (filters, cursor, signal, fresh = false) => {
  const q = new URLSearchParams();
  if (cursor !== null) q.set('after', cursor);
  if (fresh) q.set('fresh', '1');
  const r = await apiGet<WinbackListResponse>(`/api/crm/call-queue/winback?${q.toString()}`, { signal, timeoutMs: 35_000 });
  if (!r.ok) return r;
  const d = r.data;
  return {
    ok: true,
    data: {
      items: d.items,
      next_cursor: d.next_after === null ? null : String(d.next_after),
      // 外したあとの全体の件数は数えていない
      total: null,
      truncated: false,
      partial: {
        ...d.partial,
        excluded: { no_phone: d.excluded.no_phone, stop_reason: d.excluded.blocked, out_of_scope: d.excluded.newer_deal + d.excluded.unread },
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

/** 一覧から外した件数の文 */
export function winbackExcludedNotes(p: CallQueuePartial | null): string[] {
  if (p === null) return [];
  const n = (v: number): string => String(v);
  const out: string[] = [];
  if (p.excluded.stop_reason > 0) out.push(`同じ会社に架電禁止・ブロックの取引があるため ${n(p.excluded.stop_reason)} 件を除きました`);
  if (p.excluded.out_of_scope > 0) out.push(`解約のあとに同じ会社の取引ができたか、同じ会社の取引を確かめられなかったため ${n(p.excluded.out_of_scope)} 件を除きました`);
  return out;
}
