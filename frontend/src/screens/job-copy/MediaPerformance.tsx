import { useEffect, useRef } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { mediaLabel } from './hubspotListings';
import type { HubSpotListing } from './hubspotListings';
import type { HrhPerformanceCollection } from './hrhPerformanceModel';
import { weekStart } from './dealSummaryModel';
import { ChoiceSwitch } from './StatusSwitch';
import { addDays, formatDay } from './timelineModel';
import { isIsoDay, useDealViewChoice, useDealViewList, useDealViewText } from './dealViewState';

/** 案件ページの「媒体ごと」。AirWork と HRハッカーの週ごとの実績を、媒体ごとに足して見せる。 */
type Media = 'airwork' | 'hrh';
/** 並びは HRハッカー → AirWork。 */
const MEDIA: readonly Media[] = ['hrh', 'airwork'];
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
    // 数字が無い（その期間に実績の週が無い・項目が空）ときは 0 ではなく「—」（下の表と同じ）。
    series: [{ type: 'bar', barWidth: 16, data: shown.map(m => ({ value: totals[m]?.[chart.key].value ?? 0, itemStyle: { color: COLOR[m] } })), label: { show: true, position: 'right', fontSize: 11, formatter: (item: { dataIndex: number }) => { const v = totals[shown[item.dataIndex] ?? 'hrh']?.[chart.key].value ?? null; return chart.yen ? yen(v) : num(v); } } }],
  };
}

/** 職種ごとの合計の横棒。媒体ごとに積み上げる。 */
function occupationOption(groups: readonly OccupationTotal[], chart: typeof CHARTS[number]): EChartsCoreOption {
  return {
    animation: false,
    aria: { enabled: true, description: `${chart.label}の合計（職種ごと、媒体ごとに積み上げ）` },
    grid: { left: 8, right: 72, top: 24, bottom: 4, containLabel: true },
    legend: { top: 0, right: 0, itemWidth: 14, textStyle: { fontSize: 11 } },
    tooltip: { trigger: 'axis', axisPointer: { type: 'shadow' }, confine: true, valueFormatter: (v: unknown) => v == null ? '—' : chart.yen ? yen(Number(v)) : num(Number(v)) },
    xAxis: { type: 'value', show: false, min: 0 },
    yAxis: { type: 'category', data: groups.map(g => g.name), inverse: true, axisTick: { show: false }, axisLine: { show: false }, axisLabel: { fontSize: 11, width: 120, overflow: 'truncate' } },
    series: MEDIA.map((m, i) => ({
      type: 'bar', name: mediaLabel(m), stack: 'media', barWidth: 14, itemStyle: { color: COLOR[m] },
      data: groups.map(g => g.totals[m]?.[chart.key].value ?? 0),
      // 合計の数は一番右の棒にだけ付ける。
      label: i === MEDIA.length - 1 ? { show: true, position: 'right', fontSize: 11, formatter: (item: { dataIndex: number }) => { const sum = groups[item.dataIndex]?.sum[chart.key] ?? null; return chart.yen ? yen(sum) : num(sum); } } : { show: false },
    })),
  };
}

