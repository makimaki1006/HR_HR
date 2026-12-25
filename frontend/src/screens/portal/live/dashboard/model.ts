// 採用のダッシュボードの集計（画面の部品から切り離した純粋な関数）。
// 顧客が見られる項目（PortalSheetRows）だけから数える。見出しの名前で「応募日」「状況」などの列を探し、
// 状況の書き方はシートごとにばらつくので、言い換えの表（シート同期の aliases.json と同じ中身）で段階に読み替える。
import type { PortalColumn } from '../../../../generated/PortalColumn';
import type { PortalSheetRows } from '../../../../generated/PortalSheetRows';

// ---- 日付（通し番号 = 1970-01-01 からの日数） ----

export const dayNum = (y: number, m: number, d: number): number => Math.floor(Date.UTC(y, m - 1, d) / 86400000);

export function todayNum(now: Date = new Date()): number {
  // 日本時間の今日
  const jst = new Date(now.getTime() + 9 * 3600000);
  return dayNum(jst.getUTCFullYear(), jst.getUTCMonth() + 1, jst.getUTCDate());
}

const validDay = (y: number, m: number, d: number): number | null => {
  if (y < 2000 || y > 2100 || m < 1 || m > 12 || d < 1 || d > 31) return null;
  const n = dayNum(y, m, d);
  return new Date(n * 86400000).getUTCMonth() + 1 === m ? n : null;
};

/** 日付の文字を通し番号にする。年の無い日付（「12/3」）は、ref より 1 か月以上先になるなら前の年とみなす */
export function parseDay(raw: string | undefined, ref: number): number | null {
  const t = (raw ?? '').normalize('NFKC').trim();
  if (t === '') return null;
  const full = /^(\d{4})\s*[年/.-]\s*(\d{1,2})\s*[月/.-]\s*(\d{1,2})/.exec(t);
  if (full) return validDay(Number(full[1]), Number(full[2]), Number(full[3]));
  const short = /^(\d{1,2})\s*[月/]\s*(\d{1,2})(?!\d)/.exec(t);
  if (!short) return null;
  const y = new Date(ref * 86400000).getUTCFullYear();
  const a = validDay(y, Number(short[1]), Number(short[2]));
  if (a === null) return null;
  return a > ref + 31 ? validDay(y - 1, Number(short[1]), Number(short[2])) : a;
}

// ---- 列を探す ----

const norm = (s: string): string => s.normalize('NFKC').replace(/\s+/g, '').toLowerCase();

const HEADERS = {
  received: ['応募受付日', '応募日', '受付日', '応募日時', '応募受付日時', '応募発生日'],
  status: ['ステータス', 'ステイタス', '選考状況', '選考ステータス', '進捗', '状況', '状態'],
  interview: ['一次面接', '1次面接', '一次面接日', '1次面接日', '一次面接日時', '1次面接日時', '面接日', '面接日時', '面接予定日', '面接'],
  join: ['入社', '入社日', '入社予定日'],
  media: ['応募発生媒体', '応募媒体', '媒体', '応募経路', '経路', '流入元'],
  job: ['応募職種', '職種', '募集職種', '応募求人', '求人名'],
} as const;
export type Role = keyof typeof HEADERS;

/** 役割ごとの列の位置。同じ名前が無ければ、名前を含む列（例: 「応募日（媒体）」）を探す */
export function findColumns(columns: PortalColumn[]): Partial<Record<Role, number>> {
  const names = columns.map((c) => norm(c.label));
  const out: Partial<Record<Role, number>> = {};
  const used = new Set<number>();
  for (const role of Object.keys(HEADERS) as Role[]) {
    const aliases = HEADERS[role].map(norm);
    const ok = (i: number) => !used.has(i) && (role !== 'status' || columns[i]?.kind === 'choice' || columns[i]?.kind === 'text');
    let at = aliases.map((a) => names.findIndex((n, i) => n === a && ok(i))).find((i) => i >= 0);
    if (at === undefined && role !== 'media' && role !== 'job') {
      at = names.findIndex((n, i) => ok(i) && aliases.some((a) => a.length >= 2 && n.includes(a)));
      if (at < 0) at = undefined;
    }
    if (at !== undefined) { out[role] = at; used.add(at); }
  }
  return out;
}

// ---- 状況 → 段階 ----

