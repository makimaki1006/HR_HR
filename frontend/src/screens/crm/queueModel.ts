import { parseConditions, parseConditionGroups, parsePropertySort, LIMIT_MESSAGE } from './queuePropertyFilter';
import type { PropertyCondition, PropertySort } from './queuePropertyFilter';
import type { CallQueueItem } from '../../generated/CallQueueItem';
import type { CallQueueScope } from '../../generated/CallQueueScope';
import { ApiDataError, ApiHttpError, ApiInvalidResponseError, ApiTimeoutError } from '../../api/client';
import { DEFAULT_PIPELINE_ID, eligibleStageIds, pipelinesFor } from './queuePipelines';

/** 既定のパイプライン (bpo_リクロジ) の対象ステージ ID (表の順)。ほかのパイプラインは queuePipelines.ts の eligibleStageIds */
export const QUEUE_STAGE_IDS: readonly string[] = eligibleStageIds(DEFAULT_PIPELINE_ID);

export const QUEUE_SORTS = [
  { value: 'default', label: '標準(次回日が来たもの → 未済)' },
  { value: 'next_call_asc', label: '次回架電日が古い順' },
  { value: 'next_call_desc', label: '次回架電日が新しい順' },
  { value: 'last_call_asc', label: '最終架電日が古い順(未架電が先頭)' },
  { value: 'last_call_desc', label: '最終架電日が新しい順' },
] as const;
/**
 * つながりやすさの点順 (作る順番 5-2)。点はサーバーが業種 × 曜日 × 時間帯の接触率から付ける (`call_rank.rs`)。
 * いまはテスターと管理者だけに選択肢として出す (サーバー側でも断る)
 */
export const RANK_SORT = { value: 'contact_score_desc', label: 'つながりやすさ順' } as const;
export type QueueSort = (typeof QUEUE_SORTS)[number]['value'] | 'created_desc' | typeof RANK_SORT.value | PropertySort;
const SORT_VALUES: readonly string[] = [...QUEUE_SORTS.map(s => s.value), RANK_SORT.value];

export type QueueDue = 'all' | 'today';
export type QueueMode = 'live' | 'fixture';

export interface QueueFilters {
  /** HubSpot のパイプライン ID (既定は bpo_リクロジ。切り替えるとステージの選択は既定に戻す) */
  pipeline: string;
  pipelines?: string[] | undefined;
  target?: 'all' | undefined;
  q: string;
  /** 選んだパイプラインの対象ステージのうち、出すもの。空 = すべて (既定) */
  stages: string[];
  /** '' = 既定 (管理者は全員、それ以外は自分)。'all' | 'me' | 'unassigned' | HubSpot owner ID */
  owner: string;
  due: QueueDue;
  sort: QueueSort;
  nextFrom: string;
  nextTo: string;
  lastFrom: string;
  lastTo: string;
  conditions: PropertyCondition[];
  conditionGroups?: PropertyCondition[][] | undefined;
}

export const DEFAULT_FILTERS: QueueFilters = {
  pipeline: DEFAULT_PIPELINE_ID, q: '', stages: [], owner: '', due: 'all', sort: 'default',
  nextFrom: '', nextTo: '', lastFrom: '', lastTo: '', conditions: [],
};