const STEPS: readonly { key: Key; label: string }[] = [{ key: 'impressions', label: '閲覧' }, { key: 'clicks', label: 'クリック' }, { key: 'apply_starts', label: '応募開始' }, { key: 'applications', label: '応募' }];
const RATE_LABELS = ['クリック率', '応募開始率', '応募率'];
/** 閲覧 → クリック → 応募開始 → 応募 の縦棒。棒の間に、次の段へ進んだ割合を置く。 */
function funnelOption(w: Window, color: string): EChartsCoreOption {
  const values = STEPS.map(step => w[step.key].value);
  const categories = STEPS.flatMap((step, i) => i === 0 ? [step.label] : [RATE_LABELS[i - 1] ?? '', step.label]);
  // 目盛りは桁ごと。0 は棒を出さず、数だけ書く。
  const bar = (v: number | null) => v !== null && v > 0 ? v : null;
  const bars = STEPS.flatMap((_, i) => i === 0 ? [bar(values[0] ?? null)] : [null, bar(values[i] ?? null)]);
  const rates = STEPS.flatMap((_, i) => {
    if (i === 0) return [null];
    const top = values[i] ?? null; const bottom = values[i - 1] ?? null;
    const r = ratio(top, bottom);
    // 両隣の棒の真ん中あたりの高さに置く。
    const a = bar(bottom) ?? 1; const b = bar(top) ?? 1;
    return [r === null ? null : { value: Math.sqrt(a * b), rate: r * 100 }, null];
  });
  return {
    animation: false,
    aria: { enabled: true, description: '閲覧・クリック・応募開始・応募の数と、それぞれの段へ進んだ割合' },
    grid: { left: 8, right: 8, top: 28, bottom: 24, containLabel: true },
    xAxis: { type: 'category', data: categories, axisTick: { show: false }, axisLabel: { fontSize: 11, interval: 0, formatter: (label: string) => RATE_LABELS.includes(label) ? '' : label } },
    yAxis: { type: 'log', min: 0.5, logBase: 10, axisLabel: { fontSize: 10, formatter: (v: number) => v < 1 ? '' : v.toLocaleString('ja-JP') }, splitLine: { lineStyle: { color: '#eef1f4' } } },
    tooltip: { show: false },
    series: [
      { type: 'bar', barWidth: '70%', itemStyle: { color }, data: bars, label: { show: true, position: 'top', fontSize: 11, color: '#243746', formatter: (item: { dataIndex: number }) => { const step = Math.ceil(item.dataIndex / 2); return num(values[step] ?? null); } } },
      { type: 'scatter', symbolSize: 0, data: rates.map(r => r ? r.value : null), label: { show: true, position: 'inside', fontSize: 11, color: '#5b6b78', formatter: (item: { dataIndex: number }) => { const r = rates[item.dataIndex]; return r ? `→ ${r.rate.toFixed(1)}%` : ''; } } },
    ],
  };
}

/** 求人の職種。HRハッカーは本文の「Indeed表示職種名」、AirWork は項目「職種」（サーバの職種の区分と同じ順で読む）。 */
export const occupationOf = (row: Pick<HubSpotListing, 'summary'>) => { const text = (row.summary?.occupation ?? row.summary?.job_kind)?.trim(); return text !== undefined && text !== '' ? text : NO_OCCUPATION; };
const NO_OCCUPATION = '職種なし';
interface OccupationTotal { name: string; listings: number; /** 週ごとの実績がある求人の数（合計に入る求人）。 */ withPerf: number; totals: Partial<Record<Media, Window>>; sum: Record<Key, number | null> }

type View = 'contract' | 'all' | 'thisMonth' | 'lastMonth' | 'custom' | 'weekly';
const VIEWS: readonly { key: View; label: string }[] = [
  { key: 'contract', label: '契約期間の合計' }, { key: 'all', label: '今までの合計' }, { key: 'thisMonth', label: '今月' }, { key: 'lastMonth', label: '先月' }, { key: 'custom', label: '期間を指定' }, { key: 'weekly', label: '1週間ごと' },
];
/** その月の 1 日と末日（YYYY-MM-DD）。offset は 0 = 今月、-1 = 先月。 */
function monthRange(today: string, offset: number): { from: string; to: string } {
  const [y = 0, m = 1] = today.split('-').map(Number);
  const first = new Date(Date.UTC(y, m - 1 + offset, 1));
  const last = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0));
  const iso = (d: Date) => d.toISOString().slice(0, 10);
  return { from: iso(first), to: iso(last) };
}

/** 職種を複数選ぶ欄。何も選んでいなければ「すべての職種」。 */
function OccupationPicker({ names, counts, total, picked, onChange }: { names: readonly string[]; counts: ReadonlyMap<string, number>; total: number; picked: readonly string[]; onChange: (next: string[]) => void }) {
  const box = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    const close = (event: MouseEvent) => { const host = box.current; if (host?.open && event.target instanceof Node && !host.contains(event.target)) host.open = false; };
    document.addEventListener('mousedown', close);
    return () => { document.removeEventListener('mousedown', close); };
  }, []);
  const label = picked.length === 0 ? `すべての職種（${String(total)}件）` : picked.length === 1 ? `${picked[0] ?? ''}（${String(counts.get(picked[0] ?? '') ?? 0)}件）` : `${String(picked.length)}つの職種（${String(picked.reduce((sum, name) => sum + (counts.get(name) ?? 0), 0))}件）`;
  const toggle = (name: string) => { onChange(picked.includes(name) ? picked.filter(x => x !== name) : names.filter(x => x === name || picked.includes(x))); };
  return <div className="mp-occupation"><span>職種</span><details ref={box} className="mp-pick">
    <summary title={picked.join('、')}>{label}</summary>
    <div className="mp-pick-list" role="group" aria-label="職種を選ぶ（複数選べます）">
      <label className="mp-pick-all"><input type="checkbox" checked={picked.length === 0} onChange={() => { onChange([]); }} />すべての職種（{String(total)}件）</label>
      {names.map(name => <label key={name}><input type="checkbox" checked={picked.includes(name)} onChange={() => { toggle(name); }} />{name}（{String(counts.get(name) ?? 0)}件）</label>)}
    </div>
  </details></div>;
}
type Row = Pick<HubSpotListing, 'id' | 'media' | 'summary'>;

