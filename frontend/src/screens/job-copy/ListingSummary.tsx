import type { JobCopyRecord } from './data';
import type { Lifeline } from './lifelineModel';
import type { ListingEvent } from './listingEventsModel';
import { eventCounts, md } from './listingEventsModel';
import { funnelRates, funnelWindow } from './performanceFunnelModel';
import type { FunnelRate, FunnelWindow } from './performanceFunnelModel';
import type { PerformanceSlice } from './hrhPerformanceModel';
import { applicationsCutoffDate } from './detailBandModel';
import { benchLines, useWeeklyBenchmark } from './weeklyBenchmark';
import type { BenchTarget } from './weeklyBenchmark';
import { addDays, todayJst } from './timelineModel';

/** 前の4週より、割合で1割以上動いたら上がった・下がったとする（流れの図と同じ決まり）。 */
const MOVE = 0.1;
/** 平均と比べて、2割以上の差があれば多い・少ないとする。 */
const PACE = 0.2;
/** 平均と比べる週が、今からこの週数より前なら比べない。 */
const RECENT_PACE_WEEKS = 8;

type Trend = 'up' | 'down' | 'flat' | null;
const trendOf = (now: number | null, before: number | null): Trend => {
  if (now === null || before === null || before <= 0) return null;
  const change = now / before - 1;
  return change >= MOVE ? 'up' : change <= -MOVE ? 'down' : 'flat';
};
const num = (value: number | null) => value === null ? '—' : value.toLocaleString('ja-JP');
const pct = (value: number | null) => value === null ? '—' : `${value.toFixed(1)}%`;
const yen = (value: number | null) => value === null ? '—' : `¥${Math.round(value).toLocaleString('ja-JP')}`;
const avg = (value: number) => value >= 10 ? value.toFixed(0) : value.toFixed(value >= 1 ? 1 : 2);

/** クリック 1 回あたりの課金。課金とクリックの両方が記録された週だけで計算する。 */
function costPerClick(slices: readonly (PerformanceSlice | null)[] | null): number | null {
  if (!slices) return null;
  let cost = 0; let clicks = 0;
  for (const slice of slices) if (slice?.cost_yen != null && slice.clicks != null) { cost += slice.cost_yen; clicks += slice.clicks; }
  return clicks > 0 ? cost / clicks : null;
}

interface Tile { key: string; label: string; value: string; sub: string | null; trend: Trend; /** 下がると良い数（クリック単価）。 */ lowerIsBetter?: boolean }

function funnelTiles(win: FunnelWindow): Tile[] {
  const { counts, previous } = win;
  const [ctr, startRate, doneRate] = funnelRates(win);
  const count = (key: 'impressions' | 'clicks', label: string): Tile => {
    const value = counts.values[key]; const before = previous?.values[key] ?? null;
    const weeks = counts.weeks[key] > 0 && counts.weeks[key] < counts.total ? `${String(counts.total)}週のうち${String(counts.weeks[key])}週分・` : '';
    return { key, label, value: num(value), sub: before === null ? (weeks ? weeks.slice(0, -1) : null) : `${weeks}前4週 ${num(before)}`, trend: weeks ? null : trendOf(value, before) };
  };
  const rate = (key: string, item: FunnelRate | undefined): Tile => {
    if (!item) return { key, label: '', value: '—', sub: null, trend: null };
    const trend: Trend = item.down ? 'down' : item.up ? 'up' : item.rate !== null && item.previous !== null ? 'flat' : null;
    return { key, label: item.label, value: pct(item.rate), sub: item.previous === null ? null : `前4週 ${pct(item.previous)}`, trend };
  };
  const cpc = costPerClick(win.slices); const cpcBefore = costPerClick(win.previousSlices);
  return [
    count('impressions', '閲覧'),
    rate('ctr', ctr),
    count('clicks', 'クリック'),
    rate('start', startRate),
    rate('done', doneRate),
    { key: 'cpc', label: 'クリック1回の課金', value: yen(cpc), sub: cpcBefore === null ? null : `前4週 ${yen(cpcBefore)}`, trend: trendOf(cpc, cpcBefore), lowerIsBetter: true },
  ];
}

