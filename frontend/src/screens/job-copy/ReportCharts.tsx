/**
 * 報告のスライドのグラフ（SVG）。印刷でも同じに出るよう、外の部品（ECharts）は使わず、スライドの幅に合わせて伸び縮みする SVG で描く。
 * 色はスライドの棒と同じ（青 #3d6e8f、見直しの印の橙 #d9822b）。
 */
import type { BenchPoint, FunnelMedia, ListingChart, ListingWeek } from './reportSlidesModel';

const BLUE = '#3d6e8f';
const ORANGE = '#d9822b';
const INK = '#2b3640';
const MUTED = '#5b6570';
const GRID = '#e1e5e9';
const AXIS = '#b9c1c9';

const fmt = (value: number) => value.toLocaleString('ja-JP');
/** 目盛りの上端（1・2・5 × 10^k）。 */
function niceMax(value: number): number {
  if (value <= 0) return 1;
  const base = 10 ** Math.floor(Math.log10(value));
  for (const step of [1, 2, 5, 10]) if (value <= step * base) return step * base;
  return 10 * base;
}

interface Series { name: string; color: string; values: (number | null)[] }

const W = 440;
const LEFT = 46;
const RIGHT = 10;

/** 1つの段（縦の目盛り・横の線・棒か折れ線）。 */
function Panel({ top, height, series, kind, showValues, n }: { top: number; height: number; series: Series[]; kind: ListingChart; showValues: boolean; n: number }) {
  const max = niceMax(Math.max(0, ...series.flatMap(item => item.values.map(value => value ?? 0))));
  const width = W - LEFT - RIGHT;
  const slot = width / Math.max(1, n);
  const x = (i: number) => LEFT + slot * (i + 0.5);
  const y = (value: number) => top + height - value / max * height;
  const groupWidth = slot * 0.72;
  const barWidth = groupWidth / series.length;
  return <g>
    {[0, 0.5, 1].map(f => <g key={f}>
      <line x1={LEFT} x2={W - RIGHT} y1={y(max * f)} y2={y(max * f)} stroke={f === 0 ? AXIS : GRID} strokeWidth={1} />
      <text x={LEFT - 5} y={y(max * f) + 4} textAnchor="end" fontSize={11} fill={MUTED}>{fmt(max * f)}</text>
    </g>)}
    {series.map((item, s) => kind === 'bar'
      ? <g key={item.name}>{item.values.map((value, i) => value === null ? null : <g key={i}>
        <rect x={x(i) - groupWidth / 2 + barWidth * s} y={y(value)} width={Math.max(1, barWidth - 1)} height={Math.max(0, top + height - y(value))} fill={item.color} />
        {showValues && <text x={x(i) - groupWidth / 2 + barWidth * (s + 0.5)} y={y(value) - 4} textAnchor="middle" fontSize={series.length > 1 ? 10 : 11} fill={INK}>{fmt(value)}</text>}
      </g>)}</g>
      : <g key={item.name}>
        {segments(item.values).map((part, k) => <polyline key={k} fill="none" stroke={item.color} strokeWidth={2} points={part.map(i => `${String(x(i))},${String(y(item.values[i] ?? 0))}`).join(' ')} />)}
        {item.values.map((value, i) => value === null ? null : <g key={i}>
          <circle cx={x(i)} cy={y(value)} r={2.5} fill={item.color} />
          {showValues && <text x={x(i)} y={y(value) - 5} textAnchor="middle" fontSize={11} fill={item.color === ORANGE ? '#9a5b10' : INK}>{fmt(value)}</text>}
        </g>)}
      </g>)}
  </g>;
}
/** null で途切れる折れ線の区切り（点の番号）。 */
function segments(values: readonly (number | null)[]): number[][] {
  const out: number[][] = [];
  let part: number[] = [];
  values.forEach((value, i) => {
    if (value === null) { if (part.length) out.push(part); part = []; } else part.push(i);
  });
  if (part.length) out.push(part);
  return out;
}