/** 旧URLのconditionsは一つのまとまり。空のまとまりを保存しない。 */
export function selectedPipelineIds(f: Pick<QueueFilters, 'pipeline' | 'pipelines'>): string[] { return [...new Set(f.pipelines ?? [f.pipeline])].sort(); }
export function selectedStageIds(f: QueueFilters): string[] { return selectedPipelineIds(f).flatMap(id => {
  const p = pipelinesFor('fixture').find(p=>p.id===id) ?? pipelinesFor('live').find(p=>p.id===id);
  return p?.stages.filter(s=>f.target==='all'||s.rule!=='exclude').map(s=>s.id) ?? [];
}); }
export function withPipelines(f: QueueFilters, ids: string[]): QueueFilters {
  const chosen=[...new Set(ids)].sort();if(chosen.length===0)return f;
  return {...f,pipeline:chosen[0] ?? DEFAULT_PIPELINE_ID,pipelines:chosen.length>1?chosen:undefined,stages:[]};
}
export function withTarget(f: QueueFilters, target: 'all' | undefined): QueueFilters {
  return {...f,target,stages:[],due:'all',sort:target==='all'?'created_desc':'default'};
}
export function sortsFor(f: QueueFilters, rank = false): {value:QueueSort;label:string}[] {
  if (f.target==='all') return [{value:'created_desc',label:'作成日の新しい順'},...QUEUE_SORTS.filter(s=>s.value!=='default').map(s=>({value:s.value,label:s.label.replace('(未架電が先頭)','')}))];
  // 点順は架電対象だけのとき (テスターと管理者だけ)
  return rank ? [...QUEUE_SORTS, RANK_SORT] : [...QUEUE_SORTS];
}
export function groupsOf(f: Pick<QueueFilters, 'conditions' | 'conditionGroups'>): PropertyCondition[][] {
  return f.conditionGroups ?? (f.conditions.length ? [f.conditions] : []);
}
export function groupPatch(groups: PropertyCondition[][]): Pick<QueueFilters, 'conditions' | 'conditionGroups'> {
  const nonempty = groups.filter(g => g.length > 0);
  return { conditions: nonempty[0] ?? [], conditionGroups: nonempty.length > 1 ? nonempty : undefined };
}

const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
/** 実在する日付で、サーバ (2000〜2100 年) が受け付ける範囲か */
export function isValidDate(value: string): boolean {
  if (!DATE_RE.test(value)) return false;
  const [y, m, d] = value.split('-').map(Number) as [number, number, number];
  if (y < 2000 || y > 2100) return false;
  const t = new Date(Date.UTC(y, m - 1, d));
  return t.getUTCFullYear() === y && t.getUTCMonth() === m - 1 && t.getUTCDate() === d;
}

export function isValidOwner(value: string): boolean {
  return value === '' || value === 'all' || value === 'me' || value === 'unassigned' || /^\d{1,20}$/.test(value);
}

/** 画面の入力の誤り。空なら取得してよい */
export function validateFilters(f: QueueFilters): string[] {
  const errors: string[] = [];
  const check = (label: string, from: string, to: string) => {
    if (from && !isValidDate(from)) errors.push(`${label}の開始日が正しい日付ではありません`);
    if (to && !isValidDate(to)) errors.push(`${label}の終了日が正しい日付ではありません`);
    if (from && to && isValidDate(from) && isValidDate(to) && from > to) {
      errors.push(`${label}の開始日が終了日より後になっています`);
    }
  };
  check('次回架電日', f.nextFrom, f.nextTo);
  check('最終架電日', f.lastFrom, f.lastTo);
  if (!isValidOwner(f.owner)) errors.push('担当者の指定が正しくありません');
  if (f.q.trim().length > 100) errors.push('キーワードは 100 文字までです');
  return errors;
}

/**
 * URL の検索文字列 → 条件。不正な値は既定値に落とす (画面を壊さない)。
 * パイプラインはそのモード (実データ / 架空サンプル) で選べるものだけ、ステージはそのパイプラインの対象ステージだけ
 */
