import { useState } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { mediaLabel } from './hubspotListings';
import type { HubSpotListing } from './hubspotListings';
import type { HrhPerformanceCollection } from './hrhPerformanceModel';
import { weekStart } from './dealSummaryModel';
import { ChoiceSwitch } from './StatusSwitch';
import { formatDay } from './timelineModel';

/** 案件ページの「媒体ごと」。AirWork と HRハッカーの週ごとの実績を、媒体ごとに足して見せる。 */
type Media = 'airwork' | 'hrh';
const MEDIA: readonly Media[] = ['airwork', 'hrh'];
const COLOR: Record<Media, string> = { airwork: '#c2571a', hrh: '#1f6f8b' };
type Key = 'impressions' | 'clicks' | 'apply_starts' | 'applications' | 'cost_yen';
const KEYS: readonly Key[] = ['impressions', 'clicks', 'apply_starts', 'applications', 'cost_yen'];
/** 足した数と、その数を持たない求人の週があったか。 */
interface Sum { value: number | null; partial: boolean }
type Window = Record<Key, Sum>;
const empty = (): Window => ({ impressions: { value: null, partial: false }, clicks: { value: null, partial: false }, apply_starts: { value: null, partial: false }, applications: { value: null, partial: false }, cost_yen: { value: null, partial: false } });

export interface MediaWeeks {
  /** 週の初め（月曜）。両方の媒体の週を合わせて古い順。 */
  weeks: string[];
  byMedia: Partial<Record<Media, Map<string, Window>>>;
}

/** 求人ごとの週の実績を、媒体ごと・週ごとに足す。媒体の週の区切りが違っても、週の初め（月曜）でそろえる。 */
export function mediaWeeks(rows: readonly Pick<HubSpotListing, 'id' | 'media'>[], perf: ReadonlyMap<string, HrhPerformanceCollection | undefined>): MediaWeeks {
  const byMedia: MediaWeeks['byMedia'] = {};
  const weeks = new Set<string>();
  for (const row of rows) {
    if (row.media !== 'airwork' && row.media !== 'hrh') continue;
    const collection = perf.get(row.id);
    if (!collection) continue;
    const map = byMedia[row.media] ?? new Map<string, Window>();
    byMedia[row.media] = map;
    for (const week of collection.rows) {
      const key = weekStart(week.period_start);
      weeks.add(key);
      const sum = map.get(key) ?? empty();
      for (const k of KEYS) {
        const v = week[k];
        if (v == null) sum[k].partial = true;
        else sum[k].value = (sum[k].value ?? 0) + v;
      }
      map.set(key, sum);
    }
  }
  return { weeks: [...weeks].sort(), byMedia };
}

/** 週の初めが from〜to（両端を含む）の週を足す。from が null なら最初から。 */
export function mediaTotal(data: MediaWeeks, media: Media, from: string | null, to: string | null): Window | null {
  const map = data.byMedia[media];
  if (!map) return null;
  const total = empty();
  for (const [week, sum] of map) {
    if ((from && week < from) || (to && week > to)) continue;
    for (const k of KEYS) {
      if (sum[k].value !== null) total[k].value = (total[k].value ?? 0) + sum[k].value;
      if (sum[k].partial) total[k].partial = true;
    }
  }
  return total;
}

const num = (v: number | null) => v === null ? '—' : Math.round(v).toLocaleString('ja-JP');
const yen = (v: number | null) => v === null ? '—' : `¥${Math.round(v).toLocaleString('ja-JP')}`;
const pct = (v: number | null) => v === null ? '—' : `${v.toFixed(1)}%`;
const ratio = (top: number | null, bottom: number | null) => top === null || !bottom ? null : top / bottom;

const CHARTS: readonly { key: Key; label: string; yen?: boolean }[] = [
  { key: 'impressions', label: '閲覧' }, { key: 'clicks', label: 'クリック' }, { key: 'applications', label: '応募（媒体）' }, { key: 'cost_yen', label: '課金', yen: true },
];