/** 凡例（色の四角と名前）。 */
function Legend({ x, y, items }: { x: number; y: number; items: { name: string; color: string }[] }) {
  const starts = items.map((_, i) => x + items.slice(0, i).reduce((sum, item) => sum + 20 + item.name.length * 12, 0));
  return <g>{items.map((item, i) => {
    const start = starts[i] ?? x;
    return <g key={item.name}><rect x={start} y={y - 9} width={10} height={10} fill={item.color} /><text x={start + 14} y={y} fontSize={12} fill={INK}>{item.name}</text></g>;
  })}</g>;
}

/** 求人ごとの週の推移。上の段に表示回数、下の段にクリック数と応募数（桁が違うため段を分ける）。 */
export function WeekChart({ weeks, kind }: { weeks: readonly ListingWeek[]; kind: ListingChart }) {
  const n = weeks.length;
  const hasPerf = weeks.some(week => week.impressions !== null || week.clicks !== null);
  const showValues = n <= 9;
  const every = Math.max(1, Math.ceil(n / 10));
  const width = W - LEFT - RIGHT;
  const slot = width / Math.max(1, n);
  const H = hasPerf ? 196 : 150;
  const lower = hasPerf
    ? [{ name: 'クリック数', color: BLUE, values: weeks.map(week => week.clicks) }, { name: '応募数', color: ORANGE, values: weeks.map(week => week.applications) }]
    : [{ name: '応募数', color: ORANGE, values: weeks.map(week => week.applications) }];
  const lowerTop = hasPerf ? 104 : 30;
  const lowerHeight = hasPerf ? 66 : 96;
  return <svg className="rs-chart-svg" preserveAspectRatio="xMinYMin meet" viewBox={`0 0 ${String(W)} ${String(H)}`} role="img" aria-label={hasPerf ? '週ごとの表示回数・クリック数・応募数' : '週ごとの応募数'}>
    {hasPerf && <>
      <Legend x={LEFT} y={11} items={[{ name: '表示回数', color: BLUE }]} />
      <Panel top={26} height={46} series={[{ name: '表示回数', color: BLUE, values: weeks.map(week => week.impressions) }]} kind={kind} showValues={showValues} n={n} />
    </>}
    <Legend x={LEFT} y={lowerTop - 15} items={lower} />
    <Panel top={lowerTop} height={lowerHeight} series={lower} kind={kind} showValues={showValues} n={n} />
    {weeks.map((week, i) => i % every === 0 ? <text key={week.start} x={LEFT + slot * (i + 0.5)} y={H - 4} textAnchor="middle" fontSize={11} fill={MUTED}>{week.label}</text> : null)}
  </svg>;
}

/** 閲覧から応募まで（1つの媒体）。表示回数 → クリック → 応募開始 → 応募 の縦棒と、棒の間に次の段へ進んだ割合。高さは桁ごとの目盛り。 */
export function FunnelChart({ media }: { media: FunnelMedia }) {
  const FW = 460;
  const FH = 306;
  const top = 34;
  const bottom = 236;
  const floor = Math.log10(0.5);
  const ceil = Math.log10(niceMax(Math.max(1, ...media.steps.map(step => step.value ?? 0))) * 2);
  const y = (value: number) => bottom - (Math.log10(Math.max(0.5, value)) - floor) / (ceil - floor) * (bottom - top);
  const cols = media.steps.length * 2 - 1;
  const slot = (FW - 20) / cols;
  const cx = (col: number) => 10 + slot * (col + 0.5);
  const barW = slot * 0.8;
  return <svg className="rs-chart-svg" preserveAspectRatio="xMidYMin meet" viewBox={`0 0 ${String(FW)} ${String(FH)}`} role="img" aria-label={`${media.name}の表示回数・クリック・応募開始・応募と、次の段へ進んだ割合`}>
    <line x1={10} x2={FW - 10} y1={bottom} y2={bottom} stroke={AXIS} />
    {media.steps.map((step, i) => {
      const x = cx(i * 2);
      const value = step.value;
      const label = value === null ? '—' : `${fmt(value)}${step.partial ? '※' : ''}`;
      return <g key={step.label}>
        {value !== null && value > 0 && <rect x={x - barW / 2} y={y(value)} width={barW} height={bottom - y(value)} fill={BLUE} />}
        <text x={x} y={(value !== null && value > 0 ? y(value) : bottom) - 6} textAnchor="middle" fontSize={16} fontWeight={700} fill={INK}>{label}</text>
        <text x={x} y={bottom + 22} textAnchor="middle" fontSize={15} fill={INK}>{step.label}</text>
      </g>;
    })}
    {media.rates.map((rate, i) => {
      const x = cx(i * 2 + 1);
      const a = media.steps[i]?.value ?? null;
      const b = media.steps[i + 1]?.value ?? null;
      const mid = a && b ? y(Math.sqrt(a * b)) : bottom - 40;
      return <g key={rate.label}>
        <text x={x} y={mid - 4} textAnchor="middle" fontSize={13} fontWeight={700} fill={MUTED}>{rate.value === null ? '—' : `→ ${rate.value}${rate.partial ? '※' : ''}`}</text>
        <text x={x} y={mid + 14} textAnchor="middle" fontSize={10.5} fill={MUTED}>{rate.label}</text>
      </g>;
    })}
    <text x={FW - 10} y={FH - 6} textAnchor="end" fontSize={14} fill={INK}>当社で記録した応募 <tspan fontWeight={700}>{media.ours === null ? '—' : fmt(media.ours)}</tspan></text>
  </svg>;
}