export function parseFilters(search: string): QueueFilters {
  const p = new URLSearchParams(search);
  const wanted = p.get('pipelines')?.split(',') ?? [p.get('pipeline') ?? DEFAULT_PIPELINE_ID];
  const valid = pipelinesFor(parseMode(search));
  const ids = [...new Set(wanted.filter(id=>valid.some(p=>p.id===id)))].sort();
  const pipeline = ids[0] ?? DEFAULT_PIPELINE_ID;
  const target = p.get('scope') === 'all' ? 'all' as const : undefined;
  const eligible = (ids.length?ids:[pipeline]).flatMap(id=>valid.find(p=>p.id===id)?.stages.filter(s=>target==='all'||s.rule!=='exclude').map(s=>s.id) ?? []);
  const stageSet = new Set(p.getAll('stage').filter(s => eligible.includes(s) || target==='all' && /^[A-Za-z0-9_-]{1,100}$/.test(s)));
  const sort = p.get('sort') ?? '';
  const owner = p.get('owner') ?? '';
  const gs = parseConditionGroups(p.get('condition_groups'));
  const date = (k: string) => {
    const v = p.get(k) ?? '';
    return isValidDate(v) ? v : '';
  };
  // 全部選んだのは既定 (すべて) と同じ
  const stages = target==='all' ? [...stageSet].sort() : stageSet.size === eligible.length ? [] : eligible.filter(id => stageSet.has(id));
  return {
    pipeline,
    ...(ids.length>1?{pipelines:ids}:{}),
    ...(target?{target}:{}),
    q: (p.get('q') ?? '').slice(0, 100),
    stages,
    owner: isValidOwner(owner) ? owner : '',
    due: target ? 'all' : p.get('due') === 'today' ? 'today' : 'all',
    sort: sort==='created_desc'||SORT_VALUES.includes(sort) || parsePropertySort(sort) !== null ? (target && sort==='default'?'created_desc':sort as QueueSort) : target?'created_desc':'default',
    nextFrom: date('next_from'), nextTo: date('next_to'),
    lastFrom: date('last_from'), lastTo: date('last_to'),
    conditions: gs[0] ?? parseConditions(p.get('conditions')),
    ...(gs.length > 1 ? { conditionGroups: gs } : {}),
  };
}

export function parseMode(search: string): QueueMode {
  return new URLSearchParams(search).get('mode') === 'fixture' ? 'fixture' : 'live';
}

/** 既定と違う条件だけを並べた検索文字列 (API と URL の共通部分。cursor / limit は含めない) */
export function filtersToParams(f: QueueFilters): URLSearchParams {
  const p = new URLSearchParams();
  const ids = selectedPipelineIds(f);
  if (ids.length>1) p.set('pipelines',ids.join(','));else if(f.pipeline!==DEFAULT_PIPELINE_ID)p.set('pipeline',f.pipeline);
  if(f.target==='all')p.set('scope','all');
  if (f.q.trim()) p.set('q', f.q.trim());
  for (const s of f.stages) p.append('stage', s);
  if (f.owner) p.set('owner', f.owner);
  if (f.due !== 'all') p.set('due', f.due);
  if (f.sort !== 'default') p.set('sort', f.sort);
  if (f.nextFrom) p.set('next_from', f.nextFrom);
  if (f.nextTo) p.set('next_to', f.nextTo);
  if (f.lastFrom) p.set('last_from', f.lastFrom);
  if (f.lastTo) p.set('last_to', f.lastTo);
  const gs = groupsOf(f);
  if (gs.length > 1) p.set('condition_groups', JSON.stringify(gs));
  else if (f.conditions.length) p.set('conditions', JSON.stringify(f.conditions));
  return p;
}

/** 1 回に読む件数 (サーバの上限 MAX_LIMIT = 50。HubSpot の Search 回数を増やさずに多く出す) */
export const QUEUE_PAGE_SIZE = 50;

const COUNT_FORMAT = new Intl.NumberFormat('ja-JP');
/** 件数の 3 桁区切り (22864 → 22,864) */
export function formatCount(n: number): string { return COUNT_FORMAT.format(n); }

/** 一覧の見出しの件数。全体の件数が分かるときは「全 N 件中 M 件を表示」、分からなければ「M 件を表示」 */
export function queueCountText(total: number | null, shown: number, dropped = 0): string {
  const base = total === null ? `${formatCount(shown)} 件を表示` : `全 ${formatCount(total)} 件中 ${formatCount(shown)} 件を表示`;
  // 保存した内容で条件から外れ、一覧から外した件数
  return dropped > 0 ? `${base}(保存して外れた ${formatCount(dropped)} 件)` : base;
}

/** 全体の件数の説明 (見出しの補足と title) */
export const QUEUE_TOTAL_NOTE_SHORT = '全件数は電話番号のない架電先なども含む';
export const QUEUE_TOTAL_NOTE = 'HubSpot で条件に合う件数です。電話番号がない架電先と、架電禁止理由・ブロック理由が入っている架電先は一覧に出さないため、表示できるのはこれより少なくなります。';

