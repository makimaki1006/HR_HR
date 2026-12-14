import { useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { ChoiceSwitch } from './StatusSwitch';
import { addDays, axisDates, todayJst } from './timelineModel';
import { md } from './listingEventsModel';
import type { ListingEvent } from './listingEventsModel';
import type { Lifeline, LifelineWeek } from './lifelineModel';
import { InfoTip } from './InfoTip';
import { hasPerformanceSplit, percentOf, performanceSlice } from './hrhPerformanceModel';
import type { PerformanceView } from './hrhPerformanceModel';
import { PerformanceFunnel } from './PerformanceFunnel';
import { funnelWindow } from './performanceFunnelModel';
import { benchLines, expectedFrom, pickRate, rowViews, useWeeklyBenchmark } from './weeklyBenchmark';
import type { BenchmarkState, BenchTarget } from './weeklyBenchmark';
import { benchmarkSeries, BenchmarkLegend, endLabelOffsets, ExpectedBlock } from './WeeklyBenchmarkParts';
import './weekly-benchmark.css';
import { CompetitorSalaryChart } from './CompetitorSalaryChart';
import type { CompetitorRow } from './competitorHistoryModel';

type Mode = 'cumulative' | 'weekly' | 'table';
const LINE = '#0d6e7a';
const BAR = '#3f6fb0';
const TODAY = '#c0392b';
/** 棒グラフ・濃さ付きの表に出す最新の週の数。 */
const RECENT_WEEKS = 12;
/** 「週ごとの数字と出来事」を最初に出す週の数。 */
const TABLE_WEEKS = 12;
/** グラフの下に並べる出来事の数。 */
const LINE_MAX = 8;

const num = (value: number | null) => value === null ? '—' : value.toLocaleString('ja-JP');
const pct = (value: number | null) => value === null ? '—' : `${value.toFixed(1)}%`;
const VIEW_LABEL: Record<PerformanceView, string> = { total: '合計（有料＋無料）', sponsored: '有料の分', organic: '無料の分' };
const rateSub = (value: number | null) => value === null ? null : <small className="lt-sub">{pct(value)}</small>;
const yen = (value: number | null) => value === null ? '—' : `¥${Math.round(value).toLocaleString('ja-JP')}`;
const shade = (n: number | null, max: number) => n !== null && n > 0 ? { background: `rgba(13,110,122,${(Math.min(1, n / Math.max(1, max)) * 0.55).toFixed(2)})` } : undefined;
/** この週（月曜はじまり）に入る出来事。応募そのものは出来事に数えない。 */
const eventsOf = (events: readonly ListingEvent[], week: LifelineWeek) => events.filter(event => event.kind !== 'application' && event.date >= week.start && event.date <= addDays(week.start, 6));

/**
 * 推移：週ごとの応募のグラフ（累計・週ごと・表の3種類）と、週を縦に並べた「週ごとの数字と出来事」。
 * 応募は HubSpot に記録された応募日で数える。出来事を押すと、下に詳細（detail）が開く。
 */
export function ListingTrend({ lifeline, events, noApplications, selectedId, onSelect, detail, ruleNote, benchTarget = null, competitor = [] }: {
  /** 競合調査の月ごとの記録（給与と競合の推移のグラフに使う）。無ければグラフを出さない。 */
  competitor?: readonly CompetitorRow[];
  /** 比べる線（弊社の全求人・同じ職種の平均）を読む相手。無ければ線を出さない。 */
  benchTarget?: BenchTarget | null;
  lifeline: Lifeline | null;
  events: readonly ListingEvent[];
  /** 応募の日別データを取得できていない。 */
  noApplications: string | null;
  selectedId: string | null;
  onSelect: (id: string | null) => void;
  /** 選んだ出来事の詳細。 */
  detail: ReactNode;
  ruleNote: ReactNode;
}) {
  const [mode, setMode] = useState<Mode>('cumulative');
  const [allWeeksOpen, setAllWeeks] = useState(false);
  const [view, setView] = useState<PerformanceView>('total');
  const weeks = useMemo(() => lifeline?.weeks ?? [], [lifeline]);
  const recent = weeks.slice(-RECENT_WEEKS);
  const benchmark: BenchmarkState = useWeeklyBenchmark(benchTarget, lifeline?.cumulative?.values.length ?? weeks.length, true);
  // 累計は掲載開始の日から 7 日ごと（比べる線と同じ区切り）。掲載期間の外の応募も含める。
  const periods = lifeline?.cumulative ?? null;
  const cumulative = useMemo(() => periods?.values ?? weeks.reduce<number[]>((list, week) => [...list, (list.at(-1) ?? 0) + (week.hubspotApplications ?? 0)], []), [periods, weeks]);
  const cumulativeLabels = periods ? periods.starts : weeks.map(week => week.start);
  if (!lifeline) return <p className="lo-note" role="status">掲載の開始日が分からないため、週ごとの推移は出せません。</p>;
  // 有料・無料の内訳が記録されているときだけ、切り替えを出す
  const split = hasPerformanceSplit(weeks.flatMap(week => week.perf ? [week.perf] : []));
  const activeView: PerformanceView = split ? view : 'total';
  // 内訳が無い記録は、上の数の範囲（basis）で名前を決める（AirWork の古い形は有料だけ）
  const scope = split ? VIEW_LABEL[activeView] : lifeline.performanceBasis === 'sponsored' ? VIEW_LABEL.sponsored : VIEW_LABEL.total;
  const paidOnly = !split && lifeline.performanceBasis === 'sponsored';
  const sliceOf = (week: LifelineWeek) => week.perf ? performanceSlice(week.perf, activeView) : null;
  const billingOf = (week: LifelineWeek) => activeView === 'total' ? week.billing : sliceOf(week)?.cost_yen ?? null;
  const hasCounts = weeks.some(week => week.hubspotApplications !== null);
  const shownFrom = (mode === 'cumulative' ? weeks[0]?.start : recent[0]?.start) ?? '';
  const lines = events.filter(event => event.kind !== 'application' && event.date >= shownFrom);
  const eventNote = lines.length > 0 ? <p className="lt-events">{lines.slice(-LINE_MAX).map(event => <span key={event.id}>▲ {md(event.date)} {event.title}</span>)}{lines.length > LINE_MAX ? <span>（ほか{String(lines.length - LINE_MAX)}件は下の表で見られます）</span> : null}</p> : null;
  const bench = benchmark.status === 'ready' ? benchLines(benchmark.data, 'listing', cumulative.length, 1) : null;
  const ownOffset = endLabelOffsets(cumulative, bench).own;
  const rate = benchmark.status === 'ready' ? pickRate(benchmark.data) : null;
  const pairBasis = lifeline.performanceBasis ?? 'total';
  const viewList = weeks.map(week => week.perf ? rowViews(week.perf, pairBasis) : null);
  const expected = rate ? expectedFrom(viewList, weeks.map((week, index) => viewList[index] === null ? null : week.hubspotApplications), rate.perView, rate.label) : null;
  const todayLabel = lifeline.todayIndex !== null ? md(weeks[lifeline.todayIndex]?.start ?? '') : null;

  const cumulativeOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `応募の累計。いまは${String(cumulative.at(-1) ?? 0)}件` },
    grid: { left: 40, right: 104, top: 28, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: axisDates(cumulativeLabels, md), axisLabel: { fontSize: 11 } },
    yAxis: { type: 'value', minInterval: 1, min: 0 },
    series: [...benchmarkSeries(bench, '', cumulative), {
      type: 'line', name: '応募の累計', z: 3, data: cumulative, symbolSize: 6, lineStyle: { width: 3, color: LINE }, itemStyle: { color: LINE },
      labelLayout: { moveOverlap: 'shiftY' }, endLabel: { show: true, formatter: (item: { value?: unknown }) => `${String(item.value)}件`, fontWeight: 700, fontSize: 14, color: LINE, distance: 8, ...(ownOffset ? { offset: [0, ownOffset] } : {}) },
      ...(todayLabel && lifeline.todayIndex !== null ? { markLine: { silent: true, symbol: 'none', animation: false, lineStyle: { color: TODAY, width: 1.5, type: 'solid' }, label: { show: true, position: 'end', formatter: '今日', color: TODAY, fontSize: 12 }, data: [{ xAxis: cumulative.length - 1 }] } } : {}),
    }],
  };
  const maxWeek = Math.max(0, ...recent.map(week => week.hubspotApplications ?? 0));
  const weeklyOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: '週ごとの応募件数' },
    grid: { left: 36, right: 8, top: 24, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, axisPointer: { type: 'shadow' }, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: axisDates(recent.map(week => week.start), md), axisLabel: { fontSize: 11 } },
    yAxis: { type: 'value', minInterval: 1, min: 0, max: Math.max(5, maxWeek + 2) },
    series: [{
      type: 'bar', name: '応募', data: recent.map(week => week.hubspotApplications ?? 0), barWidth: '55%', itemStyle: { color: BAR },
      label: { show: true, position: 'top', fontSize: 13, fontWeight: 700, formatter: (item: { value?: unknown }) => Number(item.value) > 0 ? String(item.value) : '' },
    }],
  };

  const maxOf = (pick: (week: LifelineWeek) => number | null) => Math.max(0, ...recent.map(week => pick(week) ?? 0));
  const metrics: { label: string; pick: (week: LifelineWeek) => number | null; text: (value: number | null) => string }[] = [
    { label: '応募（HubSpot）', pick: week => week.hubspotApplications, text: num },
    { label: `応募（${lifeline.mediaLabel}の週次実績）`, pick: week => sliceOf(week)?.applications ?? null, text: num },
    { label: '閲覧', pick: week => sliceOf(week)?.impressions ?? null, text: num },
    { label: 'クリック', pick: week => sliceOf(week)?.clicks ?? null, text: num },
    { label: '応募開始', pick: week => sliceOf(week)?.apply_starts ?? null, text: num },
    { label: '課金', pick: week => billingOf(week), text: yen },
  ];
  const rateMetrics: { label: string; pick: (week: LifelineWeek) => number | null }[] = [
    { label: '応募開始率（開始÷クリック）', pick: week => percentOf(sliceOf(week)?.apply_starts, sliceOf(week)?.clicks) },
    { label: '応募完了率（応募÷開始）', pick: week => percentOf(sliceOf(week)?.applications, sliceOf(week)?.apply_starts) },
  ];
  const newestFirst = [...weeks].reverse();
  const selected = events.find(event => event.id === selectedId) ?? null;
  // 選んだ出来事が新しい12週より前にあるときは、見失わないように全部の週を出す。
  const selectedWeek = selected ? weeks.find(week => selected.date >= week.start && selected.date <= addDays(week.start, 6)) : undefined;
  const allWeeks = allWeeksOpen || (selectedWeek !== undefined && !newestFirst.slice(0, TABLE_WEEKS).includes(selectedWeek));
  const shownWeeks = allWeeks ? newestFirst : newestFirst.slice(0, TABLE_WEEKS);
  // 掲載開始より前・掲載終了より後の出来事は、どの週にも入らないので別にまとめる。
  const firstStart = weeks[0]?.start ?? '';
  const lastEnd = addDays(weeks.at(-1)?.start ?? firstStart, 6);
  const outside = events.filter(event => event.kind !== 'application' && (event.date < firstStart || event.date > lastEnd));

  // 媒体の実績が止まっている（掲載終了など）ときは「直近4週」と言わず、実績がある最後の4週と書く。
  const funnel = lifeline.hasPerformance ? funnelWindow(weeks, activeView) : null;
  const funnelStale = funnel !== null && addDays(funnel.end, 6) < addDays(todayJst(), -14);
  const funnelTitle = funnelStale ? '実績がある最後の4週の流れ' : '直近4週の流れ';
  return <div className="lt-trend">
    {lifeline.hasPerformance && <section className="lt-funnel-wrap" aria-label={funnelTitle}>
      <div className="lt-head"><h2>{funnelTitle}<small>閲覧（媒体の表示回数）から応募まで{paidOnly ? '・有料の分' : ''}</small></h2>
        {split && <ChoiceSwitch label="数える範囲" value={activeView} onChange={setView} options={[{ key: 'total', label: '合計' }, { key: 'sponsored', label: '有料' }, { key: 'organic', label: '無料' }]} />}</div>
      <PerformanceFunnel window={funnel} scope={scope} stale={funnelStale} />
      {lifeline.unreadableWeeks > 0 && <p className="lo-note">読めなかった週が{String(lifeline.unreadableWeeks)}週分あります（期間の日付が読めないため使っていません）。</p>}
    </section>}
    <div className="lt-head lt-head-week"><h2>週ごとの応募{mode === 'table' && <small>{scope}を表示中</small>}</h2>
      <ChoiceSwitch label="グラフの見かた" value={mode} onChange={setMode} options={[{ key: 'cumulative', label: '累計' }, { key: 'weekly', label: '週ごと' }, { key: 'table', label: '表' }]} /></div>
    {!hasCounts ? <p className="lo-note" role="status">{noApplications ?? '応募日別の件数を取得できませんでした。'}</p>
      : mode === 'cumulative' ? <><EChart option={cumulativeOption} testId="lt-applications" height={260} renderer="svg" /><p className="lo-note">{periods ? `掲載開始 ${md(periods.starts[0] ?? '')} から 7 日ごとの累計です。` : `掲載開始（${md(weeks[0]?.start ?? '')} の週）からの累計です。`}{periods && periods.before > 0 ? `掲載開始より前の応募 ${String(periods.before)}件を最初の点に含めています。` : ''}{periods && periods.after > 0 ? `掲載終了より後の応募 ${String(periods.after)}件も含めています。` : ''}</p><BenchmarkLegend state={benchmark} lines={bench} scaleText="求人" className="lo-note wb-note" />{bench && <p className="lo-note wb-note">比べる線は、同じ経過週（掲載開始から 7 日ごと）の求人 1 件あたりの累計応募の平均です{periods && periods.before > 0 ? '（比べる線には、掲載開始より前の応募は入っていません）' : ''}。平均は、グラフの週数まで通して記録のある求人だけで出しています。そろう数が{String(benchmark.status === 'ready' ? benchmark.data.min_n : 5)}件に満たない所から先は線を出していません。</p>}{eventNote}{benchmark.status === 'ready' && <ExpectedBlock view={expected} labels={axisDates(weeks.map(week => week.start), md)} noun="求人" testId="lt-expected" className="wb-expected" total={cumulative.at(-1) ?? 0} totalSeries={cumulative} />}</>
      : mode === 'weekly' ? <><EChart option={weeklyOption} testId="lt-applications" height={260} renderer="svg" /><p className="lo-note">直近{String(recent.length)}週の応募です。</p>{eventNote}</>
      : <>{split && <p className="lo-note">HubSpot の応募は有料・無料に分けられません。</p>}<div className="lt-heat-scroll"><table className="lt-heat" aria-label="週ごとの応募・閲覧・クリック・課金">
        <thead><tr><th scope="col"><span className="jc-visually-hidden">項目</span></th>{recent.map(week => <th key={week.start} scope="col">{md(week.start)}</th>)}</tr></thead>
        <tbody>
          {metrics.map(metric => { const max = maxOf(metric.pick); return <tr key={metric.label}><th scope="row">{metric.label}</th>{recent.map(week => { const value = metric.pick(week); return <td key={week.start} style={shade(value, max)}>{metric.text(value)}</td>; })}</tr>; })}
          {rateMetrics.filter(metric => recent.some(week => metric.pick(week) !== null)).map(metric => <tr key={metric.label} className="lt-heat-rate"><th scope="row">{metric.label}</th>{recent.map(week => <td key={week.start}>{pct(metric.pick(week))}</td>)}</tr>)}
          <tr className="lt-heat-events"><th scope="row">出来事</th>{recent.map(week => { const found = eventsOf(events, week); return <td key={week.start} title={found.map(event => event.title).join('\n')}>{found.length > 0 ? <span aria-label={`出来事 ${String(found.length)}件：${found.map(event => event.title).join('、')}`}>▲</span> : ''}</td>; })}</tr>
        </tbody></table></div>{eventNote}</>}
    {competitor.length > 0 && <CompetitorSalaryChart rows={competitor} />}
    <div className="lt-head lt-head-week"><h2>週ごとの数字と出来事<small>新しい週が上・{scope}を表示中</small></h2>{ruleNote && <InfoTip className="jc-infotip-left" iconFirst label="出来事の数え方">{ruleNote}</InfoTip>}</div>
    {split && <p className="lo-note">HubSpot の応募は有料・無料に分けられません。</p>}
    <table className="lt-weeks" aria-label="週ごとの数字と出来事"><thead><tr><th scope="col">週</th><th scope="col" className="lt-n">応募（HubSpot）</th><th scope="col" className="lt-n">課金</th><th scope="col" className="lt-n">閲覧</th><th scope="col" className="lt-n">クリック</th><th scope="col" className="lt-n">応募開始</th><th scope="col" className="lt-n">応募（媒体）</th><th scope="col">出来事</th></tr></thead>
      <tbody>{shownWeeks.map(week => { const found = eventsOf(events, week); return <tr key={week.start} className={found.length > 0 ? 'lt-has-event' : undefined}>
        <th scope="row">{md(week.start)}</th><td className="lt-n">{num(week.hubspotApplications)}</td><td className="lt-n">{yen(billingOf(week))}</td><td className="lt-n">{num(sliceOf(week)?.impressions ?? null)}</td><td className="lt-n">{num(sliceOf(week)?.clicks ?? null)}</td>
        <td className="lt-n">{num(sliceOf(week)?.apply_starts ?? null)}{rateSub(percentOf(sliceOf(week)?.apply_starts, sliceOf(week)?.clicks))}</td>
        <td className="lt-n">{num(sliceOf(week)?.applications ?? null)}{rateSub(percentOf(sliceOf(week)?.applications, sliceOf(week)?.apply_starts))}</td>
        <td className="lt-ev">{found.map(event => <button key={event.id} type="button" className="lt-ev-button jc-open" aria-pressed={event.id === selected?.id} onClick={() => { onSelect(event.id === selected?.id ? null : event.id); }}><span className="lt-ev-date">{md(event.date)}</span>{event.title}</button>)}</td></tr>; })}</tbody></table>
    {outside.length > 0 && <table className="lt-weeks lt-outside" aria-label="掲載期間の外の出来事"><tbody><tr className="lt-has-event"><th scope="row">掲載期間の外</th><td className="lt-ev">{outside.map(event => <button key={event.id} type="button" className="lt-ev-button jc-open" aria-pressed={event.id === selected?.id} onClick={() => { onSelect(event.id === selected?.id ? null : event.id); }}><span className="lt-ev-date">{md(event.date)}</span>{event.title}</button>)}</td></tr></tbody></table>}
    {weeks.length > TABLE_WEEKS && <p className="lo-more-events"><span>{allWeeks ? `${String(weeks.length)}週すべてを表示しています。` : `新しい週から${String(TABLE_WEEKS)}週を表示しています（全${String(weeks.length)}週）。`}</span><button type="button" className="jc-open" onClick={() => { setAllWeeks(!allWeeksOpen); }}>{allWeeksOpen ? '新しい週だけにする ▴' : 'すべての週を出す ▾'}</button></p>}
    <p className="lo-note">「—」はデータを取れていない週です。応募開始は、記録を始めた週から出ます。応募開始の下の数字は応募開始率（開始÷クリック）、応募（媒体）の下の数字は応募完了率（応募÷開始）です。出来事を押すと、変更の中身が下に開きます。</p>
    {detail}
  </div>;
}
