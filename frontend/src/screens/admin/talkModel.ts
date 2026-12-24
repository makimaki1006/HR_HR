// トークの振り返り: 期間の計算・並べ替え・表示用の整形・架空データ。画面と試験で共有する。
import type { TalkCallDetailResponse } from '../../generated/TalkCallDetailResponse';
import type { TalkCallRow } from '../../generated/TalkCallRow';
import type { TalkCallsResponse } from '../../generated/TalkCallsResponse';
import type { DialBreakdown } from '../../generated/DialBreakdown';
import type { TalkCheckDef } from '../../generated/TalkCheckDef';
import type { TalkItemRate } from '../../generated/TalkItemRate';
import type { TalkApoRanks } from '../../generated/TalkApoRanks';
import type { TalkPersonRow } from '../../generated/TalkPersonRow';
import type { TalkSummaryResponse } from '../../generated/TalkSummaryResponse';
import type { TalkApoResponse } from '../../generated/TalkApoResponse';
import type { BgTaskStatus } from '../../generated/BgTaskStatus';

// ------------------------------------------------------------ 期間 (JST、週は月曜始まり)

const DAY_MS = 86_400_000;
const ymdFmt = new Intl.DateTimeFormat('en-CA', { timeZone: 'Asia/Tokyo', year: 'numeric', month: '2-digit', day: '2-digit' });

/** 日本時間の今日 (YYYY-MM-DD) */
export function jstToday(now: Date = new Date()): string {
  return ymdFmt.format(now);
}

function toUtc(ymd: string): number {
  const [y, m, d] = ymd.split('-').map(Number);
  return Date.UTC(y ?? 1970, (m ?? 1) - 1, d ?? 1);
}

export function addDays(ymd: string, n: number): string {
  return new Date(toUtc(ymd) + n * DAY_MS).toISOString().slice(0, 10);
}

/** その日の週の月曜 */
export function mondayOf(ymd: string): string {
  const dow = new Date(toUtc(ymd)).getUTCDay(); // 0=日
  return addDays(ymd, -((dow + 6) % 7));
}

export type PeriodKey = 'today' | 'yesterday' | 'thisWeek' | 'lastWeek';
export const PERIOD_LABELS: [PeriodKey, string][] = [
  ['today', '今日'],
  ['yesterday', '昨日'],
  ['thisWeek', '今週'],
  ['lastWeek', '先週'],
];

export function periodRange(key: PeriodKey, today: string): { from: string; to: string } {
  switch (key) {
    case 'today':
      return { from: today, to: today };
    case 'yesterday': {
      const y = addDays(today, -1);
      return { from: y, to: y };
    }
    case 'thisWeek':
      return { from: mondayOf(today), to: today };
    case 'lastWeek': {
      const m = addDays(mondayOf(today), -7);
      return { from: m, to: addDays(m, 6) };
    }
  }
}

/** from/to がどの切り替えに当たるか。当たらなければ日付指定 */
export function activePeriod(from: string, to: string, today: string): PeriodKey | 'custom' {
  for (const [k] of PERIOD_LABELS) {
    const r = periodRange(k, today);
    if (r.from === from && r.to === to) return k;
  }
  return 'custom';
}

// ------------------------------------------------------------ 表示用の整形

/** 1 接触あたりの日程切り回数 (小数 1 桁)。値が無ければ「-」 */
export function fmtPerContact(v: number | null): string {
  return v === null ? '-' : v.toFixed(1);
}

/** 発信の内訳の表の行。社内の内線は 0 本なら出さない。割合は発信 (内訳の合計) に占める % を小数 1 桁 (四捨五入) */
export function dialBreakdownRows(b: DialBreakdown): { label: string; count: number; pct: string }[] {
  const rows: [string, number][] = [
    ['つながった', b.connected],
    ['発信に失敗した（相手側の回線・番号の問題など）', b.failed],
    ['こちらで切った', b.cancelled],
    ['モニタリング（他の人の通話を聞いた）', b.monitor],
  ];
  if (b.extension > 0) rows.push(['社内の内線', b.extension]);
  return rows.map(([label, count]) => ({ label, count, pct: b.total === 0 ? '-' : `${(Math.round((count / b.total) * 1000) / 10).toFixed(1)}%` }));
}

export function fmtPct(v: number | null, digits = 0): string {
  return v === null ? '-' : `${v.toFixed(digits)}%`;
}

