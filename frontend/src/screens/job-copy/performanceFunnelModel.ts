/**
 * 推移タブの上に出す「直近4週の流れ」（表示 → クリック → 応募開始 → 応募（媒体））。
 * 4週は、実績のある最新の週から数える。比べる相手は、その前の4週。
 * 率は、分子と分母の両方が記録された週だけで計算する（古い形の週と新しい形の週が混ざっても崩れない）。
 */
import { performanceSlice } from './hrhPerformanceModel';
import type { PerformanceSlice, PerformanceView } from './hrhPerformanceModel';
import type { LifelineWeek } from './lifelineModel';

export const FUNNEL_WEEKS = 4;
export type FunnelKey = 'impressions' | 'clicks' | 'applyStarts' | 'applications';
export interface FunnelCounts { values: Record<FunnelKey, number | null>; /** 4週のうち、その数が記録されていた週の数。 */ weeks: Record<FunnelKey, number>; total: number }
export interface FunnelWindow { start: string; end: string; counts: FunnelCounts; previous: FunnelCounts | null; slices: (PerformanceSlice | null)[]; previousSlices: (PerformanceSlice | null)[] | null }

const FIELD: Record<FunnelKey, keyof PerformanceSlice> = { impressions: 'impressions', clicks: 'clicks', applyStarts: 'apply_starts', applications: 'applications' };
const KEYS = Object.keys(FIELD) as FunnelKey[];
const known = (slices: readonly (PerformanceSlice | null)[], key: FunnelKey): number[] => {
  const list: number[] = [];
  for (const slice of slices) { const value = slice?.[FIELD[key]]; if (value != null) list.push(value); }
  return list;
};
function countsOf(slices: readonly (PerformanceSlice | null)[]): FunnelCounts {
  const values = {} as Record<FunnelKey, number | null>; const weeks = {} as Record<FunnelKey, number>;
  for (const key of KEYS) { const list = known(slices, key); weeks[key] = list.length; values[key] = list.length === 0 ? null : list.reduce((a, b) => a + b, 0); }
  return { values, weeks, total: slices.length };
}

/** 見る範囲の実績がある最新の週を終わりとする4週。実績が1つも無ければ null。 */
export function funnelWindow(weeks: readonly LifelineWeek[], view: PerformanceView): FunnelWindow | null {
  const slices = weeks.map(week => week.perf ? performanceSlice(week.perf, view) : null);
  const last = slices.reduce((found, slice, index) => slice !== null ? index : found, -1);
  if (last < 0) return null;
  const from = Math.max(0, last - FUNNEL_WEEKS + 1);
  const current = slices.slice(from, last + 1);
  const before = slices.slice(Math.max(0, from - FUNNEL_WEEKS), from);
  const hasBefore = before.some(slice => slice !== null);
  return { start: weeks[from]?.start ?? '', end: weeks[last]?.start ?? '', counts: countsOf(current), previous: hasBefore ? countsOf(before) : null, slices: current, previousSlices: hasBefore ? before : null };
}

export interface FunnelRate { label: string; rate: number | null; previous: number | null; /** 前の4週より、割合で1割以上下がった。 */ down: boolean; up: boolean }
/** 分子・分母の両方がある週だけで計算した率（%）。 */
function pairRate(slices: readonly (PerformanceSlice | null)[] | null, num: keyof PerformanceSlice, den: keyof PerformanceSlice): number | null {
  if (!slices) return null;
  let a = 0; let b = 0;
  for (const slice of slices) { const n = slice?.[num]; const d = slice?.[den]; if (n != null && d != null) { a += n; b += d; } }
  return b > 0 ? a / b * 100 : null;
}
export function funnelRates(window: Pick<FunnelWindow, 'slices' | 'previousSlices'>): FunnelRate[] {
  const pairs: [string, keyof PerformanceSlice, keyof PerformanceSlice][] = [['クリック率', 'clicks', 'impressions'], ['応募開始率', 'apply_starts', 'clicks'], ['応募完了率', 'applications', 'apply_starts']];
  return pairs.map(([label, num, den]) => {
    const rate = pairRate(window.slices, num, den); const before = pairRate(window.previousSlices, num, den);
    const change = rate !== null && before !== null && before > 0 ? rate / before - 1 : null;
    return { label, rate, previous: before, down: change !== null && change <= -0.1, up: change !== null && change >= 0.1 };
  });
}