function weeklyOption(data: MediaWeeks, chart: typeof CHARTS[number]): EChartsCoreOption {
  const shown = MEDIA.filter(m => data.byMedia[m]);
  return {
    animation: false,
    aria: { enabled: true, description: `${chart.label}の週ごとの推移（媒体ごと）` },
    grid: { left: 52, right: 12, top: 28, bottom: 24 },
    legend: { top: 0, right: 0, itemWidth: 14, textStyle: { fontSize: 11 } },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (v: unknown) => v == null ? '—' : chart.yen ? yen(Number(v)) : num(Number(v)) },
    xAxis: { type: 'category', data: data.weeks.map(w => formatDay(w).slice(5)), axisLabel: { fontSize: 10 } },
    yAxis: { type: 'value', min: 0, axisLabel: { fontSize: 10, formatter: (v: number) => chart.yen ? `¥${Math.round(v / 1000).toLocaleString('ja-JP')}千` : v.toLocaleString('ja-JP') } },
    series: shown.map(m => ({ type: 'line', name: mediaLabel(m), connectNulls: false, symbolSize: 4, itemStyle: { color: COLOR[m] }, lineStyle: { color: COLOR[m] }, data: data.weeks.map(w => data.byMedia[m]?.get(w)?.[chart.key].value ?? null) })),
  };
}

function totalOption(totals: Partial<Record<Media, Window>>, chart: typeof CHARTS[number]): EChartsCoreOption {
  const shown = MEDIA.filter(m => totals[m]);
  return {
    animation: false,
    aria: { enabled: true, description: `${chart.label}の合計（媒体ごと）` },
    grid: { left: 84, right: 72, top: 4, bottom: 4 },
    xAxis: { type: 'value', show: false, min: 0 },
    yAxis: { type: 'category', data: shown.map(m => mediaLabel(m)), inverse: true, axisTick: { show: false }, axisLine: { show: false }, axisLabel: { fontSize: 12 } },
    series: [{ type: 'bar', barWidth: 16, data: shown.map(m => ({ value: totals[m]?.[chart.key].value ?? 0, itemStyle: { color: COLOR[m] } })), label: { show: true, position: 'right', fontSize: 11, formatter: (item: { value?: unknown }) => chart.yen ? yen(Number(item.value)) : num(Number(item.value)) } }],
  };
}

type View = 'weekly' | 'contract' | 'all';