const dtFmt = new Intl.DateTimeFormat('ja-JP', { timeZone: 'Asia/Tokyo', month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
/** RFC 3339 を日本時間の「10/19 10:12」に */
export function fmtCallTime(rfc3339: string): string {
  const d = new Date(rfc3339);
  if (Number.isNaN(d.getTime())) return rfc3339;
  const p = Object.fromEntries(dtFmt.formatToParts(d).map(x => [x.type, x.value]));
  return `${p.month ?? ''}/${p.day ?? ''} ${p.hour ?? ''}:${p.minute ?? ''}`;
}

/**
 * 判定の裏の処理が起動時の読み取りでやり直している・止まっているときの 1 行。
 * 全部動いていれば (項目が無い・空) null で、画面には何も出さない。
 */
export function workerProblemText(problems: BgTaskStatus[] | undefined): string | null {
  if (problems === undefined || problems.length === 0) return null;
  const worst = [...problems].sort((a, b) => b.failures - a.failures)[0];
  if (worst === undefined) return null;
  const lastOk = worst.last_ok_at === null
    ? 'この起動では、まだ一度も動き始めていません。'
    : `最後に動き始めたのは ${fmtCallTime(worst.last_ok_at)} です。`;
  if (worst.state === 'stuck') {
    const since = worst.failing_since === null ? '' : `${fmtCallTime(worst.failing_since)} から`;
    return `判定の裏の処理が動いていません（${since}データベースを続けて ${String(worst.failures)} 回読めず、10 分おきにやり直しています）。その間、新しい電話の判定は進みません。${lastOk}`;
  }
  const next = worst.next_try_at === null ? '' : `、次は ${fmtCallTime(worst.next_try_at)} ごろ`;
  return `判定の裏の処理がデータベースを読めず、やり直しています（${String(worst.failures)} 回失敗${next}）。その間、新しい電話の判定は進みません。${lastOk}`;
}

export function fmtSeconds(sec: number): string {
  const m = Math.floor(sec / 60);
  return m > 0 ? `${String(m)}分${String(sec % 60)}秒` : `${String(sec)}秒`;
}

export const CALL_STATUS_TEXT: Record<string, string> = {
  waiting: '文字起こし待ち',
  unavailable: '取れない',
  failed: '判定できなかった',
};

/** 判定済みでない電話の状態の文。取れない・判定できなかった電話は理由を添える (理由が残っていない行は状態だけ) */
export function callStatusText(c: Pick<TalkCallRow, 'status' | 'reason'>): string {
  const head = CALL_STATUS_TEXT[c.status] ?? c.status;
  return c.reason != null && (c.status === 'unavailable' || c.status === 'failed') ? `${head}（${c.reason}）` : head;
}

export const MARK_TEXT: Record<string, string> = { done: '○', not_done: '×', na: '−' };
export const MARK_LABEL: Record<string, string> = { done: 'できている', not_done: 'できていない', na: '該当なし' };

// ------------------------------------------------------------ ヒアリングの項目 (先方の答えを残す項目)

/** 先方の答えを残す項目か (「できた」= 相応しい答えが得られた) */
export function isHearing(c: Pick<TalkCheckDef, 'answers'>): boolean {
  return c.answers.length > 0;
}

/** ヒアリングの場面ごとの見出しと、割合の分母 */
export const HEARING_STAGES: { stage: string; heading: string; basis: string }[] = [
  { stage: '日程が決まった後', heading: '日程が決まった後に聞くこと', basis: '日程が決まった電話のうち' },
];

/** ヒアリングの項目の割合の分母 (それ以外の項目は null) */
export function hearingBasis(c: Pick<TalkCheckDef, 'answers' | 'stage'>): string | null {
  if (!isHearing(c)) return null;
  return HEARING_STAGES.find(h => h.stage === c.stage)?.basis ?? null;
}

/** 一覧の 1 行で使う短い名前。空なら答えだけで意味が通る */
const HEARING_SHORT: Record<string, string> = {
  aq_timing: '入社',
  aq_job: '職種',
  aq_reason: '理由',
  aq_budget: '予算',
  aq_decider: '',
  aq_attend: '',
};

/** 答えが得られた・得られなかったを短く (詳細用) */
export function hearingResultText(answered: boolean | null): string {
  if (answered === true) return '答えが得られた';
  if (answered === false) return '答えが得られていない';
  return '';
}

export function hearingAskedText(asked: boolean | null): string {
  if (asked === true) return '営業が質問した';
  if (asked === false) return '営業は質問していない';
  return '';
}

/**
 * 電話の一覧で、先方の答えを 1 行にまとめる (例「入社 3か月以内・職種 現場系・予算 具体額・本人が判断者」)。
 * 該当なしの項目は出さない。答えが得られなかった項目は「予算 得られず（未定）」のように書く。
 */
export function hearingLine(checks: TalkCheckDef[], items: { id: string; status: string; answer: string | null }[]): string {
  const parts: string[] = [];
  for (const c of checks) {
    if (!isHearing(c)) continue;
    const m = items.find(i => i.id === c.id);
    if (m === undefined || m.status === 'na') continue;
    const short = HEARING_SHORT[c.id] ?? c.title;
    const label = short === '' ? c.title : short;
    // 「再開月 月が分かった」と重ならないように
    const a = m.answer === '月が分かった' ? '分かった' : m.answer;
    if (m.status === 'done' && a !== null && a !== '不明') {
      parts.push(short === '' ? a : `${short} ${a}`);
    } else {
      parts.push(a !== null && a !== '不明' ? `${label} 得られず（${a}）` : `${label} 得られず`);
    }
  }
  return parts.join('・');
}

/** 数えている途中の日 (YYYY-MM-DD) を「10/06〜10/08、10/10」に。続く日はまとめる */
export function describeDays(days: string[]): string {
  const dayMs = (d: string): number => Date.parse(`${d}T00:00:00Z`);
  const md = (d: string): string => d.slice(5).replace('-', '/');
  const sorted = [...days].sort();
  const groups: string[][] = [];
  for (const d of sorted) {
    const g = groups.at(-1);
    const prev = g?.at(-1);
    if (g !== undefined && prev !== undefined && dayMs(d) - dayMs(prev) === 86_400_000) g.push(d);
    else groups.push([d]);
  }
  return groups.map(g => (g.length === 1 ? md(g[0] ?? '') : `${md(g[0] ?? '')}〜${md(g.at(-1) ?? '')}`)).join('、');
}

// ------------------------------------------------------------ 並べ替え

export type TalkSortKey =
  | { kind: 'rate' } | { kind: 'outbound' } | { kind: 'dials' } | { kind: 'appointments' } | { kind: 'reviewed' }
  | { kind: 'contacts' } | { kind: 'contactRate' } | { kind: 'proposalCalls' } | { kind: 'proposalRate' } | { kind: 'perContact' }
  | { kind: 'item'; id: string };
export interface TalkSort { key: TalkSortKey; dir: 'asc' | 'desc' }

/** できた割合 (%)。当てはまる電話が 0 本なら null */
export function donePct(it: Pick<TalkItemRate, 'not_done' | 'applicable'> | undefined): number | null {
  if (it === undefined || it.applicable <= 0) return null;
  return ((it.applicable - it.not_done) / it.applicable) * 100;
}

function sortValue(p: TalkPersonRow, key: TalkSortKey): number | null {
  switch (key.kind) {
    case 'rate': return p.appointment_rate_pct;
    case 'outbound': return p.outbound;
    case 'dials': return p.dials;
    case 'appointments': return p.appointments;
    case 'reviewed': return p.reviewed;
    case 'contacts': return p.contacts;
    case 'contactRate': return p.contact_rate_pct;
    case 'proposalCalls': return p.date_proposal_calls;
    case 'proposalRate': return p.date_proposal_rate_pct;
    case 'perContact': return p.proposals_per_contact;
    case 'item': return donePct(p.items.find(i => i.id === key.id));
  }
}

// ------------------------------------------------------------ 色の決まり (画面に出ている数字だけで決める)

export type CellState = 'red' | 'none' | 'grey' | 'empty';
export interface CellJudgement { state: CellState; reason: string }
const EPS = 1e-9;
const pt0 = (v: number): string => String(Math.round(v));

/** 項目のセル: 赤 / 色なし / 灰色 */
export function judgeItem(it: TalkItemRate | undefined, rules: TalkSummaryResponse['rules']): CellJudgement {
  const done = donePct(it);
  if (it === undefined || done === null) return { state: 'empty', reason: '当てはまる電話がありません。' };
  const doneN = it.applicable - it.not_done;
  const head = `できた ${String(doneN)}/${String(it.applicable)}本（${pt0(done)}%）。`;
  if (it.applicable < rules.item_min_applicable) {
    return { state: 'grey', reason: `当てはまる電話が ${String(it.applicable)} 本で、${String(rules.item_min_applicable)} 本未満なので色を付けていません。` };
  }
  // 赤はできた割合だけで決める (この表の全体とは比べない)。ちょうど基準の値は赤にしない
  if (done < rules.item_done_below_pct - EPS) {
    return { state: 'red', reason: `${head}${String(rules.item_done_below_pct)}% 未満なので赤。` };
  }
  return { state: 'none', reason: `${head}${String(rules.item_done_below_pct)}% 以上。` };
}

/** アポ率のセル。total はこの表の全体の行 */
export function judgeAppointment(p: TalkPersonRow, total: TalkPersonRow, rules: TalkSummaryResponse['rules']): CellJudgement {
  const r = p.appointment_rate_pct;
  if (p.dials === null || r === null) return { state: 'empty', reason: '架電数が分からないのでアポ率を出せません。' };
  if (p.dials < rules.appointment_min_dials) {
    return { state: 'grey', reason: `架電数が ${String(p.dials)} 本で、${String(rules.appointment_min_dials)} 本未満なので色を付けていません。` };
  }
  const base = total.appointment_rate_pct;
  if (base === null) return { state: 'none', reason: 'この表の全体と比べられません。' };
  const limit = base * rules.appointment_rate_ratio;
  if (r < limit - EPS) {
    return { state: 'red', reason: `アポ率 ${r.toFixed(2)}% が、この表の全体 ${base.toFixed(2)}% の${ratioText(rules.appointment_rate_ratio)}（${limit.toFixed(2)}%）未満なので赤。` };
  }
  return { state: 'none', reason: `アポ率 ${r.toFixed(2)}% は、この表の全体 ${base.toFixed(2)}% の${ratioText(rules.appointment_rate_ratio)}以上。` };
}

export function ratioText(ratio: number): string {
  return ratio === 0.5 ? '半分' : `${String(Math.round(ratio * 100))}%`;
}

/** 値の無い行は向きによらず最後に置く */
export function sortPeople(people: TalkPersonRow[], sort: TalkSort | null): TalkPersonRow[] {
  if (sort === null) return people;
  const sign = sort.dir === 'asc' ? 1 : -1;
  return [...people].sort((a, b) => {
    const x = sortValue(a, sort.key);
    const y = sortValue(b, sort.key);
    if (x === null && y === null) return 0;
    if (x === null) return 1;
    if (y === null) return -1;
    return (x - y) * sign;
  });
}

// ------------------------------------------------------------ 架空データ (mode=fixture と試験)

export const FIXTURE_CHECKS: TalkCheckDef[] = [
  { id: "intro_prev_and_purpose", stage: "入り", title: "前回の時期と用件を言う", rule: "最初に日付を出すまでに、営業が前回の接点の時期（「9月に」「夏頃に」「先日」など）と、その時の用件（「採用の件で」「中途採用の件で」など）の両方を言ったらできた。どちらかが無い、または前回に触れていなければできていない。「改めて中身をお伝えできれば」のような改めた理由は、言っても言わなくてもよい。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "intro_no_job_type", stage: "入り", title: "職種は言わない（直近の接点・募集中と分かっているときは言ってよい）", rule: "最初に日付を出すまでに、営業が職種（「ドライバーさんの」「製造スタッフの」など）を言ったらできていない。ただし、営業が直近の電話（今週・先週など間が空いていない）に触れている、または今出ている募集・求人を見たと言っている（「ドライバーさんの募集を出されていると拝見して」など）ときは、職種を言ってもできたとする。「採用の件で」「改めて中身をお伝えできれば」は職種ではないので問題ない。職種を言わなければできた。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "first_offer_near", stage: "最初の打診", title: "最初の打診は近々の日で出す", rule: "営業が最初に出した日程が、電話の日から1週間以内の具体的な日（「明日」「明後日」「今週金曜」「来週月曜」など）ならできた。「来週あたり」「来月」「年明け」のような週・月だけのぼかした出し方、1週間より先の日、日を出さずに「ご都合のいい日はありますか」と先方に選ばせた打診はできていない。営業が日程を一度も出さなかった場合もできていない。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "first_offer_time", stage: "最初の打診", title: "最初の打診は時刻まで出す", rule: "最初の打診で近々の具体的な日を出したとき、時刻（「15時か16時」「午後1時」「午前10時」など）まで添えたらできた。日だけ（「明日か明後日で」）ならできていない。「午前中」「午後」のような時間帯だけは時刻とみなさない。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "no_demand_question", stage: "最初の打診", title: "日付の前に需要を聞かない", rule: "最初に日付（週・曜日・日）を出すより前に、営業が「今は募集していないですか」「充足していますか」「採用の予定はありますか」など、募集・需要の有無を聞いたら、できていない。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "specific_no_reoffer", stage: "断られた後", title: "「その日は無理」と断られたら、すぐ近い別の日を出す", rule: "先方が出した日・時間だけを断った（「その日は会議」「午前は無理」「今日は外出」など、日や時間を指定した断り）とき、営業がすぐ近い別の日・時間を出したらできた。別の日を出さずに「また改めます」と引いた、または「いつ頃ならよろしいですか」と先方に選ばせただけなら、できていない。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "vague_busy_reoffer", stage: "断られた後", title: "漠然と「忙しい」と言われても、引かずに直近の日を時刻まで出す", rule: "先方が日を指定せず漠然と断った（「忙しい」「立て込んでて」「今月バタバタしてて」）とき、営業が直近の別の日を時刻まで出したらできた。引いた（「また改めます」）、「来週あたり」「落ち着いた頃」とぼかした、日だけで時刻を出さなかった場合はできていない。こちらから2〜3回日時を出しても合わず、そのうえで「ご都合のいい日を言っていただければ合わせます」と先方に決めてもらうのはできたとする。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "nanno_return", stage: "何の件", title: "「何の件ですか」に答えたら、電話を終えるまでに日程に戻る", rule: "先方に「何の件ですか」「どういったサービスですか」「どちら様ですか」「広告屋さんですか」「お金かかるの」など、用件・中身・相手・料金を聞かれたとき、営業が答えたあと、電話を終えるまでに具体的な日（できれば時刻まで）を出したらできた。説明の長さは問わない（中身を聞かれたらしっかり説明してよい）。答えたまま日程を出さずに電話を終えたらできていない。先方に切られて日程を出せなかった場合もできていないとする。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "nanno_content", stage: "何の件", title: "「何の件ですか」に「採用の件で」とだけ返さない", rule: "先方に「何の件ですか」「ご用件は」と用件を聞かれたとき、営業が何の会社で何をしてほしいか（「物流・製造に特化した採用支援のリクロジです」「一度合うか合わないかご判断いただければ」など）まで答えたらできた。「採用の件で」「前回の件で」とだけ返した、または職種だけ（「ドライバーさんの募集の件で」）を返した場合はできていない。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "demand_denied_short", stage: "断られた後", title: "「募集していない」と言われたら短く終える", rule: "先方が需要を否定した(「今は募集していない」「充足している」)後、営業が「本当にないですか」と何度も聞き直したらできていない。次の時期・担当者名を聞いて短く終えたらできた。", baseline_pct: null, baseline_basis: null, answers: [] },
  { id: "aq_timing", stage: "日程が決まった後", title: "入社時期", rule: "質問: 採用した人にいつまでに入社してほしいかを営業が聞いたか。 期間は電話をした日から数える。 相応しい答え: 「3か月以内」「4か月以上」と分かる時期、または「未定」「いい人がいれば」と時期を決めていないことの明言。", baseline_pct: null, baseline_basis: null, answers: ["3か月以内", "4か月以上", "未定", "不明"] },
  { id: "aq_job", stage: "日程が決まった後", title: "募集の職種", rule: "質問: 今回募集している職種を営業が聞いたか。 相応しい答え: 職種の名前。製造・倉庫(軽作業を含む)・ドライバーだけを「現場系」とし、建設・施工管理・介護・営業・事務・技術職などは「それ以外」。", baseline_pct: null, baseline_basis: null, answers: ["現場系", "それ以外", "不明"] },
  { id: "aq_reason", stage: "日程が決まった後", title: "募集の理由", rule: "質問: 今回の募集の理由を営業が聞いたか。 相応しい答え: 欠員・若返り・増員など今の募集の具体的な理由。過去の欠員をすでに補充し、さらに人を足したいなら「増員」。", baseline_pct: null, baseline_basis: null, answers: ["欠員", "若返り", "増員", "その他", "不明"] },
  { id: "aq_budget", stage: "日程が決まった後", title: "予算", rule: "質問: 採用にかける予算を営業が聞いたか。 相応しい答え: 具体的な金額、または「予算は無い」「都度確保する」。営業が示した月額を先方が受け入れた(「出せる」「やれないことはない」など)場合も「具体額」。「分からない」「上と相談」「未定」は相応しい答えではない。", baseline_pct: null, baseline_basis: null, answers: ["具体額", "無い", "都度確保", "未定", "不明"] },
  { id: "aq_decider", stage: "日程が決まった後", title: "判断する人", rule: "質問: 採用を最終的に判断する人が誰かを営業が聞いたか。 相応しい答え: 話している相手が判断する人か、ほかの誰か(社長・本社など)が判断するかが分かる答え。", baseline_pct: null, baseline_basis: null, answers: ["本人が判断者", "本人以外が判断者", "不明"] },
  { id: "aq_attend", stage: "日程が決まった後", title: "判断する人の同席", rule: "質問: 判断する人が商談に同席するかを営業が聞いたか。 相応しい答え: 同席する・しないが分かる答え。「社長と相談する」などから推し量らない。", baseline_pct: null, baseline_basis: null, answers: ["判断者が同席する", "判断者は同席しない", "不明"] },
];

export const FIXTURE_RULES: TalkSummaryResponse['rules'] = {
  item_min_applicable: 5,
  item_done_below_pct: 50,
  appointment_min_dials: 100,
  appointment_rate_ratio: 0.5,
};

const rate = (id: string, nd: number, ap: number, flagged = false): TalkItemRate => ({ id, not_done: nd, applicable: ap, rate_pct: ap === 0 ? null : (nd / ap) * 100, flagged });

// 項目ごとの [できていない本数, 該当した本数] を 花子・二郎・三郎・四郎 の順に
const FIXTURE_COUNTS: Record<string, [number, number][]> = {
  intro_prev_and_purpose: [[6, 38], [10, 40], [5, 30], [2, 9]],
  intro_no_job_type: [[8, 25], [12, 28], [9, 20], [3, 6]],
  first_offer_near: [[20, 40], [36, 45], [10, 30], [5, 10]],
  first_offer_time: [[12, 40], [20, 45], [9, 30], [4, 10]],
  no_demand_question: [[3, 40], [14, 45], [4, 30], [1, 10]],
  specific_no_reoffer: [[1, 9], [4, 10], [1, 8], [1, 2]],
  vague_busy_reoffer: [[6, 9], [7, 10], [3, 8], [2, 2]],
  nanno_return: [[2, 8], [6, 12], [1, 6], [0, 3]],
  nanno_content: [[1, 6], [3, 8], [0, 5], [1, 2]],
  demand_denied_short: [[2, 7], [3, 9], [6, 7], [1, 2]],
  aq_timing: [[1, 5], [1, 2], [0, 4], [1, 1]],
  aq_job: [[0, 5], [0, 2], [1, 4], [0, 1]],
  aq_reason: [[2, 5], [1, 2], [1, 4], [1, 1]],
  aq_budget: [[3, 5], [2, 2], [2, 4], [1, 1]],
  aq_decider: [[1, 5], [1, 2], [0, 4], [0, 1]],
  aq_attend: [[2, 3], [1, 1], [1, 2], [0, 0]],
};

function person(idx: number, id: string, name: string, team: string, dials: number, appts: number, flagged: boolean, reviewed: number, waiting: number, unavailable: number, contact: [number, number, number, number]): TalkPersonRow {
  const outbound = Math.round(dials * 2.3);
  const connectedN = Math.round(outbound * 0.8);
  const cancelled = Math.round(outbound * 0.1);
  const monitor = idx === 1 ? 4 : 0;
  const extension = idx === 0 ? 2 : 0;
  const failed = outbound - connectedN - cancelled - monitor - extension;
  const dial_breakdown: DialBreakdown = { connected: connectedN, failed, cancelled, monitor, extension, total: outbound };
  const [contacts, proposalCalls, proposals, pending] = contact;
  const items = FIXTURE_CHECKS.map(c => {
    const [nd, ap] = FIXTURE_COUNTS[c.id]?.[idx] ?? [0, 0];
    const hit = ap >= FIXTURE_RULES.item_min_applicable && ((ap - nd) / ap) * 100 < FIXTURE_RULES.item_done_below_pct;
    return rate(c.id, nd, ap, hit);
  });
  return { owner_id: id, name, team, outbound, dial_breakdown, dials, appointments: appts, appointment_rate_pct: dials === 0 ? null : (appts / dials) * 100, appointment_rate_flagged: flagged, contacts, contact_rate_pct: (contacts / outbound) * 100, date_proposal_calls: proposalCalls, date_proposal_rate_pct: (proposalCalls / outbound) * 100, proposals_per_contact: contacts === 0 ? null : proposals / contacts, contact_pending: pending, eligible: reviewed + waiting + unavailable + Math.round(reviewed / 2), reviewed, waiting, unavailable, items, apo_ranks: fixtureRanks(idx, appts) };
}

function fixtureRanks(idx: number, appointments: number): TalkApoRanks {
  const ranks = { ...(FIXTURE_RANKS[idx] ?? NO_RANKS) };
  let left = appointments;
  for (const key of ['s', 'a', 'b', 'c'] as const) {
    ranks[key] = Math.min(ranks[key], left);
    left -= ranks[key];
  }
  return { ...ranks, pending: left };
}
const NO_RANKS: TalkApoRanks = { s: 0, a: 0, b: 0, c: 0, pending: 0, no_call: 0, unavailable: 0 };
/** 架空の人ごとのアポのランクの内訳 (人の順) */
const FIXTURE_RANKS: TalkApoRanks[] = [{ s: 1, a: 2, b: 1, c: 3, pending: 0, no_call: 0, unavailable: 0 }, { s: 0, a: 1, b: 0, c: 2, pending: 0, no_call: 0, unavailable: 0 }, { s: 2, a: 1, b: 1, c: 1, pending: 0, no_call: 0, unavailable: 0 }, NO_RANKS];

export const FIXTURE_PEOPLE: TalkPersonRow[] = [
  person(0, '9001', '架空 花子', '架空BPOチーム', 220, 5, false, 60, 12, 8, [150, 60, 96, 4]),
  person(1, '9002', 'サンプル 二郎', '架空BPOチーム', 310, 2, true, 70, 6, 4, [190, 90, 120, 0]),
  person(2, '9003', 'ダミー 三郎', '架空営業チーム', 150, 4, false, 45, 3, 2, [100, 45, 80, 2]),
  person(3, '9004', '架空 四郎', '架空営業チーム', 90, 1, false, 12, 20, 6, [40, 10, 12, 0]),
];

function totalOf(people: TalkPersonRow[], checks: TalkCheckDef[]): TalkPersonRow {
  const sum = (f: (p: TalkPersonRow) => number) => people.reduce((a, p) => a + f(p), 0);
  const dials = sum(p => p.dials ?? 0);
  const outbound = sum(p => p.outbound ?? 0);
  const appts = sum(p => p.appointments);
  const contacts = sum(p => p.contacts ?? 0);
  const proposalCalls = sum(p => p.date_proposal_calls ?? 0);
  const proposals = people.reduce((a, p) => a + (p.proposals_per_contact ?? 0) * (p.contacts ?? 0), 0);
  return {
    owner_id: null, name: 'この表の全体', team: null, outbound, dial_breakdown: people.reduce<DialBreakdown>((a, p) => {
      const b = p.dial_breakdown;
      return b === null ? a : { connected: a.connected + b.connected, failed: a.failed + b.failed, cancelled: a.cancelled + b.cancelled, monitor: a.monitor + b.monitor, extension: a.extension + b.extension, total: a.total + b.total };
    }, { connected: 0, failed: 0, cancelled: 0, monitor: 0, extension: 0, total: 0 }), dials, appointments: appts,
    appointment_rate_pct: dials === 0 ? null : (appts / dials) * 100, appointment_rate_flagged: false,
    contacts, contact_rate_pct: outbound === 0 ? null : (contacts / outbound) * 100,
    date_proposal_calls: proposalCalls, date_proposal_rate_pct: outbound === 0 ? null : (proposalCalls / outbound) * 100,
    proposals_per_contact: contacts === 0 ? null : proposals / contacts, contact_pending: sum(p => p.contact_pending),
    eligible: sum(p => p.eligible), reviewed: sum(p => p.reviewed), waiting: sum(p => p.waiting), unavailable: sum(p => p.unavailable),
    apo_ranks: { s: sum(p => p.apo_ranks.s), a: sum(p => p.apo_ranks.a), b: sum(p => p.apo_ranks.b), c: sum(p => p.apo_ranks.c), pending: sum(p => p.apo_ranks.pending), no_call: sum(p => p.apo_ranks.no_call), unavailable: sum(p => p.apo_ranks.unavailable) },
    items: checks.map(c => {
      const nd = sum(p => p.items.find(i => i.id === c.id)?.not_done ?? 0);
      const ap = sum(p => p.items.find(i => i.id === c.id)?.applicable ?? 0);
      return rate(c.id, nd, ap);
    }),
  };
}

export function fixtureSummary(from: string, to: string, team: string, prior = false): TalkSummaryResponse {
  const base = FIXTURE_PEOPLE.filter(p => team === '' || p.team === team);
  const people = prior ? base.filter(p => p.owner_id !== '9004').map(priorOf) : base;
  const teamNames = [...new Set(people.map(p => p.team).filter((t): t is string => t !== null))];
  const team_totals = teamNames.map(t => ({ ...totalOf(people.filter(p => p.team === t), FIXTURE_CHECKS), name: t, team: t }));
  return {
    from, to, as_of: `${to}T14:05:00+09:00`, enabled: true,
    teams: ['架空BPOチーム', '架空営業チーム'],
    subteams: ['営業1課', '営業2課', 'チーム未設定'], subteams_error: false, checks: FIXTURE_CHECKS, rules: FIXTURE_RULES, people, per_person_day: 10, counting_days: [], dials_error: false, dials_partial: true, dials_fetched_at: `${to} 06:30`, dial_breakdown_pending: false, total: totalOf(people, FIXTURE_CHECKS), team_totals,
  };
}

/** 比べる期間の架空の数字: 発信・接触が少なく、できていない電話が少し少ない。四郎は前の期間に行が無い */
function priorOf(p: TalkPersonRow): TalkPersonRow {
  const outbound = p.outbound === null ? null : Math.round(p.outbound * 0.9);
  const dials = p.dials === null ? null : Math.round(p.dials * 0.9);
  const appointments = Math.max(0, p.appointments - 1);
  const contacts = p.contacts === null ? null : Math.round(p.contacts * 0.8);
  const proposalCalls = p.date_proposal_calls === null ? null : Math.round(p.date_proposal_calls * 0.85);
  return {
    ...p, outbound, dials, appointments, contacts, date_proposal_calls: proposalCalls,
    dial_breakdown: null,
    appointment_rate_pct: dials === null || dials === 0 ? null : (appointments / dials) * 100,
    contact_rate_pct: outbound === null || outbound === 0 || contacts === null ? null : (contacts / outbound) * 100,
    date_proposal_rate_pct: outbound === null || outbound === 0 || proposalCalls === null ? null : (proposalCalls / outbound) * 100,
    items: p.items.map(i => rate(i.id, i.not_done + 2 > i.applicable ? i.applicable : i.not_done + 2, i.applicable)),
  };
}

/** 'd' できた / 'x' できていない / '-' 該当なし を項目の順に。answers は先方の答え (項目 ID → 答え) */
const marks = (s: string, answers: Record<string, string> = {}): TalkCallRow['items'] => FIXTURE_CHECKS.map((c, i) => {
  const status = { d: 'done', x: 'not_done' }[s[i] ?? '-'] ?? 'na';
  return { id: c.id, status, answer: status === 'na' ? null : answers[c.id] ?? null };
});

/** 日程が決まった架空の電話 (2 本目) の先方の答え */
const FIXTURE_AGREED_ANSWERS: Record<string, string> = {
  aq_timing: '3か月以内', aq_job: '現場系', aq_reason: '欠員', aq_budget: '未定', aq_decider: '本人が判断者',
};

const FIXTURE_REASONS: Record<string, string> = { unavailable: '録音が残っていません', failed: '判定が続けて失敗しました' };

export function fixtureCalls(ownerId: string, from: string, to: string): TalkCallsResponse {
  const name = FIXTURE_PEOPLE.find(p => p.owner_id === ownerId)?.name ?? '架空 担当者';
  const mk = (n: number, at: string, sec: number, status: string, outcome: string | null, m: string, summary: string | null, answers: Record<string, string> = {}): TalkCallRow =>
    ({ hubspot_call_id: `fx-${ownerId}-${String(n)}`, call_at: `${to}T${at}:00+09:00`, duration_sec: sec, status, outcome, items: status === 'judged' ? marks(m, answers) : [], summary, apo_rank: status === 'judged' ? apoRankOf(marks(m, answers)) : null, reason: FIXTURE_REASONS[status] ?? null });
  return {
    owner_id: ownerId, name, from, to, checks: FIXTURE_CHECKS,
    calls: [
      mk(1, '15:42', 212, 'judged', '日程が決まらなかった', 'xdx-x-x---------', '前回の時期と用件を言っていません。'),
      mk(2, '14:20', 95, 'judged', '日程が決まった', 'ddddd-d-dddddxd-', '予算を金額で聞けていません。', FIXTURE_AGREED_ANSWERS),
      mk(3, '13:05', 48, 'judged', '担当者不在', '----------------', null),
      mk(4, '11:30', 130, 'waiting', null, '', null),
      mk(5, '10:12', 0, 'unavailable', null, '', null),
      mk(6, '09:48', 77, 'failed', null, '', null),
    ],
  };
}

const fallbackCall: TalkCallRow = { hubspot_call_id: 'fx-9001-1', call_at: '2026-10-19T15:42:00+09:00', duration_sec: 0, status: 'waiting', outcome: null, items: [], summary: null, apo_rank: null, reason: null };

export function fixtureDetail(callId: string): TalkCallDetailResponse {
  const m = /^fx-(.+)-(\d+)$/.exec(callId);
  const ownerId = m?.[1] ?? '9001';
  const n = Number(m?.[2] ?? '1');
  const call = fixtureCalls(ownerId, '2026-10-19', '2026-10-19').calls.find(c => c.hubspot_call_id === callId)
    ?? fixtureCalls(ownerId, '2026-10-19', '2026-10-19').calls[0] ?? fallbackCall;
  const rep = FIXTURE_PEOPLE.find(p => p.owner_id === ownerId)?.name ?? '架空 担当者';
  const base = { call, owner_id: ownerId, rep_name: rep, checks: FIXTURE_CHECKS, reached_person: true, reception: true, first_date_turn: null, hubspot_url: `https://app.hubspot.com/contacts/0/record/0-48/${callId}`, model: '架空モデル', checks_version: 'fixture' };
  const it = (id: string, status: string, evidence: number[], quote: string | null, advice: string | null, note: string | null = null) => ({ id, status, evidence, quote, advice, note, answer: null, asked: null, answered: null });
  const na = (id: string, note: string) => it(id, 'na', [], null, null, note);
  const A: Record<string, string> = {"intro_prev_and_purpose": "「前回 9月に採用の件でお電話のご対応いただき、ありがとうございました」と、前回の時期と用件を両方言う。", "intro_no_job_type": "前回から間が空いているときは職種を出さず「採用の件で」と言う。今募集していると分かっているときだけ「ドライバーさんの募集を拝見して」と具体的に言う。", "first_offer_near": "最初は「明日」「明後日」など近い日から出す。2回目、3回目で少しずつ遠くする。", "first_offer_time": "「明日の 15 時か 16 時、30 分ほどいかがですか」と時刻まで出す。", "no_demand_question": "需要には触れずに日付を出す。冒頭で聞くと「していない」という断り文句をこちらから言わせることになる。", "specific_no_reoffer": "「そうですよね、急に失礼しました。では明日の 13 時か 14 時はいかがですか」と、近い別の日をすぐ出す。", "vague_busy_reoffer": "「お忙しいところすみません。では明日の 13 時か 14 時はいかがですか。30 分で終わるようにします」と、ぼかさず時刻まで出す。", "nanno_return": "答えたら必ず「明日の 13 時か 14 時、30 分ほどいかがですか」と日程に戻る。", "nanno_content": "「物流・製造に特化した採用支援のリクロジです。前回 9 月に採用の件でお話しして、改めて合うか合わないかご判断いただければと思ってのご連絡です」と、何の会社で何をしてほしいかまで言う。", "demand_denied_short": "「次に採用を考えられるのはどのあたりになりそうですか」と次の時期だけ聞いて、丁寧に短く終える。"};
  const items: TalkCallDetailResponse['items'] = [
    it('intro_prev_and_purpose', 'not_done', [4], '以前お電話した、架空エージェントの者です。前回はタイミングが合わなかったので、改めてお電話しました。', A.intro_prev_and_purpose ?? null),
    it('intro_no_job_type', 'done', [], null, null),
    it('first_offer_near', 'not_done', [7], '採用サービスの中身をお伝えしたく、一度お時間をいただけませんか。', A.first_offer_near ?? null),
    it('first_offer_time', 'na', [7], '採用サービスの中身をお伝えしたく、一度お時間をいただけませんか。', null, '最初の打診が近々の具体的な日ではない'),
    it('no_demand_question', 'not_done', [5], '今は採用を募集されていないですか。', A.no_demand_question ?? null),
    na('specific_no_reoffer', '日や時間を指定した断りが無い'),
    it('vague_busy_reoffer', 'not_done', [7, 8, 9], '採用サービスの中身をお伝えしたく、一度お時間をいただけませんか。／うーん、今月はちょっと忙しくて。／そうですか、では、また改めてお電話します。', A.vague_busy_reoffer ?? null),
    na('nanno_return', '用件・中身・相手・料金を聞かれていない'),
    na('nanno_content', '用件を聞かれていない'),
    na('demand_denied_short', '需要を否定されていない'),
    ...['aq_timing', 'aq_job', 'aq_reason', 'aq_budget', 'aq_decider', 'aq_attend'].map(id => na(id, '日程が決まらなかった電話')),
  ];
  if (n === 2) {
    // 日程が決まった電話: 日程が決まった後に聞くことに先方の答えが入る
    const heard = (id: string, answer: string, answered: boolean) => ({ ...it(id, answered ? 'done' : 'not_done', [], null, null), answer, asked: true, answered });
    // ランクの 3 条件には根拠の発言とメモを付ける
    const said: Record<string, [number[], string, string | null]> = {
      aq_timing: [[6], '来月中には入ってほしいですね。', null],
      aq_budget: [[8], '予算はまだ決めていなくて、上と相談してからですね。', '金額は出ず「上と相談」なので未定'],
      aq_decider: [[10], '採用は私が決めています。', null],
    };
    const agreed = items.map(x => {
      const a = FIXTURE_AGREED_ANSWERS[x.id];
      if (x.id === 'aq_attend') return na(x.id, '話している相手が判断する人');
      if (a === undefined) return x;
      const h = heard(x.id, a, a !== '未定');
      const q = said[x.id];
      return q === undefined ? h : { ...h, evidence: q[0], quote: q[1], note: q[2] };
    });
    return { ...base, items: agreed, transcript: null, transcript_error: '録音が残っていません' };
  }
  if (call.status !== 'judged') return { ...base, items: [], transcript: null, transcript_error: '判定前のため文字起こしを取っていません' };
  return {
    ...base, items, transcript_error: null,
    transcript: [
      { n: 1, speaker: 'customer', text: 'はい、架空商事です。' },
      { n: 2, speaker: 'rep', text: '総務の佐藤様はいらっしゃいますか。' },
      { n: 3, speaker: 'customer', text: '少々お待ちください。……はい、佐藤です。' },
      { n: 4, speaker: 'rep', text: '以前お電話した、架空エージェントの者です。前回はタイミングが合わなかったので、改めてお電話しました。' },
      { n: 5, speaker: 'rep', text: '今は採用を募集されていないですか。' },
      { n: 6, speaker: 'customer', text: 'いえ、募集はしていますけど。' },
      { n: 7, speaker: 'rep', text: '採用サービスの中身をお伝えしたく、一度お時間をいただけませんか。' },
      { n: 8, speaker: 'customer', text: 'うーん、今月はちょっと忙しくて。' },
      { n: 9, speaker: 'rep', text: 'そうですか、では、また改めてお電話します。' },
      { n: 10, speaker: 'customer', text: 'はい、お願いします。' },
    ],
  };
}

// ------------------------------------------------------------ 表のタブ

/** 人ごとの表のタブ。URL の `tab` (空 = 数字) */
export type TalkTab = 'numbers' | 'talk' | 'after' | 'judge';
export const TALK_TABS: [TalkTab, string][] = [
  ['numbers', '数字'],
  ['talk', 'アポ前'],
  ['after', 'アポ後'],
  ['judge', 'トークの判定（グラフ）'],
];
export function parseTalkTab(v: string): TalkTab {
  return v === 'talk' || v === 'after' || v === 'judge' ? v : 'numbers';
}
/** アポ後のタブに出す項目の場面 (日程が決まった後のヒアリング) */
export const AFTER_STAGE = '日程が決まった後';
/** タブごとに出す項目。アポ前 = 日程を決めるまで、アポ後 = 日程が決まった後のヒアリング */
export function checksForTab<T extends Pick<TalkCheckDef, 'stage'>>(checks: T[], tab: TalkTab): T[] {
  if (tab === 'after') return checks.filter(c => c.stage === AFTER_STAGE);
  if (tab === 'talk') return checks.filter(c => c.stage !== AFTER_STAGE);
  return checks;
}

// ------------------------------------------------------------ アポのランク

/** ランクの並び (表の順) */
export const APO_RANKS = ['S', 'A', 'B', 'C'] as const;
/** 内訳の 1 行の文 (例: S 1・A 2・B 0・C 3) */
export function fmtRanks(r: TalkApoRanks): string {
  return `S ${String(r.s)}・A ${String(r.a)}・B ${String(r.b)}・C ${String(r.c)}・判定待ち ${String(r.pending)}・電話なし ${String(r.no_call)}・取れない ${String(r.unavailable)}`;
}
/** ランクに使う 3 つの条件 (Rust の apo_rank.rs と同じ) */
export const APO_RANK_CONDITIONS = [
  { id: 'aq_budget', label: '予算', short: '予算', want: '具体額' },
  { id: 'aq_timing', label: '入社時期', short: '時期', want: '3か月以内' },
  { id: 'aq_decider', label: '判断する人', short: '判断', want: '本人が判断者' },
] as const;
export interface ApoRankCheck { id: string; label: string; short: string; want: string; answer: string | null; met: boolean }
/** 電話の答えが 3 つの条件をそれぞれ満たすか */
export function apoRankChecks(items: { id: string; answer: string | null }[]): ApoRankCheck[] {
  return APO_RANK_CONDITIONS.map(c => {
    const answer = items.find(i => i.id === c.id)?.answer ?? null;
    return { id: c.id, label: c.label, short: c.short, want: c.want, answer, met: answer === c.want };
  });
}
/** ランクの決め方 (Rust の apo_rank.rs と同じ。画面では架空データの電話にだけ使う) */
export function apoRankOf(items: TalkCallRow['items']): string | null {
  const budget = items.find(i => i.id === 'aq_budget');
  if (budget === undefined || budget.status === 'na') return null;
  const met = apoRankChecks(items).filter(c => c.met).length;
  return APO_RANKS[3 - met] ?? null;
}
/** ランクの決め方の説明 (表の上・数え方・詳細) */
export const APO_RANK_RULE = 'アポのランクは、日程が決まった電話の文字起こしを AI が読んで選んだ先方の答えが、次の 3 つをいくつ満たすかで決めています。予算が具体額・入社時期が3か月以内・判断する人が本人。3つ＝S、2つ＝A、1つ＝B、0＝C。聞けていない答えは満たさないとして数えます。電話を開くと、条件ごとの先方の答え・根拠の発言・判定の基準が見られます。';

// ------------------------------------------------------------ アポ数の内訳

export type ApoKind = 'past_customer' | 're_meeting' | 're_apo' | 'fresh';
/** 区分の表示名 (上が優先) */
export const APO_KINDS: [ApoKind, string][] = [
  ['past_customer', '過去客（会社で判定）'],
  ['re_meeting', '再商談'],
  ['re_apo', '再アポ'],
  ['fresh', '純粋なアポ'],
];
export function apoKindLabel(kind: string): string {
  return APO_KINDS.find(([k]) => k === kind)?.[1] ?? kind;
}
export const APO_VIA_LABEL: Record<string, string> = { bpo: 'BPO', sales: '新規営業' };

/** 架空のアポの内訳。件数はその人のアポ数に合わせ、区分は順に割り当てる */
export function fixtureApo(ownerId: string | null, from: string, to: string, team: string): TalkApoResponse {
  const s = fixtureSummary(from, to, team);
  const row = ownerId === null ? s.total : s.people.find(p => p.owner_id === ownerId);
  const n = row?.appointments ?? 0;
  const order: ApoKind[] = ['fresh', 'past_customer', 'fresh', 're_apo', 're_meeting', 'fresh', 're_apo'];
  const companies = ['架空工業', 'サンプル運輸', 'ダミー食品', '架空介護サービス', 'サンプル建設', 'ダミー物流', '架空製作所'];
  const deals = Array.from({ length: n }, (_, i) => {
    const day = String(Math.max(1, 19 - i)).padStart(2, '0');
    return {
      deal_id: String(70000 + i),
      deal_name: `${companies[i % companies.length] ?? ''}_${String(i + 1)}`,
      company_name: companies[i % companies.length] ?? null,
      kind: order[i % order.length] ?? 'fresh',
      via: i % 3 === 2 ? 'sales' : 'bpo',
      entered_at: `2026-10-${day}T0${String(i % 9)}:15:00Z`,
      history_short: i === 3,
      hubspot_url: `https://app.hubspot.com/contacts/23708633/record/0-3/${String(70000 + i)}/`,
    };
  });
  const count = (k: ApoKind) => deals.filter(d => d.kind === k).length;
  return {
    owner_id: ownerId,
    name: row?.name ?? 'この表の全体',
    from: s.from,
    to: s.to,
    counts: { past_customer: count('past_customer'), re_meeting: count('re_meeting'), re_apo: count('re_apo'), fresh: count('fresh'), total: deals.length, history_short: deals.filter(d => d.history_short).length },
    deals,
  };
}
