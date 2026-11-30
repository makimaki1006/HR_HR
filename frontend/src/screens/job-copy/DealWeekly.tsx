import { useState } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { ChoiceSwitch } from './StatusSwitch';
import { addDays, daysBetween, formatDay } from './timelineModel';
import type { CumulativeSeries, WeeklySeries } from './dealSummaryModel';

type Mode = 'cumulative' | 'weekly' | 'table';
const LINE = '#0d6e7a';
const BAR = '#3f6fb0';
const TODAY = '#c0392b';
const monthDay = (date: string) => formatDay(date).slice(5);

export interface WeeklyProps {
  noun: string;
  series: WeeklySeries;
  cumulative: CumulativeSeries;
  /** 契約開始・満了（YYYY-MM-DD）。分からなければ null。 */
  contract: { start: string | null; end: string | null };
  today: string;
  titleOf: (id: string) => string;
  colorOf: (id: string) => string;
  /** 出来事のあった週（月曜の日付）→ その週の出来事の言葉。 */
  eventTexts: ReadonlyMap<string, readonly string[]>;
  /** 課金の小さいグラフ（週ごとの表示のときだけ出す）。 */
  billing: React.ReactNode;
  shared: number;
}

/** 契約の何日目か。契約期間の中のときだけ。 */
export function contractDay(contract: { start: string | null; end: string | null }, today: string): { day: number; total: number } | null {
  if (!contract.start || !contract.end || today < contract.start || today > contract.end) return null;
  return { day: daysBetween(contract.start, today) + 1, total: daysBetween(contract.start, contract.end) + 1 };
}