/**
 * `GET /api/crm/call-queue` のパス (cursor は同じ条件に対してだけ付ける)。
 * `fresh` はサーバの短いキャッシュ (30 秒) を使わずに HubSpot から読み直させる (「再試行」「最初から読み直す」)
 */
export function queueApiPath(f: QueueFilters, cursor: string | null, fresh = false): string {
  const p = filtersToParams(f);
  p.set('limit', String(QUEUE_PAGE_SIZE));
  if (cursor) p.set('cursor', cursor);
  if (fresh) p.set('fresh', '1');
  return `/api/crm/call-queue?${p.toString()}`;
}

/**
 * 画面の URL の検索文字列 (条件 + モード)。架電画面は `/app/crm` の既定なので `view` は付けない。
 * 既定どおり (実データ・条件なし) なら '' (呼び出し側はパスだけの URL にする)
 */
export function screenSearch(f: QueueFilters, mode: QueueMode): string {
  const p = new URLSearchParams();
  if (mode === 'fixture') p.set('mode', 'fixture');
  for (const [k, v] of filtersToParams(f)) p.append(k, v);
  const s = p.toString();
  return s === '' ? '' : `?${s}`;
}

/**
 * ステージの選択 → 条件の値。対象ステージを全部選んだら既定 (空 = すべて) にする。並びは表の順
 */
export function normalizeStages(pipeline: string, selected: Iterable<string>): string[] {
  const set = new Set(selected);
  const eligible = eligibleStageIds(pipeline);
  const picked = eligible.filter(id => set.has(id));
  return picked.length === eligible.length ? [] : picked;
}

/** パイプラインを切り替えた条件 (ステージの選択は既定 = すべてに戻す。ほかの条件は残す) */
export function withPipeline(f: QueueFilters, pipeline: string): QueueFilters {
  return { ...f, pipeline, pipelines: undefined, stages: [] };
}

/** 条件が同じかの比較用キー (取得のやり直し判定) */
export function filtersKey(f: QueueFilters): string {
  return filtersToParams(f).toString();
}

/**
 * 応答の `scope` が、いま画面にある条件と一致するか。一致しない応答は表示に使わない。
 * owner は、画面が既定 ('') のときサーバの既定 (管理者=all / それ以外=me) を受け入れる。
 */
export function scopeMatches(scope: CallQueueScope, f: QueueFilters): boolean {
  const wantStages = [...(f.stages.length ? f.stages : selectedStageIds(f))].sort();
  const gotStages = [...scope.stages].sort();
  const ownerOk = f.owner === '' ? true : scope.owner === f.owner;
  return scope.pipeline === selectedPipelineIds(f).join(',')
    && (scope.target ?? '') === (f.target ?? '')
    && ownerOk
    && scope.due === f.due
    && scope.sort === f.sort
    && (scope.q ?? '') === f.q.trim()
    && (f.target === 'all' && f.stages.length === 0 || wantStages.length === gotStages.length && wantStages.every((s, i) => s === gotStages[i]))
    && (scope.next_from ?? '') === f.nextFrom && (scope.next_to ?? '') === f.nextTo
    && (scope.last_from ?? '') === f.lastFrom && (scope.last_to ?? '') === f.lastTo;
}

/** 同じ deal_id を 2 回出さずに追記する (先に出た行を残す)。ページ跨ぎの更新で重複しうる */
export function mergeItems(existing: readonly CallQueueItem[], incoming: readonly CallQueueItem[]): CallQueueItem[] {
  const seen = new Set(existing.map(i => i.deal_id));
  const out = [...existing];
  for (const item of incoming) {
    if (seen.has(item.deal_id)) continue;
    seen.add(item.deal_id);
    out.push(item);
  }
  return out;
}

/** error_kind ごとの文言 */
/** 画面だけで付ける失敗の種類 (サーバの error_kind とは別。応答が来なかった・読めなかった) */
export const CLIENT_TIMEOUT_KIND = 'client_timeout';
export const INVALID_RESPONSE_KIND = 'invalid_response';

/**
 * API の失敗を、画面の文言を選ぶための (種類, HTTP の状態) にする。
 * 応答の error_kind があればそれを使う。時間切れ・読めない応答はネットワーク不通と区別する
 */
