import { apiGet } from '../../api/client';
import { hiddenPromises } from '../../shared/hiddenPromises';

/** 案件の詳細（コンサルKPIの「案件の詳細」と同じ元）から読む、顧客とのやり取り 1 件。 */
export interface DealInteraction {
  date: string;
  /** 開始時刻（HH:MM）。分からなければ null。 */
  time: string | null;
  kind: 'call' | 'email' | 'mtg';
  /** 元の記録（「種類.番号」。1 電話・2 メール・3 MTG）。「過去の連絡」の同じ行と照らすのに使う。推定の MTG などは null。 */
  sourceId: string | null;
  /** ほかの案件の記録として「過去の連絡」に入っている（この案件の出来事には出さない）。 */
  elsewhere: boolean;
  /** 一覧に出す 1 行（札の言葉と重ねない。空のこともある）。 */
  text: string;
  /** 契約期間の外の日（別の契約の期間の出来事）。 */
  outside: boolean;
  /** 要約の欄（コンサルKPI v2 と同じ元：電話は AI 要約・次にやること・顧客の懸念、MTG は録画から抽出した項目）。本文は持たない。 */
  details: { label: string; text: string }[];
  /** 要約が AI によるもの（誤りを含むことがある）。 */
  ai: boolean;
  /** 要約を作れなかった電話の文字起こし全文（電話番号などは伏せてある）。無ければ null。 */
  transcript: string | null;
  /** 全文があるが、この人には届かないときの一言（担当と管理者だけが読める）。無ければ省く。 */
  transcriptNote?: string | null;
  /** グラフの下に出す 1 行（要約の 1 文目など、短く）。 */
  line: string;
}

export interface DealInteractionData {
  /** 契約開始・満了（YYYY-MM-DD）。分からなければ null。 */
  contract: { start: string | null; end: string | null };
  items: DealInteraction[];
  /** ほかの案件の記録かどうかを確かめられた。false のとき、items にはほかの案件の記録も混ざりうる。 */
  elsewhereKnown: boolean;
}

interface RawEvent { kind?: string; call_id?: string | null; mail_id?: string | null; recording_id?: string | null; date?: string; time?: string | null; subject?: string | null; subject_hidden?: boolean; todo?: string | null; concern?: string | null; positive?: string | null; next?: string | null; risk?: string | null; risk_reason?: string | null; extracted?: boolean; text_hidden?: boolean; hidden_promises?: number; direction?: string | null; period?: string | null; duration_sec?: number | null; same_day_recording?: boolean; summary?: { summary?: string | null; next_action?: string | null; concern?: string | null; transcript?: string | null; transcript_note?: string | null; text_hidden?: boolean; hidden_promises?: number } | null; elsewhere?: boolean; attach?: { in_span?: boolean } }
interface RawDetail { meta?: { found?: boolean; elsewhere?: string }; deal?: { start?: string; expiration?: string }; events?: RawEvent[] }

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
    const base = { elsewhere: event.elsewhere === true, sourceId: event.kind === 'call' && event.call_id ? `1.${event.call_id}` : event.kind === 'email' && event.mail_id ? `2.${event.mail_id}` : event.kind === 'mtg' && event.recording_id ? `3.${event.recording_id}` : null, date, time: typeof event.time === 'string' && event.time ? event.time : null, outside: event.attach?.in_span === false || !!event.period };
    const pairs = (rows: [string, string | null | undefined][]) => rows.flatMap(([label, value]) => { const text = value?.trim(); return text ? [{ label, text }] : []; });
    const firstLine = (text: string | null | undefined, max = 60) => { const one = (text ?? '').trim().split(/\n|。/)[0]?.trim() ?? ''; return one.length > max ? `${one.slice(0, max)}…` : one; };
    if (event.kind === 'call') {
      const length = callLength(event.duration_sec);
      const s = event.summary;
      if (s?.text_hidden === true) return [{ ...base, kind: 'call', text: length, details: [{ label: 'AI 要約', text: hiddenPromises(s.hidden_promises) }], ai: false, transcript: null, line: length }];
      const details = pairs([['AI 要約', s?.summary], ['次にやること', s?.next_action], ['顧客の懸念', s?.concern]]);
      const head = firstLine(s?.summary);
      const transcript = details.length === 0 && s?.transcript?.trim() ? s.transcript.trim() : null;
      const transcriptNote = details.length === 0 && !transcript && s?.transcript_note?.trim() ? s.transcript_note.trim() : null;
      return [{ ...base, kind: 'call', text: length, details, ai: details.length > 0, transcript, transcriptNote, line: [length, head].filter(Boolean).join('・') }];
    }
    if (event.kind === 'email') {
      const trimmed = event.subject?.trim() ?? '';
      const subject = event.subject_hidden === true ? '件名は非表示' : trimmed !== '' ? trimmed : '件名なし';
      const text = event.direction?.trim() ? `${event.direction.trim()}・${subject}` : subject;
      return [{ ...base, kind: 'email', text, details: [], ai: false, transcript: null, line: text }];
    }
    // メール由来の MTG は推定。同じ日に録画があれば同じ MTG を2回出さない。
    if (event.kind === 'mail_mtg') return event.same_day_recording === true ? [] : [{ ...base, kind: 'mtg', text: 'メールからの推定', details: [], ai: false, transcript: null, line: 'メールからの推定' }];
    if (event.kind === 'zoom_mtg') return [{ ...base, kind: 'mtg', text: 'Zoom の開催記録', details: [], ai: false, transcript: null, line: 'Zoom の開催記録' }];
    if (event.kind === 'mtg') {
      const subject = event.subject?.trim() ?? '';
      if (event.extracted !== true) return [{ ...base, kind: 'mtg', text: subject ? `${subject}（約束などはまだ抽出していません）` : '約束などはまだ抽出していません', details: [], ai: false, transcript: null, line: subject !== '' ? subject : '録画あり' }];
      if (event.text_hidden === true) return [{ ...base, kind: 'mtg', text: subject, details: pairs([['約束', hiddenPromises(event.hidden_promises)], ['リスク', event.risk]]), ai: false, transcript: null, line: subject !== '' ? subject : '録画あり' }];
      const details = pairs([['約束', event.todo], ['顧客の懸念', event.concern], ['前向きな点', event.positive], ['リスク', event.risk ? `${event.risk}${event.risk_reason ? `（${event.risk_reason}）` : ''}` : null], ['次回予定', event.next]]);
      return [{ ...base, kind: 'mtg', text: subject, details, ai: true, transcript: null, line: [subject, event.todo ? `約束：${firstLine(event.todo, 40)}` : ''].filter(Boolean).join('・') }];
    }
    return [];
  });
  return { contract, items, elsewhereKnown: detail?.meta?.elsewhere === 'ok' };
}

/** 案件ひとつのやり取りと契約期間を 1 回だけ読む。読めなければ null。 */
export async function loadDealInteractions(dealId: string, signal: AbortSignal): Promise<DealInteractionData | null> {
  const result = await apiGet<RawDetail>(`/api/consulting/deal-detail?deal_id=${encodeURIComponent(dealId)}&contacts=1`, { signal, timeoutMs: DETAIL_TIMEOUT_MS });
  if (signal.aborted || !result.ok) return null;
  // 案件がコンサルKPIの記録にまだ無いときは、読み込みの失敗ではなく「記録なし」（出来事 0 件・契約期間は分からない）。
  if (result.data.meta?.found !== true) return { contract: { start: null, end: null }, items: [], elsewhereKnown: true };
  return interactionsFromDetail(result.data);
}