export type Stage =
  | 'waiting_contact' | 'contacted' | 'selecting' | 'interview_fixed' | 'interviewed' | 'waiting_acceptance' | 'hired'
  | 'rejected' | 'doc_rejected' | 'interview_rejected' | 'declined' | 'interview_declined' | 'declined_after_interview'
  | 'offer_declined' | 'no_response' | 'out_of_persona';

const EXACT: Record<string, Stage> = {
  連絡済: 'contacted', 連絡済み: 'contacted', 応募者連絡待ち: 'waiting_contact', 連絡待ち: 'waiting_contact', 未連絡: 'waiting_contact', 未対応: 'waiting_contact',
  選考中: 'selecting', 書類選考中: 'selecting', 書類確認中: 'selecting', 履歴書待ち: 'selecting', 書類送付待ち: 'selecting', 書類依頼中: 'selecting', 書類回収中: 'selecting',
  面接調整中: 'contacted', 日程調整中: 'contacted', 面接日時調整中: 'contacted', 面接日程調整中: 'contacted',
  面接日時確定: 'interview_fixed', 面接日確定: 'interview_fixed', 面接確定: 'interview_fixed', 面接設定: 'interview_fixed', 面接設定済: 'interview_fixed', 面接設定済み: 'interview_fixed', 説明会予約: 'interview_fixed', 面接日程確定: 'interview_fixed',
  面接済: 'interviewed', 面接済み: 'interviewed',
  採用承諾待ち: 'waiting_acceptance', 内定承諾待ち: 'waiting_acceptance', 入社日調整中: 'waiting_acceptance', 内定: 'waiting_acceptance', 内定出し: 'waiting_acceptance',
  採用: 'hired', 採用決定: 'hired', 入社: 'hired', 入社済: 'hired', 入社済み: 'hired', 内定承諾: 'hired', 内定承諾済: 'hired', 内定承諾済み: 'hired', 採用確定: 'hired', 採用承諾: 'hired',
  不採用: 'rejected', 不合格: 'rejected', お見送り: 'rejected', 見送り: 'rejected',
  書類不採用: 'doc_rejected', 書類選考落ち: 'doc_rejected', 書類不合格: 'doc_rejected',
  面接不採用: 'interview_rejected', 面接不合格: 'interview_rejected',
  辞退: 'declined', 選考辞退: 'declined', 面接辞退: 'interview_declined', 面接前辞退: 'interview_declined', 面接後辞退: 'declined_after_interview', 内定辞退: 'offer_declined',
  面接非来社: 'interview_declined', 面接不参加: 'interview_declined', 無断欠席: 'interview_declined', 面接欠席: 'interview_declined', 面接来ない: 'interview_declined',
  音信不通: 'no_response', 不通: 'no_response', 返信なし: 'no_response', 返信なしクローズ: 'no_response', 連絡つかず: 'no_response', 返信無し: 'no_response', 連絡取れず: 'no_response',
  ペルソナ外: 'out_of_persona', 対象外: 'out_of_persona',
};
const CONTAINS: [string, Stage][] = [
  ['内定辞退', 'offer_declined'], ['面接後辞退', 'declined_after_interview'], ['面接前辞退', 'interview_declined'], ['面接辞退', 'interview_declined'],
  ['非来社', 'interview_declined'], ['辞退', 'declined'], ['書類不採用', 'doc_rejected'], ['書類不合格', 'doc_rejected'], ['面接不採用', 'interview_rejected'],
  ['不採用', 'rejected'], ['不合格', 'rejected'], ['見送り', 'rejected'], ['音信不通', 'no_response'], ['返信なし', 'no_response'], ['返信無し', 'no_response'],
  ['連絡取れず', 'no_response'], ['ペルソナ外', 'out_of_persona'], ['面接設定', 'interview_fixed'],
];

export function stageOf(status: string): Stage | null {
  const t = norm(status);
  if (t === '') return null;
  const exact = Object.entries(EXACT).find(([k]) => norm(k) === t);
  if (exact) return exact[1];
  return CONTAINS.find(([part]) => t.includes(norm(part)))?.[1] ?? null;
}