export function failureOf(error: unknown): { kind: string | null; status: number | null } {
  if (error instanceof ApiHttpError) {
    const body = typeof error.body === 'object' && error.body !== null ? (error.body as { error_kind?: unknown }) : null;
    return { kind: typeof body?.error_kind === 'string' ? body.error_kind : null, status: error.status };
  }
  if (error instanceof ApiTimeoutError) return { kind: CLIENT_TIMEOUT_KIND, status: null };
  if (error instanceof ApiInvalidResponseError || error instanceof ApiDataError) return { kind: INVALID_RESPONSE_KIND, status: null };
  return { kind: null, status: null };
}

/** 混雑でサーバが HubSpot を呼ばずに断ったとき (503 hubspot_busy) の文言。CRM の各画面で同じにする */
export const BUSY_MESSAGE = 'HubSpot が混み合っています。少し待ってから再試行してください。';

export function errorMessage(kind: string | null, status: number | null): string {
  switch (kind) {
    case 'hubspot_busy': return BUSY_MESSAGE;
    case 'hubspot_rate_limited': return 'HubSpot の呼び出し回数の上限に達しました。少し待ってから再試行してください。';
    case 'hubspot_timeout': return 'HubSpot からの応答が時間内に返りませんでした。再試行してください。';
    case 'crm_timeout': return '取得に時間がかかりすぎたため中断しました。条件を絞って再試行してください。';
    case 'hubspot_auth': return 'HubSpot への接続設定(認証)に問題があります。管理者に連絡してください。';
    case 'hubspot_upstream':
    case 'hubspot_transport': return 'HubSpot との通信に失敗しました。再試行してください。';
    case 'hubspot_decode': return 'HubSpot の応答を読み取れませんでした。管理者に連絡してください。';
    case 'not_configured': return 'HubSpot への接続が設定されていません。管理者に連絡してください。';
    case 'cursor_mismatch': return '続きの読み込みに使う情報が古くなりました。最初から読み直してください。';
    case 'score_not_ready': return 'つながりやすさの点をまだ用意できていません(毎朝の更新で用意されます)。しばらく待ってから再試行してください。';
    case 'score_sort_not_allowed': return 'つながりやすさの順は、架電対象のときだけ使えます。';
    case 'condition_limit': return LIMIT_MESSAGE;
    case 'invalid_conditions': return '追加条件を使えません。項目・値を確認し、追加条件・担当者・日付の指定を減らして再試行してください。';
    case 'invalid_param': return '条件の指定が正しくないため取得できませんでした。条件を見直してください。';
    case CLIENT_TIMEOUT_KIND: return '応答が時間内に返りませんでした。少し待ってから再試行してください。';
    case INVALID_RESPONSE_KIND: return 'サーバーの応答を読み取れませんでした。再試行し、続くときは管理者に連絡してください。';
    case 'owner_not_resolved': return 'あなたのメールアドレスに対応する HubSpot の所有者が見つかりません。所有者を選んでください。';
    default: return status === null
      ? 'ネットワークに接続できませんでした。接続を確認して再試行してください。'
      : `取得に失敗しました(${String(status)})。再試行してください。`;
  }
}

export function unauthorizedMessage(kind: string | null, status: number): string {
  if (status === 401 || kind === 'auth_required') return 'ログインが必要です。Google Workspace でログインし直してください。';
  if (kind === 'score_sort_not_allowed') return 'つながりやすさの順は、いまはテスターと管理者だけが使えます。';
  if (kind === 'winback_not_allowed') return '再契約の先の一覧は、いまはテスターと管理者だけが見られます。';
  return 'このアカウントには架電キューを見る権限がありません。';
}

/** HubSpot の日付値 (`YYYY-MM-DD` または UTC 0 時のエポック ms) を `YYYY-MM-DD` にする。読めなければ null */
export function dateValue(raw: string | null): string | null {
  if (!raw) return null;
  const t = raw.trim();
  if (DATE_RE.test(t)) return t.slice(0, 10);
  if (/^\d{12,13}$/.test(t)) return new Date(Number(t)).toISOString().slice(0, 10);
  const m = /^(\d{4}-\d{2}-\d{2})T/.exec(t);
  return m?.[1] ?? null;
}
