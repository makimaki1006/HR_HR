import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import type { BenchLines, BenchmarkState, ExpectedView } from './weeklyBenchmark';
import { expectedVerdict } from './weeklyBenchmark';

export const OWN_COLOR = '#0d6e7a';
export const ALL_COLOR = '#9a9a9a';
export const SAME_COLOR = '#b8860b';
const GUESS_COLOR = '#3f6fb0';

/** 累計グラフに足す、比べる線 2 本（点線）。 */
export function benchmarkSeries(lines: BenchLines | null, scaleNote: string): object[] {
  if (!lines) return [];
  const dotted = (name: string, data: (number | null)[], color: string, dash: 'dotted' | 'dashed') => ({
    type: 'line', name, data, symbol: 'none', connectNulls: false, silent: false, z: 1,
    lineStyle: { width: 2, color, type: dash }, itemStyle: { color }, tooltip: { valueFormatter: (value: unknown) => typeof value === 'number' ? `${String(value)}件` : '—' },
  });
  return [
    dotted(`弊社の全案件の平均${scaleNote}`, lines.all, ALL_COLOR, 'dotted'),
    ...(lines.same ? [dotted(`同じ職種の平均${scaleNote}`, lines.same, SAME_COLOR, 'dashed')] : []),
  ];
}

/** 線の見分け（凡例）と、出せなかった理由。 */
export function BenchmarkLegend({ state, lines, scaleText, className }: { state: BenchmarkState; lines: BenchLines | null; scaleText: string; className: string }) {
  if (state.status === 'off') return null;
  if (state.status === 'loading') return <p className={className} role="status">比べる線を読み込んでいます…</p>;
  if (state.status === 'preparing') return <p className={className} role="status">比べる線（弊社の全案件・同じ職種の平均）は、集計を作っているため、まだ出せません。</p>;
  if (state.status === 'failed' || !lines) return <p className={className}>比べる線を読み込めませんでした。</p>;
  const hasAll = lines.all.some(value => value !== null);
  return <div className={className}>
    <p className="wb-legend" aria-label="線の見分け">
      <span><i className="wb-key wb-own" aria-hidden="true" />この{scaleText}の応募（累計）</span>
      <span><i className="wb-key wb-all" aria-hidden="true" />弊社の全案件の平均</span>
      {lines.same && <span><i className="wb-key wb-same" aria-hidden="true" />同じ職種の案件の平均</span>}
    </p>
    {!hasAll && <p>比べられる案件がまだ少ないため、平均の線は出していません。</p>}
    {lines.sameNote && <p>{lines.sameNote}</p>}
  </div>;
}

/** 閲覧数からの予想応募数。予想と実際の累計を並べて、多いか少ないかを言葉で添える。 */
export function ExpectedBlock({ view, labels, noun, testId, className }: { view: ExpectedView | null; labels: string[]; noun: string; testId: string; className: string }) {
  if (!view) return <p className={className}>閲覧数の記録がある週がないため、予想応募数は出せません。</p>;
  const option: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `閲覧数から見た予想の応募数と、実際の応募数（累計）。予想 ${String(Math.round(view.expected.at(-1) ?? 0))}件、実際 ${String(view.actual.at(-1) ?? 0)}件` },
    grid: { left: 40, right: 64, top: 24, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: labels, axisLabel: { fontSize: 10 } },
    yAxis: { type: 'value', min: 0 },
    series: [
      { type: 'line', name: '閲覧数からの予想', data: view.expected, symbol: 'none', lineStyle: { width: 2, color: GUESS_COLOR, type: 'dashed' }, itemStyle: { color: GUESS_COLOR }, endLabel: { show: true, formatter: (item: { value?: unknown }) => `予想 ${String(Math.round(Number(item.value)))}件`, fontSize: 12, color: GUESS_COLOR } },
      { type: 'line', name: '実際の応募', data: view.actual, symbolSize: 5, lineStyle: { width: 3, color: OWN_COLOR }, itemStyle: { color: OWN_COLOR }, endLabel: { show: true, formatter: (item: { value?: unknown }) => `実際 ${String(item.value)}件`, fontSize: 12, fontWeight: 700, color: OWN_COLOR } },
    ],
  };
  const expected = Math.round(view.expected.at(-1) ?? 0);
  const actual = view.actual.at(-1) ?? 0;
  return <div className={className}>
    <h3 className="wb-heading">閲覧数から見た、予想の応募数</h3>
    <EChart option={option} testId={testId} height={200} renderer="svg" />
    <p className="wb-sentence"><strong>{expectedVerdict(view)}。</strong>閲覧数が記録されている{String(view.weeksWithViews)}週の閲覧は {view.views.toLocaleString('ja-JP')} 回で、{view.basis}の「応募 ÷ 閲覧」（{(view.perView * 100).toFixed(2)}%）で見ると応募は約 {String(expected)} 件、実際は {String(actual)} 件です。</p>
    <p className="wb-small">この{noun}の閲覧数（Indeed・AirWork の週ごとの実績）が記録されている週だけを積み上げています。応募は HubSpot の応募の記録です。閲覧数の記録がない求人・週は含めません。</p>
  </div>;
}
