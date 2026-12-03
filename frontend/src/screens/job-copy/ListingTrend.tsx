import { useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { ChoiceSwitch } from './StatusSwitch';
import { addDays } from './timelineModel';
import { md } from './listingEventsModel';
import type { ListingEvent } from './listingEventsModel';
import type { Lifeline, LifelineWeek } from './lifelineModel';
import { InfoTip } from './InfoTip';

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
const yen = (value: number | null) => value === null ? '—' : `¥${Math.round(value).toLocaleString('ja-JP')}`;
const shade = (n: number | null, max: number) => n !== null && n > 0 ? { background: `rgba(13,110,122,${(Math.min(1, n / Math.max(1, max)) * 0.55).toFixed(2)})` } : undefined;
/** この週（月曜はじまり）に入る出来事。応募そのものは出来事に数えない。 */
const eventsOf = (events: readonly ListingEvent[], week: LifelineWeek) => events.filter(event => event.kind !== 'application' && event.date >= week.start && event.date <= addDays(week.start, 6));

/**
 * 推移：週ごとの応募のグラフ（累計・週ごと・表の3種類）と、週を縦に並べた「週ごとの数字と出来事」。
 * 応募は HubSpot に記録された応募日で数える。出来事を押すと、下に詳細（detail）が開く。
 */
export function ListingTrend({ lifeline, events, noApplications, selectedId, onSelect, detail, ruleNote }: {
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
  const weeks = useMemo(() => lifeline?.weeks ?? [], [lifeline]);
  const recent = weeks.slice(-RECENT_WEEKS);
  const cumulative = useMemo(() => weeks.reduce<(number | null)[]>((list, week) => [...list, week.hubspotApplications === null ? null : (list.at(-1) ?? 0) + week.hubspotApplications], []), [weeks]);
  if (!lifeline) return <p className="lo-note" role="status">掲載の開始日が分からないため、週ごとの推移は出せません。</p>;
  const hasCounts = weeks.some(week => week.hubspotApplications !== null);
  const shownFrom = (mode === 'cumulative' ? weeks[0]?.start : recent[0]?.start) ?? '';
  const lines = events.filter(event => event.kind !== 'application' && event.date >= shownFrom);
  const eventNote = lines.length > 0 ? <p className="lt-events">{lines.slice(-LINE_MAX).map(event => <span key={event.id}>▲ {md(event.date)} {event.title}</span>)}{lines.length > LINE_MAX ? <span>（ほか{String(lines.length - LINE_MAX)}件は下の表で見られます）</span> : null}</p> : null;
  const todayLabel = lifeline.todayIndex !== null ? md(weeks[lifeline.todayIndex]?.start ?? '') : null;

  const cumulativeOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `応募の累計。いまは${String(cumulative.filter(value => value !== null).at(-1) ?? 0)}件` },
    grid: { left: 40, right: 64, top: 28, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: weeks.map(week => md(week.start)), axisLabel: { fontSize: 11 } },
    yAxis: { type: 'value', minInterval: 1, min: 0 },
    series: [{
      type: 'line', name: '応募の累計', data: cumulative, symbolSize: 6, lineStyle: { width: 3, color: LINE }, itemStyle: { color: LINE },
      endLabel: { show: true, formatter: (item: { value?: unknown }) => `${String(item.value)}件`, fontWeight: 700, fontSize: 14, color: LINE },
      ...(todayLabel && lifeline.todayIndex !== null ? { markLine: { silent: true, symbol: 'none', animation: false, lineStyle: { color: TODAY, width: 1.5, type: 'solid' }, label: { show: true, position: 'end', formatter: '今日', color: TODAY, fontSize: 12 }, data: [{ xAxis: lifeline.todayIndex }] } } : {}),
    }],
  };
  const maxWeek = Math.max(0, ...recent.map(week => week.hubspotApplications ?? 0));
  const weeklyOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: '週ごとの応募件数' },
    grid: { left: 36, right: 8, top: 24, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, axisPointer: { type: 'shadow' }, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: recent.map(week => md(week.start)), axisLabel: { fontSize: 11 } },
    yAxis: { type: 'value', minInterval: 1, min: 0, max: Math.max(5, maxWeek + 2) },
    series: [{
      type: 'bar', name: '応募', data: recent.map(week => week.hubspotApplications), barWidth: '55%', itemStyle: { color: BAR },
      label: { show: true, position: 'top', fontSize: 13, fontWeight: 700, formatter: (item: { value?: unknown }) => Number(item.value) > 0 ? String(item.value) : '' },
    }],
  };

  const maxOf = (pick: (week: LifelineWeek) => number | null) => Math.max(0, ...recent.map(week => pick(week) ?? 0));
  const metrics: { label: string; pick: (week: LifelineWeek) => number | null; text: (value: number | null) => string }[] = [
    { label: '応募（HubSpot）', pick: week => week.hubspotApplications, text: num },
    { label: `応募（${lifeline.mediaLabel}の週次実績）`, pick: week => week.mediaApplications, text: num },
    { label: '閲覧', pick: week => week.impressions, text: num },
    { label: 'クリック', pick: week => week.clicks, text: num },
    { label: '課金', pick: week => week.billing, text: yen },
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

  return <div className="lt-trend">
    <div className="lt-head"><h2>週ごとの応募</h2>
      <ChoiceSwitch label="グラフの見かた" value={mode} onChange={setMode} options={[{ key: 'cumulative', label: '累計' }, { key: 'weekly', label: '週ごと' }, { key: 'table', label: '表' }]} /></div>
    {lifeline.applicationCutoff && <p className="lo-note">HubSpot応募の集計基準日 {lifeline.applicationCutoff.replaceAll('-', '/')}</p>}
    {mode !== 'table' && !hasCounts ? <p className="lo-note" role="status">{noApplications ?? '応募日別の件数を取得できませんでした。'}</p>
      : mode === 'cumulative' ? <><EChart option={cumulativeOption} testId="lt-applications" height={260} renderer="svg" /><p className="lo-note">掲載開始（{md(weeks[0]?.start ?? '')} の週）からの累計です。</p>{eventNote}</>
      : mode === 'weekly' ? <><EChart option={weeklyOption} testId="lt-applications" height={260} renderer="svg" /><p className="lo-note">直近{String(recent.length)}週の応募です。</p>{eventNote}</>
      : <><div className="lt-heat-scroll"><table className="lt-heat" aria-label="週ごとの応募・閲覧・クリック・課金">
        <thead><tr><th scope="col"><span className="jc-visually-hidden">項目</span></th>{recent.map(week => <th key={week.start} scope="col">{md(week.start)}</th>)}</tr></thead>
        <tbody>
          {metrics.map(metric => { const max = maxOf(metric.pick); return <tr key={metric.label}><th scope="row">{metric.label}</th>{recent.map(week => { const value = metric.pick(week); return <td key={week.start} style={shade(value, max)}>{metric.text(value)}</td>; })}</tr>; })}
          <tr className="lt-heat-events"><th scope="row">出来事</th>{recent.map(week => { const found = eventsOf(events, week); return <td key={week.start} title={found.map(event => event.title).join('\n')}>{found.length > 0 ? <span aria-label={`出来事 ${String(found.length)}件：${found.map(event => event.title).join('、')}`}>▲</span> : ''}</td>; })}</tr>
        </tbody></table></div>{eventNote}</>}
    <div className="lt-head lt-head-week"><h2>週ごとの数字と出来事<small>新しい週が上</small></h2>{ruleNote && <InfoTip className="jc-infotip-left" iconFirst label="出来事の数え方">{ruleNote}</InfoTip>}</div>
    <table className="lt-weeks" aria-label="週ごとの数字と出来事"><thead><tr><th scope="col">週</th><th scope="col" className="lt-n">応募</th><th scope="col" className="lt-n">課金</th><th scope="col" className="lt-n">閲覧</th><th scope="col" className="lt-n">クリック</th><th scope="col">出来事</th></tr></thead>
      <tbody>{shownWeeks.map(week => { const found = eventsOf(events, week); return <tr key={week.start} className={found.length > 0 ? 'lt-has-event' : undefined}>
        <th scope="row">{md(week.start)}</th><td className="lt-n">{num(week.hubspotApplications)}</td><td className="lt-n">{yen(week.billing)}</td><td className="lt-n">{num(week.impressions)}</td><td className="lt-n">{num(week.clicks)}</td>
        <td className="lt-ev">{found.map(event => <button key={event.id} type="button" className="lt-ev-button jc-open" aria-pressed={event.id === selected?.id} onClick={() => { onSelect(event.id === selected?.id ? null : event.id); }}><span className="lt-ev-date">{md(event.date)}</span>{event.title}</button>)}</td></tr>; })}</tbody></table>
    {outside.length > 0 && <table className="lt-weeks lt-outside" aria-label="掲載期間の外の出来事"><tbody><tr className="lt-has-event"><th scope="row">掲載期間の外</th><td className="lt-ev">{outside.map(event => <button key={event.id} type="button" className="lt-ev-button jc-open" aria-pressed={event.id === selected?.id} onClick={() => { onSelect(event.id === selected?.id ? null : event.id); }}><span className="lt-ev-date">{md(event.date)}</span>{event.title}</button>)}</td></tr></tbody></table>}
    {weeks.length > TABLE_WEEKS && <p className="lo-more-events"><span>{allWeeks ? `${String(weeks.length)}週すべてを表示しています。` : `新しい週から${String(TABLE_WEEKS)}週を表示しています（全${String(weeks.length)}週）。`}</span><button type="button" className="jc-open" onClick={() => { setAllWeeks(!allWeeksOpen); }}>{allWeeksOpen ? '新しい週だけにする ▴' : 'すべての週を出す ▾'}</button></p>}
    <p className="lo-note">「—」はデータを取れていない週です。出来事を押すと、変更の中身が下に開きます。</p>
    {detail}
  </div>;
}
