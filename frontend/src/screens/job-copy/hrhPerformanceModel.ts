/** 有料・無料それぞれの数（新しい形の記録）。 */
export interface PerformanceSlice {
  impressions: number | null; clicks: number | null; apply_starts: number | null; applications: number | null; cost_yen: number | null;
}
export interface HrhPerformanceRow {
  period_start: string; period_end: string;
  impressions: number | null; clicks: number | null; cost_yen: number | null; applications: number | null;
  /** 応募開始（応募フォームを開いた）数。古い形の記録には無い（undefined = 記録なし）。 */
  apply_starts?: number | null | undefined;
  /** 有料・無料の内訳。取れていなければ null、古い形では undefined。 */
  sponsored?: PerformanceSlice | null | undefined;
  organic?: PerformanceSlice | null | undefined;
  no_paid_ads?: boolean | undefined;
}
/** 行の上の数の範囲。合計（有料＋無料）か、有料だけ。 */
export type PerformanceBasis = 'total' | 'sponsored';
export interface HrhPerformanceCollection {
  schema_version: 1 | 2; source: 'hrhacker' | 'airwork'; job_id: string; captured_at: string; rows: HrhPerformanceRow[];
  /** 無ければ媒体で決める（Indeed は合計、AirWork は有料だけ）。parse は必ず入れる。 */
  basis?: PerformanceBasis | undefined;
  /** 日付が読めなくて使わなかった週の数（無ければ 0 とみなす）。 */
  unreadable_weeks?: number | undefined;
}
/** 画面で見る範囲。 */
export type PerformanceView = 'total' | 'sponsored' | 'organic';
const invalid = (): never => { throw new Error('HRハッカー実績の媒体の求人番号・期間・数値を確認してください。'); };
function object(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return invalid();
  return value as Record<string, unknown>;
}
export function metricDate(value: unknown): string {
  if (typeof value !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(value)) return invalid();
  const parsed = new Date(`${value}T00:00:00Z`);
  if (!Number.isFinite(parsed.getTime()) || parsed.toISOString().slice(0, 10) !== value) return invalid();
  return value;
}
function metric(value: unknown, integer = true): number | null {
  if (value === null) return null;
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > Number.MAX_SAFE_INTEGER || (integer && !Number.isSafeInteger(value))) return invalid();
  return value;
}
/** 任意の項目は、読めなければその項目だけ無視する（記録全体・行を捨てない）。 */
function optional<T>(read: () => T): T | undefined { try { return read(); } catch { return undefined; } }
function slice(value: unknown): PerformanceSlice | null {
  if (value === null) return null;
  const data = object(value);
  const impressions = metric(data.impressions ?? null); const clicks = metric(data.clicks ?? null);
  if (impressions !== null && clicks !== null && clicks > impressions) return invalid();
  return { impressions, clicks, apply_starts: metric(data.apply_starts ?? null), applications: metric(data.applications ?? null), cost_yen: metric(data.cost_yen ?? null, false) };
}
export const defaultBasis = (source: 'hrhacker' | 'airwork'): PerformanceBasis => source === 'airwork' ? 'sponsored' : 'total';
/** 週ごとの実績の読み取り（schema_version 1 と 2）。source ごとに媒体の求人番号の形を確かめる (HRハッカーは7〜8桁、AirWork は数字のみ)。
 * 知らない項目・読めない任意の項目は無視する。日付と既存の4つの数が壊れた行だけ読まない（全部の行が壊れていれば記録を読まない）。 */
