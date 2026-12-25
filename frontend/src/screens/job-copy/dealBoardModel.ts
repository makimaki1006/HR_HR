import type { WorkReady } from './OwnerTodo';
import { sortRows } from './sharedTableModel';
export type { DealBoardRow as DealRow } from '../../generated/DealBoardRow';
import type { DealBoardRow as DealRow } from '../../generated/DealBoardRow';
export type DealBoardResponse = { status: 'preparing' | 'failed' } | {
  status: 'ready'; hubspot_portal_id: string; rows: DealRow[]; work: WorkReady; sheet_as_of: string | null; refreshing: boolean; facts_built_at?: string | null; facts_stale?: boolean; refresh_failed: boolean; applications_status: 'ready' | 'preparing' | 'unavailable';
};
export const dealSorts = [
  ['priority', 'タグが多い順 → 金額が多い順'], ['name', '案件名'], ['company', '顧客名'], ['reasons', 'タグ'],
  ['consultant', '担当'], ['stage', 'ステージ'], ['months', '何ヶ月目'], ['days_left', '満了まで'],
  ['last_contact', '最後の接触'], ['last_mtg', '最後のMTG'], ['nps', '定期の満足度'], ['applications', '案件に記録された応募（累計）'],
  ['recent_applications', '応募（HubSpot・直近4週）'], ['interviews', '面接'], ['hires', '採用'], ['achievement', '採用目標に対して'], ['cpa', '採用単価'], ['amount', '金額'],
] as const;
export type DealSort = typeof dealSorts[number][0];
export function sortDeals(rows: DealRow[], sort: DealSort, descending: boolean): DealRow[] {
  const val = (row: DealRow) => sort === 'priority' || sort === 'reasons' ? row.reasons.length : row[sort];
  // 既定の並びはタグが多い順 → 金額が多い順。向きの指定は使わない。
  return sortRows(rows, val, sort === 'priority' || descending, sort === 'priority' ? (a, b) => (b.amount ?? -1) - (a.amount ?? -1) : undefined, row => row.id);
}

/** タグの件数は、タグによる絞り込みの前の案件を1件ずつ数える。 */
export function countDealReasons(rows: readonly DealRow[]): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const row of rows) for (const kind of new Set(row.reasons.map(reason => reason.kind))) counts[kind] = (counts[kind] ?? 0) + 1;
  return counts;
}

export const launchGroups = [['warming', '立ち上がり中'], ['on_track', '目安どおり'], ['below', '目安より少ない'], ['no_listings', '求人なし'], ['unavailable', '不明']] as const;
export function launchLabel(row: DealRow, preparing: boolean): string {
  if (row.launch.status === 'unavailable') return preparing ? '集計中' : '不明';
  return (launchGroups.find(([key]) => key === row.launch.status)?.[1] ?? '不明') + (row.launch.status === 'below' ? `（あと${String(row.launch.remaining)}件）` : '');
}
export function sortLaunch(rows: DealRow[]): DealRow[] {
  return [...rows].sort((a, b) => Number(b.launch.status === 'below') - Number(a.launch.status === 'below') || (b.launch.elapsed ?? -Infinity) - (a.launch.elapsed ?? -Infinity) || a.id.localeCompare(b.id));
}

