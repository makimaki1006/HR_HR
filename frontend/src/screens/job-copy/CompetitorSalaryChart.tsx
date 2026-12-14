import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { BASELINES, monthJa, salaryText } from './competitorHistoryModel';
import type { CompetitorRow } from './competitorHistoryModel';

const OWN = '#0d6e7a';

/**
 * 推移：給与と競合の基準（月ごと）。自社の給与（下限）と、競合の中央値・平均・人気求人の中央値（どれも下限）を線で並べる。
 * 単位（月給・時給）が違う月は同じ線に混ぜず、いちばん新しい月の単位の月だけを使う。
 */
export function CompetitorSalaryChart({ rows }: { rows: readonly CompetitorRow[] }) {
  const unit = rows.at(-1)?.unit;
  if (!unit) return null;
  const shown = rows.filter(row => row.unit === unit);
  const left = rows.length - shown.length;
  const unitLabel = unit === '万円' ? '月給（万円）' : '時給（円）';
  const series = [
    ...BASELINES.map((baseline, index) => ({
      type: 'line', name: `${baseline.label}（下限）`, connectNulls: false, symbolSize: 5,
      data: shown.map(row => row.baselines[index]?.value ?? null),
      lineStyle: { width: 2, type: 'dashed', color: baseline.color }, itemStyle: { color: baseline.color },
    })),
    {
      type: 'line', name: '自社の給与（下限）', z: 3, connectNulls: false, symbolSize: 7,
      data: shown.map(row => row.own), lineStyle: { width: 3, color: OWN }, itemStyle: { color: OWN },
    },
  ];
  const option: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `自社の給与と競合の基準の月ごとの推移（${unitLabel}）` },
    grid: { left: 48, right: 16, top: 40, bottom: 24 },
    legend: { top: 0, textStyle: { fontSize: 11 } },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => typeof value === 'number' ? salaryText(value, unit) : '—' },
    xAxis: { type: 'category', data: shown.map(row => monthJa(row.month)), axisLabel: { fontSize: 11 } },
    yAxis: { type: 'value', scale: true, name: unitLabel, nameTextStyle: { fontSize: 11 } },
    series,
  };
  const noOwn = shown.every(row => row.own === null);
  return <section className="lt-salary" aria-label="給与と競合の推移" data-testid="competitor-salary-chart">
    <div className="lt-head lt-head-week"><h2>給与と競合の推移<small>月ごと・競合調査の記録から</small></h2></div>
    <EChart option={option} testId="lt-competitor-salary" height={240} renderer="svg" />
    <p className="lo-note">太い線が自社の給与（下限）、点線が競合の基準（どれも給与の下限）です。自社の線が点線より上なら、その基準より高い月です。
      {noOwn ? '自社の給与を本文から読めていないため、自社の線は出ていません。' : ''}
      {left > 0 ? `給与の単位が違う月（${String(left)}か月分）はこのグラフに入れていません。` : ''}
      {shown.length === 1 ? 'まだ 1 か月分の記録なので、点だけです。' : ''}</p>
  </section>;
}