export function MediaPerformance({ viewOwner = 'none', rows: allRows, perf, contract, today }: { /** URL に残す状態の持ち主（案件 ID など）。 */ viewOwner?: string; rows: readonly Row[]; perf: ReadonlyMap<string, HrhPerformanceCollection | undefined>; contract: { start: string | null; end: string | null }; today: string }) {
  // 選んだ期間・媒体・職種は URL に残す（タブの行き来・戻る・再読み込みで同じ状態に戻る）。
  const [view, setView] = useDealViewChoice<View>(viewOwner, 'ds_mp', 'contract', VIEWS.map(item => item.key));
  const [occupations, setOccupations] = useDealViewList(viewOwner, 'ds_occ');
  const [customFrom, setCustomFrom] = useDealViewText(viewOwner, 'ds_mfrom', isIsoDay);
  const [customTo, setCustomTo] = useDealViewText(viewOwner, 'ds_mto', isIsoDay);
  const [mediaFilter, setMediaFilter] = useDealViewChoice<'all' | Media>(viewOwner, 'ds_mpm', 'all', ['all', 'hrh', 'airwork']);
  const mediaRows = allRows.filter(row => (row.media === 'airwork' || row.media === 'hrh') && (mediaFilter === 'all' || row.media === mediaFilter));
  const mediaSwitch = <ChoiceSwitch label="媒体" value={mediaFilter} options={[{ key: 'all', label: 'すべての媒体' }, { key: 'hrh', label: 'HRハッカー' }, { key: 'airwork', label: 'AirWork' }]} onChange={setMediaFilter} />;
  const counts = new Map<string, number>();
  for (const row of mediaRows) counts.set(occupationOf(row), (counts.get(occupationOf(row)) ?? 0) + 1);
  const names = [...counts].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0], 'ja')).map(([name]) => name);
  const picked = occupations.filter(name => counts.has(name));
  const rows = picked.length === 0 ? mediaRows : mediaRows.filter(row => picked.includes(occupationOf(row)));
  const data = mediaWeeks(rows, perf);
  // 週ごとの実績が 1 週も無い求人（取り込めていない・読めない）は合計に入らない。数を出して黙って外さない。
  const noPerf = rows.filter(row => (row.media === 'airwork' || row.media === 'hrh') && (perf.get(row.id)?.rows.length ?? 0) === 0);
  const noPerfText = noPerf.length ? `週ごとの実績が無い求人 ${String(noPerf.length)}件（${MEDIA.flatMap(m => { const n = noPerf.filter(row => row.media === m).length; return n ? [`${mediaLabel(m)} ${String(n)}件`] : []; }).join('・')}）は、合計に入っていません。` : null;
  const present = MEDIA.filter(m => data.byMedia[m]);
  const occupationSelect = names.length > 1 && <OccupationPicker names={names} counts={counts} total={mediaRows.length} picked={picked} onChange={setOccupations} />;
  if (!present.length) return <div className="mp-root"><div className="mp-head">{mediaSwitch}{occupationSelect}</div><p className="ds-note">{picked.length === 0 ? '' : `「${picked.join('」「')}」の求人に、`}AirWork・HRハッカーの週ごとの実績がある求人がありません。</p></div>;
  // 足す週の範囲（週の始まり＝月曜で比べる）。契約期間・期間を指定は、その期間にかかる週を丸ごと足す。
  // 今月・先月は、週の始まりがその月に入る週だけを足す（月をまたぐ週を今月と先月の両方に数えない）。
  const month = view === 'thisMonth' ? monthRange(today, 0) : view === 'lastMonth' ? monthRange(today, -1) : null;
  const customReady = customFrom !== '' && customTo !== '' && customFrom <= customTo;
  const from = view === 'contract' ? contract.start && weekStart(contract.start) : month ? month.from : view === 'custom' ? customReady ? weekStart(customFrom) : null : null;
  const to = view === 'contract' ? contract.end && contract.end < today ? contract.end : today : month ? month.to : view === 'custom' ? customReady ? customTo : null : null;
  const totals: Partial<Record<Media, Window>> = {};
  for (const m of present) { const t = mediaTotal(data, m, from, to); if (t) totals[m] = t; }
  const windows = new Map<Media | 'sum', Window>();
  const column = (m: Media | 'sum') => {
    const pick = (k: Key): Sum => {
      if (m !== 'sum') return totals[m]?.[k] ?? { value: null, partial: false };
      const parts = present.map(x => totals[x]?.[k]);
      const values = parts.flatMap(p => p?.value == null ? [] : [p.value]);
      // その期間に週が 1 つも無い媒体（値も空も無い）は ※ の理由にしない。空の週があった媒体だけ ※ にする。
      return { value: values.length ? values.reduce((a, b) => a + b, 0) : null, partial: parts.some(p => p?.partial === true) };
    };
    const w = Object.fromEntries(KEYS.map(k => [k, pick(k)])) as Window;
    windows.set(m, w);
    return [
      { label: '閲覧', text: num(w.impressions.value), partial: w.impressions.partial },
      { label: 'クリック', text: num(w.clicks.value), partial: w.clicks.partial },
      { label: 'クリック率', text: pct(ratio(w.clicks.value, w.impressions.value) === null ? null : (ratio(w.clicks.value, w.impressions.value) ?? 0) * 100), partial: w.clicks.partial || w.impressions.partial },
      { label: '応募開始', text: num(w.apply_starts.value), partial: w.apply_starts.partial },
      { label: '応募開始率', text: pct(ratio(w.apply_starts.value, w.clicks.value) === null ? null : (ratio(w.apply_starts.value, w.clicks.value) ?? 0) * 100), partial: w.apply_starts.partial || w.clicks.partial },
      { label: '応募（媒体）', text: num(w.applications.value), partial: w.applications.partial },
      { label: '応募率', text: pct(ratio(w.applications.value, w.apply_starts.value) === null ? null : (ratio(w.applications.value, w.apply_starts.value) ?? 0) * 100), partial: w.applications.partial || w.apply_starts.partial },
      { label: '課金', text: yen(w.cost_yen.value), partial: w.cost_yen.partial },
      { label: 'クリック1回の課金', text: yen(ratio(w.cost_yen.value, w.clicks.value)), partial: w.cost_yen.partial || w.clicks.partial },
      { label: '応募1件あたり（媒体）', text: yen(ratio(w.cost_yen.value, w.applications.value)), partial: w.cost_yen.partial || w.applications.partial },
    ];
  };
  // 職種ごとの合計（「すべての職種」で、職種が 2 つ以上あるときだけ）。
  const groups: OccupationTotal[] = picked.length !== 1 && names.length > 1 && view !== 'weekly' ? (picked.length === 0 ? names : picked).map(name => {
    const own = mediaRows.filter(row => occupationOf(row) === name);
    const d = mediaWeeks(own, perf);
    const totals: Partial<Record<Media, Window>> = {};
    for (const m of MEDIA) { const t = mediaTotal(d, m, from, to); if (t) totals[m] = t; }
    const sum = Object.fromEntries(KEYS.map(k => { const vs = MEDIA.flatMap(m => { const v = totals[m]?.[k].value; return v == null ? [] : [v]; }); return [k, vs.length ? vs.reduce((a, b) => a + b, 0) : null]; })) as Record<Key, number | null>;
    return { name, listings: own.length, withPerf: own.filter(row => (perf.get(row.id)?.rows.length ?? 0) > 0).length, totals, sum };
  }) : [];
  const columns: (Media | 'sum')[] = present.length > 1 ? [...present, 'sum'] : present;
  const cells = columns.map(column);
  // 実際に足した週（データのある週のうち範囲に入るもの）。
  const usedWeeks = data.weeks.filter(week => (!from || week >= from) && (!to || week <= to));
  const usedText = usedWeeks.length ? `足した週：${formatDay(usedWeeks[0] ?? '')}〜${formatDay(addDays(usedWeeks.at(-1) ?? '', 6))}（${String(usedWeeks.length)}週）` : '足せる週がありません';
  const periodText = view === 'contract'
    ? contract.start ? `契約期間 ${formatDay(contract.start)}〜${contract.end ? formatDay(contract.end) : '満了日なし'}${contract.end && contract.end > today ? `（${formatDay(today)} まで）` : ''}` : null
    : view === 'all' ? '今まで'
      : month ? `${view === 'thisMonth' ? '今月' : '先月'}（${formatDay(month.from)}〜${formatDay(month.to)}）`
        : view === 'custom' && customReady ? `${formatDay(customFrom)}〜${formatDay(customTo)}` : null;
  const range = view === 'weekly' || !periodText ? null : `${periodText}・${usedText}`;
  // 媒体ごとに入っている最新の週。週は月曜〜日曜。
  const latest = present.map(m => { const weeks = [...(data.byMedia[m]?.keys() ?? [])].sort(); const last = weeks[weeks.length - 1]; return last ? { m, last } : null; }).flatMap(x => x ? [x] : []);
  const weekText = (w: string) => `${formatDay(w).slice(5)}〜${formatDay(addDays(w, 6)).slice(5)}`;
  const sameLatest = latest.every(x => x.last === latest[0]?.last);
  const latestText = !latest.length ? null : sameLatest ? weekText(latest[0]?.last ?? '') : latest.map(x => `${mediaLabel(x.m)} ${weekText(x.last)}`).join('・');
  return <div className="mp-root">
    {latestText && <p className="ds-note mp-week-note">週は月曜〜日曜で区切っています。入っている最新の週：{latestText}</p>}
    <div className="mp-head"><ChoiceSwitch label="期間" value={view} options={VIEWS} onChange={setView} />{mediaSwitch}{occupationSelect}</div>
    {view === 'custom' && <div className="mp-custom"><input type="date" aria-label="期間の始まりの日" value={customFrom} max={customTo || today} onChange={event => { setCustomFrom(event.target.value); }} /><span aria-hidden="true">〜</span><input type="date" aria-label="期間の終わりの日" value={customTo} min={customFrom || undefined} max={today} onChange={event => { setCustomTo(event.target.value); }} /></div>}
    {range && <p className="ds-note mp-range">{range}</p>}
    {noPerfText && view !== 'weekly' && <p className="ds-note mp-range">{noPerfText}</p>}
    {view === 'contract' && !contract.start ? <p className="ds-note">この案件の契約開始日が分からないため、契約期間の合計は出せません。「契約・成果」で契約開始日を入れると出ます。</p>
      : view === 'contract' && contract.start && contract.start > today ? <p className="ds-note">契約は {formatDay(contract.start)} に始まります。まだ契約期間の数字はありません。前の実績は「今までの合計」で見られます。</p>
      : view === 'custom' && !customReady ? <p className="ds-note">{customFrom !== '' && customTo !== '' ? '始まりの日を、終わりの日より前にしてください。' : '始まりと終わりの日を選ぶと、その期間にかかる週を足して出します。'}</p>
      : view !== 'weekly' && usedWeeks.length === 0 ? <p className="ds-note">この期間に、AirWork・HRハッカーの週ごとの実績が入っている週がありません。</p>
      : view === 'weekly' ? <div className="mp-grid">{CHARTS.map(chart => <div key={chart.key}><p className="mp-label">{chart.label}（週）</p><EChart option={weeklyOption(data, chart)} testId={`mp-weekly-${chart.key}`} height={180} renderer="svg" /></div>)}</div>
        : <>
          <div className="mp-grid">{CHARTS.map(chart => <div key={chart.key}><p className="mp-label">{chart.label}</p><EChart option={totalOption(totals, chart)} testId={`mp-total-${chart.key}`} height={24 + present.length * 28} renderer="svg" /></div>)}</div>
          <div className="jc-deal-table-scroll"><table className="jc-deal-table mp-table"><thead><tr><th>媒体</th>{(cells[0] ?? []).map(item => <th key={item.label}>{item.label}</th>)}</tr></thead>
            <tbody>{columns.map((c, j) => <tr key={c}><th scope="row">{c === 'sum' ? '合計' : mediaLabel(c)}</th>{(cells[j] ?? []).map(cell => <td key={cell.label}>{cell.text}{cell.partial && cell.text !== '—' && <span className="mp-mark">※</span>}</td>)}</tr>)}</tbody>
          </table></div>
          {cells.some(col => col.some(cell => cell.partial && cell.text !== '—')) && <p className="ds-note"><span className="mp-mark">※</span> その項目の数字が空の週があり、その週を足さずに出した合計です（AirWork は有料広告を出していない週の閲覧・クリック・応募開始・応募が空になります）。率は、元の数字のどちらかに ※ があると ※ が付きます。</p>}
          <p className="mp-label mp-funnel-head">閲覧から応募まで</p>
          <div className={columns.length > 2 ? 'mp-grid mp-grid3' : 'mp-grid'}>{columns.map(c => { const w = windows.get(c); return w ? <div key={c}><p className="mp-label">{c === 'sum' ? '合計' : mediaLabel(c)}</p>{STEPS.every(step => w[step.key].value === null) ? <p className="ds-note">この期間の閲覧・クリック・応募開始・応募の数字がありません。</p> : <EChart option={funnelOption(w, c === 'sum' ? '#5b6b78' : COLOR[c])} testId={`mp-funnel-${c}`} height={240} renderer="svg" />}</div> : null; })}</div>
          <p className="ds-note">棒の高さの目盛りは 1・10・100… と桁ごとに上がります（応募のように小さい数も見えるようにするため）。棒の間の % は、左の段から右の段へ進んだ割合です。</p>
          {groups.length > 0 && <section className="mp-occupations" aria-label="職種ごとの集計">
            <h3 className="mp-label">職種ごと（{mediaFilter === 'all' ? 'HRハッカーと AirWork の合計' : mediaLabel(mediaFilter)}{picked.length > 1 ? '・選んだ職種' : ''}）</h3>
            <div className="mp-grid">{CHARTS.map(chart => <div key={chart.key}><p className="mp-label">{chart.label}</p><EChart option={occupationOption(groups, chart)} testId={`mp-occupation-${chart.key}`} height={32 + groups.length * 24} renderer="svg" /></div>)}</div>
            <div className="jc-deal-table-scroll"><table className="jc-deal-table mp-table"><thead><tr><th>職種</th><th>求人</th><th>閲覧</th><th>クリック</th><th>応募（媒体）</th><th>課金</th><th>応募1件あたり（媒体）</th></tr></thead>
              <tbody>{groups.map(g => <tr key={g.name}><th scope="row"><button type="button" className="mp-link" onClick={() => { setOccupations([g.name]); }}>{g.name}</button></th><td>{String(g.listings)}件{g.withPerf < g.listings && <small className="mp-sub">実績あり {String(g.withPerf)}件</small>}</td><td>{num(g.sum.impressions)}</td><td>{num(g.sum.clicks)}</td><td>{num(g.sum.applications)}</td><td>{yen(g.sum.cost_yen)}</td><td>{yen(ratio(g.sum.cost_yen, g.sum.applications))}</td></tr>)}</tbody>
            </table></div>
            <p className="ds-note">職種の名前を押すと、その職種だけの数字に切り替わります。</p>
          </section>}
        </>}
    <p className="ds-note">AirWork と HRハッカー（Indeed）の週ごとの実績を、この画面の求人で媒体ごとに足しています。{view === 'contract' ? '契約期間は、契約開始日を含む週から満了日（満了前は今日）までに始まった週を足します（境目の週は丸ごと入ります）。' : month ? '今月・先月は、週の始まり（月曜）がその月に入る週を足します（月をまたぐ週は、始まりの月に入ります）。' : view === 'custom' ? '期間を指定したときは、その期間にかかる週を丸ごと足します。' : ''}職種は、HRハッカーは本文の「Indeed表示職種名」、AirWork は求人票の「職種」です。閲覧は媒体で求人が表示された回数です。AirWork は有料広告の実績だけで、広告を出していない週の閲覧は入りません。※ は、その数字が空の週を足さずに出した合計です。</p>
  </div>;
}