/** 応募ゼロを調べる期間。all は全期間（従来の「応募が1件も無い案件」）。 */
export type ZeroPeriod = 'all' | 'contract' | 'weeks' | 'dates';
export const zeroPeriods: readonly (readonly [ZeroPeriod, string])[] = [['all', '全期間'], ['contract', '初回契約の期間中'], ['weeks', '直近の週数'], ['dates', '日付を選ぶ']];
export const DEFAULT_PERIOD_WEEKS = 4;
const isDate = (value: string | null): value is string => !!value && /^\d{4}-\d{2}-\d{2}$/.test(value) && !Number.isNaN(Date.parse(value));
/** 日本時間の今日（YYYY-MM-DD）。 */
export function jstToday(now = Date.now()): string { return new Date(now + 9 * 3600_000).toISOString().slice(0, 10); }
export function parseWeeks(value: string | null): number { return /^[1-9]\d{0,2}$/.test(value ?? '') ? Number(value) : DEFAULT_PERIOD_WEEKS; }
/** 直近 N 週は、今日を含む 7×N 日間。日付を選ぶときは両方そろって前後が正しいときだけ範囲になる。 */
export function periodRange(mode: ZeroPeriod, weeks: number, from: string | null, to: string | null, today: string): { from: string; to: string } | null {
  if (mode === 'weeks') return { from: new Date(Date.parse(`${today}T00:00:00Z`) - (weeks * 7 - 1) * 86_400_000).toISOString().slice(0, 10), to: today };
  if (mode === 'dates' && isDate(from) && isDate(to) && from <= to) return { from, to };
  return null;
}
const attached = (row: DealRow) => (row.listing_count ?? 0) >= 1;
/** 応募が1件も無い案件か。期間を指定したときは、その期間の応募日が0件の案件（求人票が付いていない案件は出さない）。
 * 契約を始めて30日以内の案件（立ち上がり）は出さない。開始日が空の案件は出す。 */
export function isZeroApplicant(row: DealRow, mode: ZeroPeriod): boolean {
  return !row.onboarding && zeroIgnoringOnboarding(row, mode);
}
/** 立ち上がりのため「応募ゼロの案件」から外した案件か（外さなければ出ていた案件）。 */
export function hiddenAsOnboarding(row: DealRow, mode: ZeroPeriod): boolean {
  return row.onboarding && zeroIgnoringOnboarding(row, mode);
}
function zeroIgnoringOnboarding(row: DealRow, mode: ZeroPeriod): boolean {
  if (mode === 'all') return row.zero_applicants;
  // 終わった案件は「終わった案件も出す」のとき呼び出し側が残す。満了から8週を過ぎた終了案件は応募を数えていないので出さない。
  if (row.applications_out_of_scope || !attached(row)) return false;
  return mode === 'contract' ? row.first_contract && row.contract_applications === 0 : row.period_applications === 0;
}
/** 期間の応募数を数えられない案件（求人票はあるが応募日も作成日も分からない応募がある）。 */
export function periodUnknown(row: DealRow, mode: ZeroPeriod): boolean {
  if (mode === 'all' || row.onboarding || row.applications_out_of_scope || !attached(row)) return false;
  return mode === 'contract' ? row.first_contract && row.contract_applications == null : row.period_applications == null;
}
/** 面接の件数が 0 の案件。空（数字なし）は 0 に混ぜない。 */
export const hasNoInterview = (row: DealRow) => row.interviews === 0;
export const interviewMissing = (row: DealRow) => row.interviews === null;

/** ページ分割前の絞り込み結果を集計し、案件をまたぐ応募IDを1回にまとめる。 */
export function summarizeApplications(rows: readonly DealRow[]) {
  const recent = new Set<string>(); const previous = new Set<string>(); const unknown = new Set<string>();
  let missing = 0; let outOfScope = 0;
  for (const row of rows) {
    if (row.applications_out_of_scope) { outOfScope++; continue; }
    if (row.recent_application_ids === null || row.previous_application_ids === null || row.unknown_application_ids === null) { missing++; continue; }
    row.recent_application_ids.forEach(id => recent.add(id));
    row.previous_application_ids.forEach(id => previous.add(id));
    row.unknown_application_ids.forEach(id => unknown.add(id));
  }
  return { recent: recent.size, previous: previous.size, change: recent.size - previous.size, unknown: unknown.size, missing, outOfScope };
}
export function applicationChange(value: number | null): string {
  return value === null ? '不明' : `${value > 0 ? '+' : ''}${String(value)}件`;
}