/** ふつうの場合との比べ。応募の累計（青の実線）と、ふつうに応募を集めた場合（橙の破線）。 */
export function BenchChart({ points, names = ['応募の累計', 'ふつうに応募を集めた場合'] }: { points: readonly BenchPoint[]; names?: readonly [string, string] }) {
  // 横長のスライドいっぱいに描く（ほかの図より横に広い）
  const BW = 880;
  const H = 260;
  const top = 26;
  const height = 196;
  const n = points.length;
  const width = BW - LEFT - RIGHT;
  const slot = width / Math.max(1, n);
  const max = niceMax(Math.max(1, ...points.map(p => Math.max(p.actual, p.expected ?? 0))));
  const x = (i: number) => LEFT + slot * (i + 0.5);
  const y = (value: number) => top + height - value / max * height;
  const every = Math.max(1, Math.ceil(n / 10));
  const expected = points.map(p => p.expected);
  const last = points.at(-1);
  return <svg className="rs-chart-svg" preserveAspectRatio="xMinYMin meet" viewBox={`0 0 ${String(BW)} ${String(H)}`} role="img" aria-label={`${names[0]}と、${names[1]}`}>
    <Legend x={LEFT} y={11} items={[{ name: names[0], color: BLUE }, { name: names[1], color: ORANGE }]} />
    {[0, 0.5, 1].map(f => <g key={f}>
      <line x1={LEFT} x2={BW - RIGHT} y1={y(max * f)} y2={y(max * f)} stroke={f === 0 ? AXIS : GRID} strokeWidth={1} />
      <text x={LEFT - 5} y={y(max * f) + 4} textAnchor="end" fontSize={11} fill={MUTED}>{fmt(max * f)}</text>
    </g>)}
    {segments(expected).map((part, k) => <polyline key={`e${String(k)}`} fill="none" stroke={ORANGE} strokeWidth={2} strokeDasharray="5 4" points={part.map(i => `${String(x(i))},${String(y(expected[i] ?? 0))}`).join(' ')} />)}
    <polyline fill="none" stroke={BLUE} strokeWidth={2.2} points={points.map((p, i) => `${String(x(i))},${String(y(p.actual))}`).join(' ')} />
    {n <= 30 && points.map((p, i) => p.expected === null ? null : <circle key={`e${String(i)}`} cx={x(i)} cy={y(p.expected)} r={2.2} fill={ORANGE} />)}
    {n <= 30 && points.map((p, i) => <circle key={i} cx={x(i)} cy={y(p.actual)} r={2.2} fill={BLUE} />)}
    {last && <text x={x(n - 1)} y={y(last.actual) - 6} textAnchor="end" fontSize={12} fill={INK}>{fmt(last.actual)}件</text>}
    {last?.expected != null && <text x={x(n - 1)} y={y(last.expected) - 6} textAnchor="end" fontSize={12} fill="#9a5b10">{(Math.round(last.expected * 10) / 10).toFixed(1)}件</text>}
    {points.map((p, i) => i % every === 0 ? <text key={p.label + String(i)} x={x(i)} y={H - 6} textAnchor="middle" fontSize={11} fill={MUTED}>{p.label}</text> : null)}
  </svg>;
}