function TileView({ tile }: { tile: Tile }) {
  const good = tile.trend === 'up' ? !tile.lowerIsBetter : tile.trend === 'down' ? tile.lowerIsBetter === true : null;
  const mark = tile.trend === 'up' ? '▲ ' : tile.trend === 'down' ? '▼ ' : '';
  return <li className={`ls-tile${good === true ? ' ls-good' : good === false ? ' ls-bad' : ''}`}>
    <span className="ls-label">{tile.label}</span>
    <b>{tile.value}</b>
    {tile.sub && <small>{mark}{tile.sub}</small>}
  </li>;
}

/**
 * 求人ページの最初に出すまとめ。帯（応募・応募1件の費用・課金）に出ていない数だけを、同じ形のカードで並べる。
 * 先頭の文は、応募のペース（平均と比べて）・閲覧から応募までで落ちている所・直近の変更のその後を、数字から決めて書く。
 */
export function ListingSummary({ job, events, lifeline, benchTarget, onOpenTrend }: {
  job: JobCopyRecord;
  events: readonly ListingEvent[];
  lifeline: Lifeline | null;
  benchTarget: BenchTarget | null;
  /** 推移のタブを開く。出来事を渡すと、その出来事の詳細を開く。 */
  onOpenTrend: (eventId?: string) => void;
}) {
  const cumulative = lifeline?.cumulative?.values ?? null;
  const benchmark = useWeeklyBenchmark(benchTarget, cumulative?.length ?? 0, cumulative !== null);
  if (!lifeline) return <p className="lo-note" role="status">掲載の開始日が分からないため、まとめを出せません。</p>;

  // 応募のペース：掲載から同じ週数の、同じ職種（無ければ弊社の全求人）の平均と比べる。
  let pace: { own: number; mean: number; weeks: number; label: string } | null = null;
  if (benchmark.status === 'ready' && cumulative && cumulative.length > 0) {
    const lines = benchLines(benchmark.data, 'listing', cumulative.length, 1);
    const line = lines.same ?? lines.all;
    const label = lines.same ? `同じ職種（${benchmark.data.title?.name ?? ''}）の平均` : '弊社の全求人の平均';
    let at = -1;
    line.forEach((value, index) => { if (value !== null && index < cumulative.length) at = index; });
    const mean = at >= 0 ? line[at] ?? null : null;
    const own = at >= 0 ? cumulative[at] ?? null : null;
    // 比べられる週が今より 8 週以上前なら、今の判断に使えないので比べない。
    if (mean !== null && own !== null && cumulative.length - (at + 1) < RECENT_PACE_WEEKS) pace = { own, mean, weeks: at + 1, label };
  }
  const paceWord = pace === null ? null : pace.mean <= 0 ? (pace.own > 0 ? '平均より多い' : '平均と同じ') : pace.own >= pace.mean * (1 + PACE) ? '平均より多い' : pace.own <= pace.mean * (1 - PACE) ? '平均より少ない' : '平均とほぼ同じ';

  // 閲覧から応募まで（合計。古い形の AirWork は有料の分）
  const win = lifeline.hasPerformance ? funnelWindow(lifeline.weeks, 'total') : null;
  const stale = win !== null && addDays(win.end, 6) < addDays(todayJst(), -14);
  const rates = win ? funnelRates(win) : [];
  const worst = rates.reduce<number>((pick, rate, index) => rate.down && (pick < 0 || (rate.rate ?? 0) / (rate.previous ?? 1) < (rates[pick]?.rate ?? 0) / (rates[pick]?.previous ?? 1)) ? index : pick, -1);
  const paidOnly = lifeline.performanceBasis === 'sponsored' && !lifeline.weeks.some(week => week.perf?.sponsored != null || week.perf?.organic != null);

  // 直近の変更（本文・画像・課金・掲載の開始と終了）と、その後の応募
  const latest = [...events].reverse().find(event => event.kind !== 'application' && event.kind !== 'competitor') ?? null;
  const asOf = applicationsCutoffDate(job);
  const listingStart = events.find(event => event.kind === 'start')?.date ?? null;
  const counts = latest ? eventCounts(job, latest, asOf, listingStart) : null;
  const afterText = counts && counts.after !== null ? `その後${counts.afterDays < 28 ? ` ${String(counts.afterDays)}日` : 'の4週'}で応募 ${String(counts.after)}件${counts.before !== null ? `（前の${counts.beforeDays < 28 ? `${String(counts.beforeDays)}日` : '4週'}は ${String(counts.before)}件）` : ''}` : null;

  const lines: string[] = [];
  const total = cumulative?.at(-1) ?? null;
  const paceTail = paceWord === '平均より多い' ? 'より多いペース' : paceWord === '平均より少ない' ? 'より少ないペース' : 'とほぼ同じペース';
  // 平均の線は、比べられる求人がそろう週までしか無い。今より前の週で比べたときは、その週の数だと分かるように書く。
  const atNow = pace !== null && cumulative !== null && pace.weeks === cumulative.length;
  if (pace && paceWord) lines.push(atNow ? `掲載から${String(pace.weeks)}週で応募 ${String(pace.own)}件。${pace.label}（${avg(pace.mean)}件）${paceTail}です。` : `応募の累計は ${num(total)}件。平均と比べられる掲載${String(pace.weeks)}週目の時点では ${String(pace.own)}件で、${pace.label}（${avg(pace.mean)}件）${paceTail}でした。`);
  if (win) lines.push(worst >= 0 ? `閲覧から応募までで、前の4週より落ちているのは「${rates[worst]?.label ?? ''}」です。` : rates.some(rate => rate.up) ? `閲覧から応募まで、前の4週より上がった率があり、落ちた率はありません。` : '閲覧から応募までの率に、前の4週より大きく落ちた所はありません。');
  if (latest) lines.push(`直近の変更は ${md(latest.date)}「${latest.title}」${afterText ? `。${afterText}` : ''}。`);

  const tiles: Tile[] = [];
  if (pace) tiles.push({ key: 'pace', label: '応募の累計', value: `${num(total)}件`, sub: atNow ? `${pace.label} ${avg(pace.mean)}件` : `${String(pace.weeks)}週目の時点 ${String(pace.own)}件・${pace.label} ${avg(pace.mean)}件`, trend: paceWord === '平均より多い' ? 'up' : paceWord === '平均より少ない' ? 'down' : 'flat' });
  else if (total !== null) tiles.push({ key: 'pace', label: '応募の累計', value: `${num(total)}件`, sub: null, trend: null });
  if (win) tiles.push(...funnelTiles(win));

  return <section className="ls-summary" aria-label="まとめ">
    {lines.length > 0 && <ul className="ls-lines">{lines.map(line => <li key={line}>{line}</li>)}</ul>}
    {tiles.length > 0 && <ol className="ls-tiles">{tiles.map(tile => <TileView key={tile.key} tile={tile} />)}</ol>}
    <p className="ls-foot">
      {win ? `閲覧（媒体で求人が表示された回数）・クリックと率は ${md(win.start)}〜${md(addDays(win.end, 6))} の4週${paidOnly ? '（有料の分）' : ''}${stale ? '。媒体の実績はこの週で止まっています' : ''}。` : `${lifeline.mediaLabel}の週ごとの実績がまだ記録されていません。`}
      {benchmark.status === 'loading' && '平均と比べる数を読み込んでいます。'}
      <button type="button" className="jc-open" onClick={() => { onOpenTrend(); }}>推移を詳しく見る ›</button>
      {latest && <button type="button" className="jc-open" onClick={() => { onOpenTrend(latest.id); }}>直近の変更の前後を見る ›</button>}
    </p>
  </section>;
}