export function MediaPerformance({ rows, perf, contract, today }: { rows: readonly Pick<HubSpotListing, 'id' | 'media'>[]; perf: ReadonlyMap<string, HrhPerformanceCollection | undefined>; contract: { start: string | null; end: string | null }; today: string }) {
  const [view, setView] = useState<View>('contract');
  const data = mediaWeeks(rows, perf);
  const present = MEDIA.filter(m => data.byMedia[m]);
  if (!present.length) return <p className="ds-note">AirWork・HRハッカーの週ごとの実績がある求人がありません。</p>;
  const from = view === 'contract' ? contract.start && weekStart(contract.start) : null;
  const to = view === 'contract' ? contract.end && contract.end < today ? contract.end : today : null;
  const totals: Partial<Record<Media, Window>> = {};
  for (const m of present) { const t = mediaTotal(data, m, from, to); if (t) totals[m] = t; }
  const column = (m: Media | 'sum') => {
    const pick = (k: Key): Sum => {
      if (m !== 'sum') return totals[m]?.[k] ?? { value: null, partial: false };
      const parts = present.map(x => totals[x]?.[k]);
      const values = parts.flatMap(p => p?.value == null ? [] : [p.value]);
      return { value: values.length ? values.reduce((a, b) => a + b, 0) : null, partial: parts.some(p => !p || p.partial || p.value === null) };
    };
    const w = Object.fromEntries(KEYS.map(k => [k, pick(k)])) as Window;
    return [
      { label: '閲覧', text: num(w.impressions.value), partial: w.impressions.partial },
      { label: 'クリック', text: num(w.clicks.value), partial: w.clicks.partial },
      { label: 'クリック率', text: pct(ratio(w.clicks.value, w.impressions.value) === null ? null : (ratio(w.clicks.value, w.impressions.value) ?? 0) * 100), partial: w.clicks.partial || w.impressions.partial },
      { label: '応募開始', text: num(w.apply_starts.value), partial: w.apply_starts.partial },
      { label: '応募開始率', text: pct(ratio(w.apply_starts.value, w.clicks.value) === null ? null : (ratio(w.apply_starts.value, w.clicks.value) ?? 0) * 100), partial: w.apply_starts.partial || w.clicks.partial },
      { label: '応募（媒体）', text: num(w.applications.value), partial: w.applications.partial },
      { label: '課金', text: yen(w.cost_yen.value), partial: w.cost_yen.partial },
      { label: 'クリック1回の課金', text: yen(ratio(w.cost_yen.value, w.clicks.value)), partial: w.cost_yen.partial || w.clicks.partial },
      { label: '応募1件あたり（媒体）', text: yen(ratio(w.cost_yen.value, w.applications.value)), partial: w.cost_yen.partial || w.applications.partial },
    ];
  };
  const columns: (Media | 'sum')[] = present.length > 1 ? [...present, 'sum'] : present;
  const cells = columns.map(column);
  const range = view === 'contract'
    ? contract.start ? `契約期間 ${formatDay(contract.start)}〜${contract.end ? formatDay(contract.end) : '満了日なし'}${contract.end && contract.end > today ? `（${formatDay(today)} まで）` : ''}` : null
    : view === 'all' && data.weeks.length ? `今まで（${formatDay(data.weeks[0] ?? '')} の週から）` : null;
  return <div className="mp-root">
    <div className="mp-head"><ChoiceSwitch label="期間" value={view} options={[{ key: 'contract', label: '契約期間の合計' }, { key: 'all', label: '今までの合計' }, { key: 'weekly', label: '1週間ごと' }]} onChange={setView} />{range && <span className="ds-note">{range}</span>}</div>
    {view === 'contract' && !contract.start ? <p className="ds-note">この案件の契約開始日が分からないため、契約期間の合計は出せません。「契約・成果」で契約開始日を入れると出ます。</p>
      : view === 'weekly' ? <div className="mp-grid">{CHARTS.map(chart => <div key={chart.key}><p className="mp-label">{chart.label}（週）</p><EChart option={weeklyOption(data, chart)} testId={`mp-weekly-${chart.key}`} height={180} renderer="svg" /></div>)}</div>
        : <>
          <div className="mp-grid">{CHARTS.map(chart => <div key={chart.key}><p className="mp-label">{chart.label}</p><EChart option={totalOption(totals, chart)} testId={`mp-total-${chart.key}`} height={24 + present.length * 28} renderer="svg" /></div>)}</div>
          <div className="jc-deal-table-scroll"><table className="jc-deal-table mp-table"><thead><tr><th>項目</th>{columns.map(c => <th key={c}>{c === 'sum' ? '合計' : mediaLabel(c)}</th>)}</tr></thead>
            <tbody>{(cells[0] ?? []).map((row, i) => <tr key={row.label}><th scope="row">{row.label}</th>{cells.map((col, j) => { const cell = col[i]; return <td key={columns[j]}>{cell?.text}{cell && cell.partial && cell.text !== '—' && <span className="mp-mark">※</span>}</td>; })}</tr>)}</tbody>
          </table></div>
        </>}
    <p className="ds-note">AirWork と HRハッカー（Indeed）の週ごとの実績を、この画面の求人で媒体ごとに足しています。{view === 'contract' ? '契約期間は、契約開始日を含む週から満了日（満了前は今日）までに始まった週を足します（境目の週は丸ごと入ります）。' : ''}閲覧は媒体で求人が表示された回数です。AirWork は有料広告の実績だけで、広告を出していない週の閲覧は入りません。※ は、その数が無い週がある求人を除いた合計です。</p>
  </div>;
}
