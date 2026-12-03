/**
 * 推移タブの上に出す「直近4週の流れ」（表示 → クリック → 応募開始 → 応募）。
 * 4週は、実績のある最新の週から数える。比べる相手は、その前の4週。
 */
import { percentOf, performanceSlice } from './hrhPerformanceModel';
import type { PerformanceSlice, PerformanceView } from './hrhPerformanceModel';
import type { LifelineWeek } from './lifelineModel';

export const FUNNEL_WEEKS = 4;
export interface FunnelCounts { impressions: number | null; clicks: number | null; applyStarts: number | null; applications: number | null }
export interface FunnelWindow { start: string; end: string; counts: FunnelCounts; previous: FunnelCounts | null }

type Key = keyof PerformanceSlice;
const sum = (slices: readonly (PerformanceSlice | null)[], key: Key): number | null => {
  const known = slices.flatMap(slice => slice && slice[key] !== null ? [slice[key]] : []);
  return known.length === 0 ? null : known.reduce((a, b) => a + b, 0);
};
const countsOf = (slices: readonly (PerformanceSlice | null)[]): FunnelCounts => ({ impressions: sum(slices, 'impressions'), clicks: sum(slices, 'clicks'), applyStarts: sum(slices, 'apply_starts'), applications: sum(slices, 'applications') });

/** 見る範囲の実績がある最新の週を終わりとする4週。実績が1つも無ければ null。 */
export function funnelWindow(weeks: readonly LifelineWeek[], view: PerformanceView): FunnelWindow | null {
  const slices = weeks.map(week => week.perf ? performanceSlice(week.perf, view) : null);
  const last = slices.reduce((found, slice, index) => slice !== null ? index : found, -1);
  if (last < 0) return null;
  const from = Math.max(0, last - FUNNEL_WEEKS + 1);
  const before = slices.slice(Math.max(0, from - FUNNEL_WEEKS), from);
  const start = weeks[from]?.start ?? '';
  const end = weeks[last]?.start ?? start;
  return { start, end, counts: countsOf(slices.slice(from, last + 1)), previous: before.some(slice => slice !== null) ? countsOf(before) : null };
}

export interface FunnelRate { label: string; rate: number | null; previous: number | null; /** 前の4週より、割合で1割以上下がった。 */ down: boolean; up: boolean }
/** 段から段へ進んだ率。応募開始が記録されていない（古い形）ときは、応募開始の前後の率を出さない。 */
export function funnelRates(counts: FunnelCounts, previous: FunnelCounts | null): FunnelRate[] {
  const pairs: [string, (c: FunnelCounts) => number | null][] = [
    ['クリック率', c => percentOf(c.clicks, c.impressions)],
    ['応募開始率', c => percentOf(c.applyStarts, c.clicks)],
    ['応募完了率', c => percentOf(c.applications, c.applyStarts)],
  ];
  return pairs.map(([label, calc]) => {
    const rate = calc(counts); const before = previous ? calc(previous) : null;
    const change = rate !== null && before !== null && before > 0 ? rate / before - 1 : null;
    return { label, rate, previous: before, down: change !== null && change <= -0.1, up: change !== null && change >= 0.1 };
  });
}
