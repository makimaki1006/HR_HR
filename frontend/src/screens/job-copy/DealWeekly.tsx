import { useState } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { ChoiceSwitch } from './StatusSwitch';
import { addDays, axisDates, daysBetween, formatDay } from './timelineModel';
import { CUMULATIVE_LIMIT_WEEKS, weekStart } from './dealSummaryModel';
import type { CumulativeSeries, WeeklySeries } from './dealSummaryModel';
import { benchLines, expectedFrom, expectedGap, expectedLines, pickRate, useWeeklyBenchmark } from './weeklyBenchmark';
import type { DealViewPairs } from './weeklyBenchmark';
import type { BenchmarkState, BenchTarget } from './weeklyBenchmark';
import { benchmarkSeries, BenchmarkLegend, endLabelOffsets, ExpectedBlock, roundCount } from './WeeklyBenchmarkParts';
import './weekly-benchmark.css';
import { useDealViewChoice } from './dealViewState';

type Mode = 'cumulative' | 'weekly' | 'table';
const MODES: readonly Mode[] = ['cumulative', 'weekly', 'table'];
type Scale = 'total' | 'per';
const SCALES: readonly Scale[] = ['total', 'per'];
const LINE = '#0d6e7a';
const BAR = '#3f6fb0';
const TODAY = '#c0392b';
const monthDay = (date: string) => formatDay(date).slice(5);

export interface WeeklyProps {
  /** URL に残す状態の持ち主（案件 ID など）。 */
  viewOwner?: string;
  noun: string;
  series: WeeklySeries;
  cumulative: CumulativeSeries;
  /** 契約開始・満了（YYYY-MM-DD）。分からなければ null。 */
  contract: { start: string | null; end: string | null };
  today: string;
  titleOf: (id: string) => string;
  colorOf: (id: string) => string;
  /** 求人の媒体と掲載終了（求人ごとの表で、同じ名前の求人を見分けるため）。 */
  infoOf?: (id: string) => { media: string; ended: boolean } | undefined;
  /** 出来事（古い順）。グラフと表の下に「▲ 日付 出来事」で並べ、表では週に▲を付ける。 */
  eventLines: readonly { date: string; text: string }[];
  /** 契約の情報（案件の詳細）を読み込み中。累計は読み込みが終わってから出す。 */
  contractLoading: boolean;
  /** 課金の小さいグラフ（週ごとの表示のときだけ出す）。 */
  billing: React.ReactNode;
  shared: number;
  /** 比べる線（弊社の全案件・同じ職種の平均）を読む相手。無ければ線を出さない。 */
  benchTarget?: BenchTarget | null;
  /** 累計の週ごとの、閲覧数と応募（閲覧数のある求人・週だけ値を持つ）。予想応募数に使う。 */
  viewPairs?: DealViewPairs | null;
  /** いま出している求人の数。平均（求人 1 件あたり）をこの数で掛けて同じ軸に重ねる。 */
  listingCount?: number;
  /** 顧客の全求人を出している画面で、累計だけをこの案件の求人で数えているとき。 */
  ownOnly?: boolean;
  /** 起点を変えた累計（契約の更新をまたいで通しで見るとき、最初の契約の開始日で数え直す）。 */
  cumulativeFrom?: (start: string) => CumulativeSeries;
}

/** 契約の何日目か。契約期間の中のときだけ。 */
export function contractDay(contract: { start: string | null; end: string | null }, today: string): { day: number; total: number } | null {
  if (!contract.start || !contract.end || today < contract.start || today > contract.end) return null;
  return { day: daysBetween(contract.start, today) + 1, total: daysBetween(contract.start, contract.end) + 1 };
}

