import { apiGet } from '../../api/client';

/** 案件の詳細（コンサルKPIの「案件の詳細」と同じ元）から読む、顧客とのやり取り 1 件。 */
export interface DealInteraction {
  date: string;
  /** 開始時刻（HH:MM）。分からなければ null。 */
  time: string | null;
  kind: 'call' | 'email' | 'mtg';
  /** 一覧に出す 1 行（札の言葉と重ねない。空のこともある）。 */
  text: string;
  /** 契約期間の外の日（別の契約の期間の出来事）。 */
  outside: boolean;
}

export interface DealInteractionData {
  /** 契約開始・満了（YYYY-MM-DD）。分からなければ null。 */
  contract: { start: string | null; end: string | null };
  items: DealInteraction[];
}

interface RawEvent { kind?: string; date?: string; time?: string | null; subject?: string; todo?: string; period?: string | null; duration_sec?: number | null; same_day_recording?: boolean; attach?: { in_span?: boolean } }
interface RawDetail { meta?: { found?: boolean }; deal?: { start?: string; expiration?: string }; events?: RawEvent[] }

/** 案件の詳細はサーバー側で最大45秒待つことがあるので、画面の打ち切りはそれより長くする。 */
const DETAIL_TIMEOUT_MS = 50_000;
export const day = (value: unknown): string | null => typeof value === 'string' && /^\d{4}-\d{2}-\d{2}/.test(value) ? value.slice(0, 10) : null;

export const INTERACTION_LABEL: Record<DealInteraction['kind'], string> = { call: '電話', email: 'メール', mtg: 'MTG' };

function callLength(seconds: number | null | undefined): string {
  if (typeof seconds !== 'number' || seconds <= 0) return '';
  const minutes = Math.floor(seconds / 60);
  return minutes > 0 ? `通話 ${String(minutes)}分${String(seconds % 60)}秒` : `通話 ${String(seconds)}秒`;
}

export function interactionsFromDetail(detail: RawDetail | undefined): DealInteractionData {
  const contract = { start: day(detail?.deal?.start), end: day(detail?.deal?.expiration) };
  const events = Array.isArray(detail?.events) ? detail.events : [];
  const items = events.flatMap((event): DealInteraction[] => {
    const date = day(event.date);
    if (!date) return [];
    const base = { date, time: typeof event.time === 'string' && event.time ? event.time : null, outside: event.attach?.in_span === false || !!event.period };
    if (event.kind === 'call') return [{ ...base, kind: 'call', text: callLength(event.duration_sec) }];
    if (event.kind === 'email') return [{ ...base, kind: 'email', text: event.subject?.trim() ?? '件名なし' }];
    // メール由来の MTG は推定。同じ日に録画があれば同じ MTG を2回出さない。
    if (event.kind === 'mail_mtg') return event.same_day_recording === true ? [] : [{ ...base, kind: 'mtg', text: 'メールからの推定' }];
    if (event.kind === 'mtg' || event.kind === 'zoom_mtg') return [{ ...base, kind: 'mtg', text: event.todo?.trim() ? `やること：${event.todo.trim().split('\n')[0] ?? ''}` : '' }];
    return [];
  });
  return { contract, items };
}

/** 案件ひとつのやり取りと契約期間を 1 回だけ読む。読めなければ null。 */
export async function loadDealInteractions(dealId: string, signal: AbortSignal): Promise<DealInteractionData | null> {
  const result = await apiGet<RawDetail>(`/api/consulting/deal-detail?deal_id=${encodeURIComponent(dealId)}`, { signal, timeoutMs: DETAIL_TIMEOUT_MS });
  if (signal.aborted || !result.ok || result.data.meta?.found !== true) return null;
  return interactionsFromDetail(result.data);
}
