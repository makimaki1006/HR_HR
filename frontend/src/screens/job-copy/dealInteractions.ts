import { apiGet } from '../../api/client';

/** 案件の詳細（コンサルKPIの「案件の詳細」と同じ元）から読む、顧客とのやり取り 1 件。 */
export interface DealInteraction {
  date: string;
  /** 開始時刻（HH:MM）。分からなければ null。 */
  time: string | null;
  kind: 'call' | 'email' | 'mtg';
  /** 一覧に出す 1 行。 */
  text: string;
  /** 契約期間の外の日（別の契約の期間の出来事）。 */
  outside: boolean;
}

export interface DealInteractionData {
  /** 契約開始・満了（YYYY-MM-DD）。分からなければ null。 */
  contract: { start: string | null; end: string | null };
  items: DealInteraction[];
}

interface RawEvent { kind?: string; date?: string; time?: string | null; subject?: string; todo?: string; period?: string | null }
interface RawDetail { deal?: { start?: string; expiration?: string }; events?: RawEvent[] }

const DETAIL_TIMEOUT_MS = 30_000;
const day = (value: unknown): string | null => typeof value === 'string' && /^\d{4}-\d{2}-\d{2}/.test(value) ? value.slice(0, 10) : null;

export const INTERACTION_LABEL: Record<DealInteraction['kind'], string> = { call: '電話', email: 'メール', mtg: 'MTG' };

export function interactionsFromDetail(detail: RawDetail | undefined): DealInteractionData {
  const contract = { start: day(detail?.deal?.start), end: day(detail?.deal?.expiration) };
  const events = Array.isArray(detail?.events) ? detail.events : [];
  const items = events.flatMap((event): DealInteraction[] => {
    const date = day(event.date);
    if (!date) return [];
    const base = { date, time: typeof event.time === 'string' && event.time ? event.time : null, outside: !!event.period };
    if (event.kind === 'call') return [{ ...base, kind: 'call', text: '電話' }];
    if (event.kind === 'email') return [{ ...base, kind: 'email', text: event.subject?.trim() ?? '件名なし' }];
    if (event.kind === 'mtg' || event.kind === 'zoom_mtg' || event.kind === 'mail_mtg') return [{ ...base, kind: 'mtg', text: event.todo?.trim() ? `MTG（やること：${event.todo.trim().split('\n')[0] ?? ''}）` : 'MTG' }];
    return [];
  });
  return { contract, items };
}

/** 案件ひとつのやり取りと契約期間を 1 回だけ読む。読めなければ null。 */
export async function loadDealInteractions(dealId: string, signal: AbortSignal): Promise<DealInteractionData | null> {
  const result = await apiGet<RawDetail>(`/api/consulting/deal-detail?deal_id=${encodeURIComponent(dealId)}`, { signal, timeoutMs: DETAIL_TIMEOUT_MS });
  if (signal.aborted || !result.ok) return null;
  return interactionsFromDetail(result.data);
}