/** 週ごとの応募：累計の線（はじめ）・週ごとの棒・求人ごとの表を切り替える。 */
export function WeeklyApplications(props: WeeklyProps) {
  const { noun, series, cumulative, contract, today, titleOf, colorOf, eventTexts, billing, shared } = props;
  const [mode, setMode] = useState<Mode>('cumulative');
  const noCounts = series.perListing.every(row => row.counts === null);
  const progress = contractDay(contract, today);
  const progressText = progress ? `今日 ${String(progress.day)}日目 / 全${String(progress.total)}日` : null;
  const labels = series.weeks.map(monthDay);
  const maxTotal = Math.max(0, ...series.total);

  const cumulativeOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `${noun}の応募の累計。いまは${String(cumulative.cumulative.at(-1) ?? 0)}件` },
    grid: { left: 40, right: 64, top: 32, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: cumulative.weeks.map(monthDay), axisLabel: { fontSize: 10 } },
    yAxis: { type: 'value', minInterval: 1, min: 0 },
    series: [{
      type: 'line', name: '応募の累計', data: cumulative.cumulative, symbolSize: 6, lineStyle: { width: 3, color: LINE }, itemStyle: { color: LINE },
      endLabel: { show: true, formatter: (item: { value?: unknown }) => `${String(item.value)}件`, fontWeight: 700, fontSize: 13, color: LINE },
      ...(progressText ? { markLine: { silent: true, symbol: 'none', animation: false, lineStyle: { color: TODAY, width: 1.5, type: 'solid' }, label: { show: true, position: 'end', formatter: progressText, color: TODAY, fontSize: 12 }, data: [{ xAxis: cumulative.weeks.length - 1 }] } } : {}),
    }],
  };

  // 契約期間にかかる週を、背景の帯にする。
  const inContract = series.weeks.flatMap((week, index) => contract.start && contract.end && addDays(week, 6) >= contract.start && week <= contract.end ? [index] : []);
  const periodText = contract.start && contract.end ? `契約期間 ${monthDay(contract.start)}〜${monthDay(contract.end)}${progressText ? `（${progressText}）` : ''}` : '';
  const first = inContract[0];
  const lastIndex = inContract.at(-1);
  const weeklyOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `${noun}の週ごとの応募件数` },
    grid: { left: 36, right: 8, top: 24, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, axisPointer: { type: 'shadow' }, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: labels, axisLabel: { fontSize: 10 } },
    // 縦の目盛りは最大値ぴったりにしない（1件でも棒が上まで届いて多く見えるのを避ける）。
    yAxis: { type: 'value', minInterval: 1, min: 0, max: Math.max(5, maxTotal + 2) },
    series: [{
      type: 'bar', name: `${noun}の合計`, data: series.total, barWidth: '55%', itemStyle: { color: BAR },
      label: { show: true, position: 'top', fontSize: 13, fontWeight: 700, formatter: (item: { value?: unknown }) => Number(item.value) > 0 ? String(item.value) : '' },
      ...(first !== undefined && lastIndex !== undefined && periodText ? { markArea: { silent: true, itemStyle: { color: 'rgba(13,110,122,0.08)' }, label: { show: true, position: 'insideTopLeft', formatter: periodText, color: LINE, fontSize: 12 }, data: [[{ xAxis: labels[first] ?? '' }, { xAxis: labels[lastIndex] ?? '' }]] } } : {}),
    }],
  };

  const rows = series.perListing;
  const maxCell = Math.max(1, ...rows.flatMap(row => row.counts ?? []));
  const maxSum = Math.max(1, maxTotal);
  const shade = (n: number, max: number) => n > 0 ? { background: `rgba(13,110,122,${(Math.min(1, n / max) * 0.55).toFixed(2)})` } : undefined;

  return <>
    <header className="ds-head"><h2>週ごとの応募</h2>
      <ChoiceSwitch label="グラフの見かた" value={mode} onChange={setMode} options={[{ key: 'cumulative', label: '累計' }, { key: 'weekly', label: '週ごと' }, { key: 'table', label: '求人ごとの表' }]} /></header>
    {noCounts ? <p className="ds-note">応募日別の件数を取得できませんでした。</p>
      : mode === 'cumulative' ? <>
        <EChart option={cumulativeOption} testId="ds-applications" height={240} renderer="svg" />
        {contract.start ? <p className="ds-note">契約開始 {formatDay(contract.start)} からの累計です。</p> : <p className="ds-note">契約開始が分からないため、直近{String(series.weeks.length)}週の累計です。</p>}
      </>
      : mode === 'weekly' ? <EChart option={weeklyOption} testId="ds-applications" height={240} renderer="svg" />
      : <div className="jc-deal-table-scroll"><table className="jc-deal-table ds-weekly-table" aria-label="求人ごとの週の応募">
        <thead><tr><th>求人</th>{labels.map(label => <th key={label}>{label}</th>)}<th>計</th></tr></thead>
        <tbody>
          {rows.map(row => <tr key={row.id}><td className="ds-weekly-name"><i style={{ background: colorOf(row.id) }} aria-hidden="true" />{titleOf(row.id)}</td>
            {series.weeks.map((week, index) => { const n = row.counts?.[index]; return <td key={week} style={n === undefined ? undefined : shade(n, maxCell)}>{n === undefined ? '—' : n > 0 ? n : '·'}</td>; })}
            <td><b>{row.counts ? row.counts.reduce((a, b) => a + b, 0) : '—'}</b></td></tr>)}
          <tr className="ds-weekly-sum"><td className="ds-weekly-name">合計</td>{series.total.map((n, index) => <td key={series.weeks[index]} style={shade(n, maxSum)}>{n > 0 ? n : '·'}</td>)}<td><b>{series.total.reduce((a, b) => a + b, 0)}</b></td></tr>
          <tr className="ds-weekly-ev"><td className="ds-weekly-name">出来事</td>{series.weeks.map(week => { const texts = eventTexts.get(week); return <td key={week} title={texts?.join('\n')}>{texts?.length ? <span aria-label={`出来事 ${String(texts.length)}件：${texts.join('、')}`}>▲</span> : ''}</td>; })}<td /></tr>
        </tbody></table>
        <p className="ds-note">▲は出来事のあった週です（内容は「出来事」で見られます）。</p></div>}
    {mode === 'weekly' && !noCounts && (billing ?? null)}
    {shared > 0 && <p className="ds-note">同じ応募が複数の求人に結び付いているので、{noun}の合計では1回だけ数えています</p>}
  </>;
}