/** どこまで進んだか。0 応募 / 1 連絡がついた / 2 面接設定 / 3 面接実施 / 4 内定 / 5 採用 */
const REACH: Record<Stage, number> = {
  waiting_contact: 0, no_response: 0, out_of_persona: 0, contacted: 1, selecting: 1, doc_rejected: 1, declined: 1,
  interview_fixed: 2, interview_declined: 2, interviewed: 3, interview_rejected: 3, declined_after_interview: 3, rejected: 1,
  waiting_acceptance: 4, offer_declined: 4, hired: 5,
};
/** 選考が終わった（これ以上進まない）段階 */
const CLOSED = new Set<Stage>(['hired', 'rejected', 'doc_rejected', 'interview_rejected', 'declined', 'interview_declined', 'declined_after_interview', 'offer_declined', 'no_response', 'out_of_persona']);

// ---- 1 人ごとの読み取り ----

export interface Person {
  /** どのシートの人か（登録の番号） */
  sheet: string;
  row: number;
  received: number | null;
  status: string;
  stage: Stage | null;
  /** 0〜5（REACH） */
  reach: number;
  closed: boolean;
  interview: number | null;
  join: number | null;
  media: string;
  job: string;
}

export function readPeople(data: PortalSheetRows, today: number): { people: Person[]; cols: Partial<Record<Role, number>> } {
  const cols = findColumns(data.columns);
  const cell = (cells: string[], r: Role): string => (cols[r] === undefined ? '' : (cells[cols[r]] ?? '').trim());
  const people = data.applicants.map((a) => {
    const received = parseDay(cell(a.cells, 'received'), today);
    const ref = received ?? today;
    const status = cell(a.cells, 'status');
    const stage = stageOf(status);
    const interview = parseDay(cell(a.cells, 'interview'), ref);
    const join = parseDay(cell(a.cells, 'join'), ref);
    let reach = stage ? REACH[stage] : 0;
    // 状況だけでは進み具合が分からない書き方（不採用・辞退）は、日付の列で補う
    const out = stage === 'rejected' || stage === 'declined' || stage === 'offer_declined' || stage === 'interview_declined' || stage === 'declined_after_interview';
    if (interview !== null) reach = Math.max(reach, interview <= today && stage !== 'interview_declined' ? 3 : 2);
    if (join !== null && !out) reach = 5;
    return {
      sheet: data.sheet.id, row: a.row, received, status, stage, reach,
      closed: (stage !== null && CLOSED.has(stage)) || reach === 5,
      interview, join, media: cell(a.cells, 'media'), job: cell(a.cells, 'job'),
    };
  });
  return { people, cols };
}

// ---- 期間と集計 ----

export type PeriodKey = 'this_month' | 'last_month' | '3_months' | '12_months' | 'all';
export const PERIODS: { key: PeriodKey; label: string }[] = [
  { key: 'this_month', label: '今月' },
  { key: 'last_month', label: '先月' },
  { key: '3_months', label: '直近 3 か月' },
  { key: '12_months', label: '直近 1 年' },
  { key: 'all', label: 'すべて' },
];

export interface Range { from: number; to: number }

const ymOf = (n: number): { y: number; m: number } => { const d = new Date(n * 86400000); return { y: d.getUTCFullYear(), m: d.getUTCMonth() + 1 }; };
const monthStart = (y: number, m: number): number => dayNum(y, m, 1);
const addMonths = (y: number, m: number, k: number): { y: number; m: number } => { const t = y * 12 + (m - 1) + k; return { y: Math.floor(t / 12), m: (t % 12) + 1 }; };

/** 期間と、比べる前の期間（同じ長さ）。「すべて」は比べない */
export function rangeOf(key: PeriodKey, today: number): { cur: Range | null; prev: Range | null } {
  const { y, m } = ymOf(today);
  const months = (start: { y: number; m: number }, count: number): Range => {
    const end = addMonths(start.y, start.m, count);
    return { from: monthStart(start.y, start.m), to: monthStart(end.y, end.m) - 1 };
  };
  switch (key) {
    case 'this_month': return { cur: { from: monthStart(y, m), to: today }, prev: (() => { const p = addMonths(y, m, -1); const r = months(p, 1); return { from: r.from, to: Math.min(r.to, r.from + (today - monthStart(y, m))) }; })() };
    case 'last_month': return { cur: months(addMonths(y, m, -1), 1), prev: months(addMonths(y, m, -2), 1) };
    case '3_months': return { cur: months(addMonths(y, m, -2), 3), prev: months(addMonths(y, m, -5), 3) };
    case '12_months': return { cur: months(addMonths(y, m, -11), 12), prev: months(addMonths(y, m, -23), 12) };
    default: return { cur: null, prev: null };
  }
}