export function parseHrhPerformance(value: unknown, jobId: string, source: 'hrhacker' | 'airwork' = 'hrhacker'): HrhPerformanceCollection {
  const data = object(value);
  if ((data.schema_version !== 1 && data.schema_version !== 2) || data.source !== source || typeof data.job_id !== 'string' || !(source === 'hrhacker' ? /^\d{7,8}$/ : /^\d+$/).test(data.job_id) || data.job_id !== jobId || typeof data.captured_at !== 'string' || !/^\d{4}-\d{2}-\d{2}T.*(?:Z|[+-]\d{2}:\d{2})$/.test(data.captured_at) || !Number.isFinite(Date.parse(data.captured_at)) || !Array.isArray(data.rows) || data.rows.length > 1000) return invalid();
  metricDate(data.captured_at.slice(0, 10));
  const basis: PerformanceBasis = data.basis === 'total' || data.basis === 'sponsored' ? data.basis : defaultBasis(source);
  let broken = 0;
  const rows: HrhPerformanceRow[] = [];
  for (const raw of data.rows) {
    try {
      const row = object(raw);
      const start = metricDate(row.period_start); const end = metricDate(row.period_end);
      if (start > end) return invalid();
      // 上の数は、壊れた項目だけ null にして、行（課金）は残す
      const impressions = optional(() => metric(row.impressions)) ?? null; let clicks = optional(() => metric(row.clicks)) ?? null;
      if (impressions !== null && clicks !== null && clicks > impressions) clicks = null;
      const parsed: HrhPerformanceRow = { period_start: start, period_end: end, impressions, clicks, cost_yen: optional(() => metric(row.cost_yen, false)) ?? null, applications: optional(() => metric(row.applications)) ?? null };
      // 次の項目は新しい形（schema_version 2）で増えた。読めないものは無視する
      const applyStarts = 'apply_starts' in row ? optional(() => metric(row.apply_starts)) : undefined;
      if (applyStarts !== undefined) parsed.apply_starts = applyStarts;
      const sponsored = 'sponsored' in row ? optional(() => slice(row.sponsored)) : undefined;
      if (sponsored !== undefined) parsed.sponsored = sponsored;
      const organic = 'organic' in row ? optional(() => slice(row.organic)) : undefined;
      if (organic !== undefined) parsed.organic = organic;
      if (typeof row.no_paid_ads === 'boolean') parsed.no_paid_ads = row.no_paid_ads;
      rows.push(parsed);
    } catch { broken += 1; }
  }
  if (broken > 0 && rows.length === 0) return invalid();
  rows.sort((a, b) => a.period_start.localeCompare(b.period_start));
  for (let index = 1; index < rows.length; index++) {
    const current = rows[index]; const previous = rows[index - 1];
    if (current && previous && current.period_start <= previous.period_end) return invalid();
  }
  return { schema_version: data.schema_version, source, job_id: data.job_id, captured_at: data.captured_at, rows, basis, ...(broken > 0 ? { unreadable_weeks: broken } : {}) };
}
/** 記録の上の数の範囲（basis が無ければ媒体で決める）。 */
export const performanceBasis = (collection: Pick<HrhPerformanceCollection, 'basis' | 'source'>): PerformanceBasis => collection.basis ?? defaultBasis(collection.source);
/** 有料・無料の内訳がある記録か（合計／有料／無料の切り替えを出す条件）。 */
export const hasPerformanceSplit = (rows: readonly HrhPerformanceRow[]) => rows.some(row => row.sponsored != null || row.organic != null);
/** 週の行から、見る範囲の数を取り出す。無料の課金は取れていなくても 0 円。取れていない範囲は null。 */
export function performanceSlice(row: HrhPerformanceRow, view: PerformanceView): PerformanceSlice | null {
  if (view === 'total') return { impressions: row.impressions, clicks: row.clicks, apply_starts: row.apply_starts ?? null, applications: row.applications, cost_yen: row.cost_yen };
  if (view === 'sponsored') return row.sponsored ?? null;
  return row.organic ? { ...row.organic, cost_yen: row.organic.cost_yen ?? 0 } : null;
}
/** 率（%）。割る数が無い・0 のときは null。 */
export const percentOf = (part: number | null | undefined, whole: number | null | undefined) => part == null || whole == null || whole <= 0 ? null : part / whole * 100;
export function performanceRatios(row: HrhPerformanceRow) {
  return {
    ctr: row.impressions !== null && row.impressions > 0 && row.clicks !== null ? row.clicks / row.impressions * 100 : null,
    cpc: row.clicks !== null && row.clicks > 0 && row.cost_yen !== null ? row.cost_yen / row.clicks : null,
    cpa: row.applications !== null && row.applications > 0 && row.cost_yen !== null ? row.cost_yen / row.applications : null,
  };
}
export function comparePerformance(before: HrhPerformanceRow, after: HrhPerformanceRow) {
  const first = performanceRatios(before); const last = performanceRatios(after);
  return { ctrDeltaPp: first.ctr === null || last.ctr === null ? null : last.ctr - first.ctr,
    clicksPerDayDelta: before.clicks === null || after.clicks === null ? null : after.clicks / days(after) - before.clicks / days(before) };
}
function days(row: HrhPerformanceRow) { return (Date.parse(row.period_end) - Date.parse(row.period_start)) / 86_400_000 + 1; }