/** 週ごとの応募：累計の線（はじめ）・週ごとの棒・求人ごとの表を切り替える。 */
export function WeeklyApplications(props: WeeklyProps) {
  const { noun, series, contract: ownContract, today, titleOf, colorOf, eventLines, contractLoading, billing, shared } = props;
  const benchmark: BenchmarkState = useWeeklyBenchmark(props.benchTarget ?? null, props.cumulative.basis === 'contract' ? props.cumulative.weeks.length : 0, !contractLoading);
  // 案件の比べる線（掲載開始からそろえた予想）。契約の更新をまたいで通しで見るので、最初の契約の開始日から数え直す。
  const dealExpected = benchmark.status === 'ready' ? benchmark.data.deal_expected ?? null : null;
  const chainStart = dealExpected && ownContract.start && dealExpected.start < ownContract.start && props.cumulativeFrom ? dealExpected.start : null;
  const cumulative = chainStart && props.cumulativeFrom ? props.cumulativeFrom(chainStart) : props.cumulative;
  const contract = chainStart ? { start: chainStart, end: ownContract.end } : ownContract;
  const contractBasis = cumulative.basis === 'contract';
  const listingCount = props.listingCount ?? 1;
  // 案件全体で見るか、求人 1 件あたりで見るか。応募の多い案件でも平均の線と比べやすくする。
  const [scale, setScale] = useDealViewChoice<Scale>(props.viewOwner ?? 'none', 'ds_scale', 'total', SCALES);
  const per = scale === 'per' && listingCount > 1;
  const bench = benchmark.status === 'ready' && contractBasis ? dealExpected ? expectedLines(dealExpected, cumulative.weeks.length, per ? listingCount : 1) : benchLines(benchmark.data, 'deal', cumulative.weeks.length, per ? 1 : listingCount) : null;
  const versus = bench?.expected ? `この${noun}の求人がふつうに応募を集めた場合` : '同じ週の弊社の全案件の平均';
  const ownLine = per ? cumulative.cumulative.map(n => roundCount(n / listingCount)) : cumulative.cumulative;
  const lastIndex0 = ownLine.length - 1;
  const ownOffset = endLabelOffsets(ownLine, bench).own;
  // 最後の 7 日がまだ途中（今日を含む）なら、平均（7 日そろった週だけで作る）とは直前のそろった週で比べる。
  const lastWeek = cumulative.weeks.at(-1);
  const partialLast = contractBasis && lastWeek !== undefined && addDays(lastWeek, 6) > today;
  const compareIndex = partialLast ? lastIndex0 - 1 : lastIndex0;
  const avgAtEnd = compareIndex >= 0 ? bench?.all[compareIndex] ?? null : null;
  const ownAtEnd = compareIndex >= 0 ? ownLine[compareIndex] ?? null : null;
  const partialNote = partialLast && bench ? compareIndex >= 0 ? '（今の週はまだ途中なので、その前の週までの累計で比べています）' : `（最初の 7 日がたつと、${bench.expected ? '比べる線' : '平均'}と比べます）` : '';
  // 応募が 0 件・平均の 1 割に届かないときは「約 0.0 倍」と言わず、件数どうしで伝える。
  const ratioText = avgAtEnd === null || avgAtEnd <= 0 || ownAtEnd === null ? null
    : ownAtEnd === 0 ? `まだ応募がありません（${versus}は約 ${String(per ? roundCount(avgAtEnd) : Math.round(avgAtEnd * 10) / 10)} 件）。`
    : ownAtEnd / avgAtEnd < 0.1 ? `いまの累計は ${String(ownAtEnd)} 件で、${versus}（約 ${String(per ? roundCount(avgAtEnd) : Math.round(avgAtEnd * 10) / 10)} 件）の 1 割に届いていません。`
    : ownAtEnd / avgAtEnd < 0.95 ? `いまの累計は、${versus}の約 ${String(Math.round(ownAtEnd / avgAtEnd * 10))} 割です。`
    : `いまの累計は、${versus}の約 ${(ownAtEnd / avgAtEnd).toFixed(1)} 倍です。`;
  const ratioLine = ratioText === null ? (partialNote ? partialNote.replace(/^（|）$/g, '') + '。' : null) : ratioText + partialNote;
  const benchState: BenchmarkState = benchmark.status === 'ready' && !bench ? { status: 'off' } : benchmark;
  const rate = benchmark.status === 'ready' ? pickRate(benchmark.data) : null;
  const expected = rate && props.viewPairs && props.cumulative.basis === 'contract' ? expectedFrom(props.viewPairs.views, props.viewPairs.apps, rate.perView, rate.label) : null;
  const perListingTotal = props.viewPairs ? props.viewPairs.byMedia.reduce((sum, item) => sum + item.all, 0) : undefined;
  const gap = expectedGap(props.viewPairs?.byMedia ?? [], (perListingTotal ?? props.cumulative.cumulative.at(-1) ?? 0) - (expected?.actual.at(-1) ?? 0));
  const [mode, setMode] = useDealViewChoice<Mode>(props.viewOwner ?? 'none', 'ds_wk', 'cumulative', MODES);
  const noCounts = series.perListing.every(row => row.counts === null);
  const progress = contractDay(contract, today);
  const expiryIndex = cumulative.basis === 'contract' ? cumulative.expiryIndex ?? null : null;
  // 上の見出し（「開始から N 日」「満了まで N 日」）と同じ数え方にそろえる（開始日は 0 日目）。
  const progressText = progress ? `今日：開始から ${String(progress.day - 1)}日・満了まで ${String(progress.total - progress.day)}日` : null;
  const labels = axisDates(series.weeks, monthDay);
  const maxTotal = Math.max(0, ...series.total);
  const eventTexts = new Map<string, string[]>();
  for (const line of eventLines) { const week = weekStart(line.date); eventTexts.set(week, [...(eventTexts.get(week) ?? []), line.text]); }
  const shownFrom = (mode === 'cumulative' ? cumulative.weeks[0] : series.weeks[0]) ?? '';
  // 同じ日の同じ文（同じ名前の求人の同じ変更など）は 1 行にまとめる。
  const lines = eventLines.filter((line, index, all) => line.date >= shownFrom && all.findIndex(other => other.date === line.date && other.text === line.text) === index);
  const LINE_MAX = 5;
  // 出来事は 1 件 1 行、新しい順に LINE_MAX 件まで。残りは「出来事」タブで見る。
  const recentLines = lines.slice(-LINE_MAX).reverse();
  const eventNote = lines.length > 0 ? <div className="ds-event-list"><p className="ds-note">最近の出来事（グラフの ▲）</p><ul>{recentLines.map((line, index) => <li key={`${line.date}-${String(index)}`}><span>{monthDay(line.date)}</span>{line.text}</li>)}</ul>{lines.length > LINE_MAX && <p className="ds-note">ほか{String(lines.length - LINE_MAX)}件は「出来事」で見られます。</p>}</div> : null;

  const cumulativeOption: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `${noun}の応募の累計。いまは${String(cumulative.cumulative.at(-1) ?? 0)}件` },
    grid: { left: 40, right: 104, top: 32, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: axisDates(cumulative.weeks, monthDay), axisLabel: { fontSize: 10 } },
    yAxis: { type: 'value', minInterval: 1, min: 0 },
    series: [...benchmarkSeries(bench, listingCount > 1 && !per && !bench?.expected ? `（${String(listingCount)}件分）` : '', ownLine), {
      type: 'line', name: per ? '応募の累計（求人 1 件あたり）' : '応募の累計', z: 3, data: ownLine, symbolSize: 6, lineStyle: { width: 3, color: LINE }, itemStyle: { color: LINE },
      labelLayout: { moveOverlap: 'shiftY' }, endLabel: { show: true, formatter: (item: { value?: unknown }) => `${String(item.value)}件`, fontWeight: 700, fontSize: 13, color: LINE, distance: 8, ...(ownOffset ? { offset: [0, ownOffset] } : {}) },
      ...(progressText ? { markLine: { silent: true, symbol: 'none', animation: false, lineStyle: { color: TODAY, width: 1.5, type: 'solid' }, label: { show: true, position: 'end', formatter: progressText, color: TODAY, fontSize: 12 }, data: [{ xAxis: cumulative.weeks.length - 1 }] } }
        : expiryIndex !== null && contract.end ? { markLine: { silent: true, symbol: 'none', animation: false, lineStyle: { color: TODAY, width: 1.5, type: 'dashed' }, label: { show: true, position: 'end', formatter: `満了 ${formatDay(contract.end)}`, color: TODAY, fontSize: 12 }, data: [{ xAxis: expiryIndex }] } } : {}),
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

  const [showZero, setShowZero] = useState(false);
  const rowTotal = (row: typeof series.perListing[number]) => row.counts ? row.counts.reduce((a, b) => a + b, 0) : null;
  // 期間の応募が 0 の求人はたたむ（応募日が分からない求人は「—」として残す）。
  const zeroRows = series.perListing.filter(row => rowTotal(row) === 0);
  const rows = showZero ? series.perListing : series.perListing.filter(row => rowTotal(row) !== 0);
  const maxCell = Math.max(1, ...rows.flatMap(row => row.counts ?? []));
  const maxSum = Math.max(1, maxTotal);
  const shade = (n: number, max: number) => n > 0 ? { background: `rgba(13,110,122,${(Math.min(1, n / max) * 0.55).toFixed(2)})` } : undefined;

  return <>
    <header className="ds-head"><h2>週ごとの応募</h2>
      <ChoiceSwitch label="グラフの見かた" value={mode} onChange={setMode} options={[{ key: 'cumulative', label: '累計' }, { key: 'weekly', label: '週ごと' }, { key: 'table', label: '求人ごとの表' }]} /></header>
    {props.ownOnly && <p className="ds-note wb-note">{mode === 'cumulative' ? `累計と比べる線は、この案件に結び付いた求人（${String(listingCount)}件）だけで数えています。` : `「${mode === 'weekly' ? '週ごと' : '求人ごとの表'}」は顧客の全案件の求人の合計です（累計のグラフはこの案件の求人 ${String(listingCount)}件だけ）。`}</p>}
    {noCounts ? <p className="ds-note">応募日別の件数を取得できませんでした。</p>
      : mode === 'cumulative' ? (contractLoading ? <p className="ds-note" role="status">契約の情報を読み込んでいます…</p> : <>
        {listingCount > 1 && bench && <ChoiceSwitch label="累計の見かた" value={scale} onChange={setScale} options={[{ key: 'total', label: `${noun}全体（求人${String(listingCount)}件）` }, { key: 'per', label: '求人 1 件あたり' }]} />}
        <EChart option={cumulativeOption} testId="ds-applications" height={240} renderer="svg" />
        {ratioLine && <p className="ds-note wb-sentence"><strong>{ratioLine}</strong></p>}
        <p className="ds-note">{cumulative.basis === 'contract' && contract.start ? `契約開始 ${formatDay(contract.start)} から 7 日ごとの累計です${chainStart && dealExpected ? `（契約の更新をまたいで通しで数えています。契約 ${String(dealExpected.deals.length)}回）` : ''}${contract.end && contract.end < today ? expiryIndex !== null ? `。満了日 ${formatDay(contract.end)} のあとも応募が続いているため、${cumulative.weeks.length >= CUMULATIVE_LIMIT_WEEKS ? `契約開始から${String(CUMULATIVE_LIMIT_WEEKS)}週まで` : '最後の応募があった週まで'}数えています（点線が満了日）` : `（満了日 ${formatDay(contract.end)} まで）` : ''}。` : cumulative.basis === 'limit' ? `契約開始がかなり前のため、直近${String(cumulative.weeks.length)}週の累計です。` : contract.start && contract.start > today ? `契約は ${formatDay(contract.start)} に始まります。それまでの直近${String(cumulative.weeks.length)}週の累計です（前の契約の応募も入ります）。` : `契約開始が分からないため、直近${String(cumulative.weeks.length)}週の累計です。`}</p>
        <BenchmarkLegend state={benchState} lines={bench} scaleText={noun} className="ds-note wb-note" />
        {!contractBasis && props.benchTarget && <p className="ds-note wb-note">{cumulative.basis === 'limit' ? `契約が${String(CUMULATIVE_LIMIT_WEEKS)}週より長いため、比べる線は出していません（比べる線は${String(CUMULATIVE_LIMIT_WEEKS)}週までです）。` : contract.start && contract.start > today ? '契約が始まる前なので、比べる線は出していません（契約開始を 0 日目にそろえて比べるため）。' : '契約開始が分からないため、比べる線は出していません（契約開始を 0 日目にそろえて比べるため）。'}</p>}
        {bench?.expected && dealExpected && <p className="ds-note wb-note">{`比べる線は、この${noun}の求人 ${String(dealExpected.listings)}件それぞれについて、掲載を始めてからの日数に「ふつうの求人 1 件が集める応募の累計」を当てはめて足したものです${per ? `（求人 1 件あたりで見るため ${String(listingCount)}件で割っています）` : ''}。途中で掲載を終えた求人も、ふつうの求人と同じように扱っています。${dealExpected.before_start > 0 ? `${chainStart ? '最初の契約' : '契約'}の開始より前から出ていた求人（${String(dealExpected.before_start)}件）は、開始より後に増える分だけを足しています。` : ''}「ふつうの求人 1 件」は、${(dealExpected.population_from ?? '2026-06-10').replaceAll('-', '/')} 以降に掲載を始めた求人 ${dealExpected.population.toLocaleString('ja-JP')}件の平均です。${dealExpected.tail ? `${String(dealExpected.tail.week)}週目から先は、${dealExpected.tail.from.replaceAll('-', '/')} 以降に掲載を始めた求人 ${dealExpected.tail.listings.toLocaleString('ja-JP')}件の増え方で延ばしています。` : ''}`}</p>}
        {bench && !bench.expected && <p className="ds-note wb-note">{`比べる線は、同じ経過週の求人 1 件あたりの累計応募の平均${per ? '' : `に、この${noun}の求人数（${String(listingCount)}件）を掛けたもの`}です。平均は、グラフの週数まで通して記録のある案件・求人だけで出しています（週によって比べる相手が入れ替わらないように）。そろう数が${String(benchmark.status === 'ready' ? benchmark.data.min_n : 5)}件に満たない所から先は線を出していません。`}</p>}

        {eventNote}
        {benchmark.status === 'ready' && props.cumulative.basis === 'contract' && <ExpectedBlock view={expected} labels={axisDates(props.cumulative.weeks, monthDay)} noun={noun} testId="ds-expected" className="wb-expected" total={props.cumulative.cumulative.at(-1) ?? 0} totalSeries={props.cumulative.cumulative} gap={gap} perListingTotal={perListingTotal} />}
      </>)
      : mode === 'weekly' ? <><p className="ds-note">直近{String(series.weeks.length)}週（{formatDay(series.weeks[0] ?? '')}〜{formatDay(addDays(series.weeks.at(-1) ?? '', 6))}）の、週ごと（月〜日）の応募です。</p><EChart option={weeklyOption} testId="ds-applications" height={240} renderer="svg" />{eventNote}</>
      : <><p className="ds-note">直近{String(series.weeks.length)}週（{formatDay(series.weeks[0] ?? '')}〜{formatDay(addDays(series.weeks.at(-1) ?? '', 6))}）の、週ごと（月〜日）の応募です。累計のグラフは{cumulative.basis === 'contract' ? '契約開始から' : '表示している期間'}の数なので、合計が違うことがあります。</p><div className="jc-deal-table-scroll"><table className="jc-deal-table ds-weekly-table" aria-label="求人ごとの週の応募">
        <thead><tr><th>求人</th>{labels.map(label => <th key={label}>{label}</th>)}<th>{String(series.weeks.length)}週の計</th></tr></thead>
        <tbody>
          {rows.map(row => { const info = props.infoOf?.(row.id); return <tr key={row.id}><td className="ds-weekly-name" title={titleOf(row.id)}><span className="ds-weekly-title"><i style={{ background: colorOf(row.id) }} aria-hidden="true" />{titleOf(row.id)}</span>{info && <small className="ds-weekly-meta">{info.media}{info.ended ? '・掲載終了' : ''}</small>}</td>
            {series.weeks.map((week, index) => { const n = row.counts?.[index]; return <td key={week} style={n === undefined ? undefined : shade(n, maxCell)}>{n === undefined ? '—' : n > 0 ? n : ''}</td>; })}
            <td><b>{rowTotal(row) ?? '—'}</b></td></tr>; })}
          {zeroRows.length > 0 && <tr className="ds-weekly-fold"><td className="ds-weekly-name" colSpan={series.weeks.length + 2}><button type="button" className="mp-link" aria-expanded={showZero} onClick={() => { setShowZero(!showZero); }}>{showZero ? `応募の無い求人 ${String(zeroRows.length)}件をたたむ` : `応募の無い求人 ${String(zeroRows.length)}件を表示`}</button></td></tr>}
          <tr className="ds-weekly-sum"><td className="ds-weekly-name">合計</td>{series.total.map((n, index) => <td key={series.weeks[index]} className={n === 0 ? 'ds-weekly-zero' : undefined} style={shade(n, maxSum)}>{n}</td>)}<td><b>{series.total.reduce((a, b) => a + b, 0)}</b></td></tr>
          <tr className="ds-weekly-ev"><td className="ds-weekly-name">出来事</td>{series.weeks.map(week => { const texts = eventTexts.get(week); return <td key={week} title={texts?.join('\n')}>{texts?.length ? <span aria-label={`出来事 ${String(texts.length)}件：${texts.join('、')}`}>▲</span> : ''}</td>; })}<td /></tr>
        </tbody></table></div>{eventNote}</>}
    {mode === 'weekly' && !noCounts && (billing ?? null)}
    {shared > 0 && <p className="ds-note">同じ応募が複数の求人に結び付いているので、{noun}の合計では1回だけ数えています</p>}
  </>;
}