export interface Funnel {
  applied: number;
  contacted: number;
  interviewSet: number;
  interviewed: number;
  offered: number;
  hired: number;
}

export function funnel(people: Person[], range: Range | null): Funnel {
  const inRange = range === null ? people : people.filter((p) => p.received !== null && p.received >= range.from && p.received <= range.to);
  const at = (n: number) => inRange.filter((p) => p.reach >= n).length;
  return { applied: inRange.length, contacted: at(1), interviewSet: at(2), interviewed: at(3), offered: at(4), hired: at(5) };
}

export interface MonthPoint { label: string; applied: number; interviewed: number; hired: number }

/** 応募日の月ごと（直近 n か月、古い順） */
export function monthly(people: Person[], today: number, n = 12): MonthPoint[] {
  const { y, m } = ymOf(today);
  return Array.from({ length: n }, (_, i) => {
    const t = addMonths(y, m, i - (n - 1));
    const r = { from: monthStart(t.y, t.m), to: monthStart(addMonths(t.y, t.m, 1).y, addMonths(t.y, t.m, 1).m) - 1 };
    const f = funnel(people, r);
    return { label: `${String(t.m)}月`, applied: f.applied, interviewed: f.interviewed, hired: f.hired };
  });
}

export interface Breakdown { key: string; applied: number; interviewed: number; hired: number }

/** 媒体・職種ごと（応募の多い順、空は「（記載なし）」） */
export function breakdown(people: Person[], range: Range | null, by: 'media' | 'job', limit = 8): Breakdown[] {
  const inRange = range === null ? people : people.filter((p) => p.received !== null && p.received >= range.from && p.received <= range.to);
  const map = new Map<string, Breakdown>();
  for (const p of inRange) {
    const first = (p[by].split(/\r?\n/)[0] ?? '').trim();
    const key = first === '' ? '（記載なし）' : first;
    const b = map.get(key) ?? { key, applied: 0, interviewed: 0, hired: 0 };
    b.applied += 1;
    if (p.reach >= 3) b.interviewed += 1;
    if (p.reach >= 5) b.hired += 1;
    map.set(key, b);
  }
  return [...map.values()].sort((a, b) => b.applied - a.applied || a.key.localeCompare(b.key, 'ja')).slice(0, limit);
}

export interface Now {
  /** 選考が終わっていない人 */
  inProgress: number;
  /** 連絡待ち・未対応 */
  waiting: number;
  /** これから 7 日の面接 */
  upcoming: number;
  /** 内定・承諾待ち */
  offers: number;
}

/** いまの状況で数える範囲（応募日がこの日数以内）。古い応募で状況が更新されないまま残った人を数えないため */
export const CURRENT_DAYS = 90;

export function current(people: Person[], today: number): Now {
  const recent = people.filter((p) => p.received === null || p.received >= today - CURRENT_DAYS);
  const open = recent.filter((p) => !p.closed);
  return {
    inProgress: open.length,
    waiting: open.filter((p) => p.stage === 'waiting_contact').length,
    upcoming: recent.filter((p) => p.interview !== null && p.interview >= today && p.interview <= today + 6 && p.stage !== 'interview_declined' && !p.closed).length,
    offers: open.filter((p) => p.stage === 'waiting_acceptance').length,
  };
}

/** 割合（分母 0 は null） */
export const pct = (num: number, den: number): number | null => (den === 0 ? null : Math.round((num / den) * 1000) / 10);

/** 列の見つかり方（どれか 1 枚でも見つかれば、その数え方を使う） */
export interface Found {
  received: boolean;
  status: boolean;
  media: boolean;
  job: boolean;
}

/** 複数のシートをまとめて読む。シートごとに見出しが違ってよい */
export function readAll(list: PortalSheetRows[], today: number): { people: Person[]; found: Found } {
  const people: Person[] = [];
  const found: Found = { received: false, status: false, media: false, job: false };
  for (const data of list) {
    const r = readPeople(data, today);
    people.push(...r.people);
    found.received ||= r.cols.received !== undefined;
    found.status ||= r.cols.status !== undefined;
    found.media ||= r.cols.media !== undefined;
    found.job ||= r.cols.job !== undefined;
  }
  return { people, found };
}
