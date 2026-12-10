import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import type { BenchLines, BenchmarkState, ExpectedView } from './weeklyBenchmark';
import { expectedVerdict } from './weeklyBenchmark';

export const OWN_COLOR = '#0d6e7a';
export const ALL_COLOR = '#9a9a9a';
export const SAME_COLOR = '#b8860b';
const GUESS_COLOR = '#3f6fb0';

/** 件数の表示用の丸め。1 未満は小数第 2 位まで残す（0.03 件を「0件」と見せない）。 */
export function roundCount(value: number): number {
  return Math.abs(value) >= 1 ? Math.round(value * 10) / 10 : Math.round(value * 100) / 100;
}

/**
 * 線の終わりの値の文字を、0 付近で軸や日付と重ならないよう上へずらす量（px、負は上）。
 * 最後の値がグラフの最大の 8% 以下の線を、並べた順に 12px ずつ積む。
 */
export function nearZeroOffsets(lasts: readonly (number | null | undefined)[], max: number): number[] {
  const threshold = max > 0 ? max * 0.08 : 0;
  let stacked = 0;
  return lasts.map(value => {
    if (value === null || value === undefined || value > threshold) return 0;
    stacked += 1;
    return -10 - (stacked - 1) * 14;
  });
}

const lastOf = (data: readonly (number | null)[]) => { for (let index = data.length - 1; index >= 0; index -= 1) { const value = data[index]; if (value !== null && value !== undefined) return value; } return null; };

/** 自分の線・平均・同職種の線の終わりの文字のずらし量（0 付近で軸や日付と重ならないように）。 */
export function endLabelOffsets(own: readonly (number | null)[], lines: BenchLines | null): { own: number; all: number; same: number } {
  const max = Math.max(0, ...[own, lines?.all ?? [], lines?.same ?? []].flatMap(data => data.filter((value): value is number => typeof value === 'number')));
  const [ownOffset = 0, all = 0, same = 0] = nearZeroOffsets([lastOf(own), lines ? lastOf(lines.all) : null, lines?.same ? lastOf(lines.same) : null], max);
  return { own: ownOffset, all, same };
}

/** 累計グラフに足す、比べる線 2 本（点線）。線の終わりに値を添えて、低い所にあっても見分けられるようにする。 */
export function benchmarkSeries(lines: BenchLines | null, scaleNote: string, own: readonly (number | null)[] = []): object[] {
  if (!lines) return [];
  const offsets = endLabelOffsets(own, lines);
  const dotted = (name: string, short: string, data: (number | null)[], color: string, dash: 'dotted' | 'dashed', offset: number) => ({
    type: 'line', name, data, symbol: 'none', connectNulls: false, silent: false, z: 2,
    lineStyle: { width: 2.5, color, type: dash }, itemStyle: { color }, tooltip: { valueFormatter: (value: unknown) => typeof value === 'number' ? `${String(roundCount(value))}件` : '—' },
    endLabel: { show: true, formatter: (item: { value?: unknown }) => `${short} ${String(roundCount(Number(item.value)))}件`, fontSize: 11, color, ...(offset ? { offset: [0, offset] } : {}) },
    labelLayout: { moveOverlap: 'shiftY' },
  });
  return [
    lines.expected ? dotted(`この案件の求人がふつうに応募を集めた場合${scaleNote}`, 'ふつうなら', lines.all, SAME_COLOR, 'dashed', offsets.all)
      : dotted(`弊社の全案件の平均${scaleNote}`, '平均', lines.all, ALL_COLOR, 'dotted', offsets.all),
    ...(lines.same ? [dotted(`同じ職種の平均${scaleNote}`, '同じ職種', lines.same, SAME_COLOR, 'dashed', offsets.same)] : []),
  ];
}

/** 線の見分け（凡例）と、出せなかった理由。 */
export function BenchmarkLegend({ state, lines, scaleText, className }: { state: BenchmarkState; lines: BenchLines | null; scaleText: string; className: string }) {
  const sameName = state.status === 'ready' ? state.data.title?.name ?? '' : '';
  if (state.status === 'off') return null;
  if (state.status === 'loading') return <p className={className} role="status">比べる線を読み込んでいます…</p>;
  if (state.status === 'preparing') return <p className={className} role="status">比べる線（弊社の全案件・同じ職種の平均）は、集計を作っているため、まだ出せません。</p>;
  if (state.status === 'failed' || !lines) return <p className={className}>比べる線を読み込めませんでした。</p>;
  const hasAll = lines.all.some(value => value !== null);
  return <div className={className}>
    <p className="wb-legend" aria-label="線の見分け">
      <span><i className="wb-key wb-own" aria-hidden="true" />この{scaleText}の応募（累計）</span>
      {lines.expected ? <span><i className="wb-key wb-same" aria-hidden="true" />この{scaleText}の求人がふつうに応募を集めた場合</span>
        : <span><i className="wb-key wb-all" aria-hidden="true" />弊社の全{scaleText === '求人' ? '求人' : '案件'}の平均</span>}
      {lines.same && <span><i className="wb-key wb-same" aria-hidden="true" />同じ職種（{sameName}）の{scaleText}の平均</span>}
    </p>
    {!hasAll && <p>{lines.expected ? '比べる線を作れる求人がまだ少ないため、線は出していません。' : '比べられる案件がまだ少ないため、平均の線は出していません。'}</p>}
    {lines.sameNote && <p>{lines.sameNote}</p>}
  </div>;
}

/** 線の終わりの文字（上から順に並べる）が重ならないよう、縦にずらす量（px）。値は 0 から top までの目盛りで、描く高さは plot px。 */
function separateEndLabels(values: readonly number[], top: number, plot: number, gap = 14): number[] {
  const scale = top > 0 ? plot / top : 0;
  const order = values.map((value, index) => ({ index, y: -value * scale })).sort((x, y) => x.y - y.y);
  const placed: number[] = new Array<number>(values.length).fill(0);
  let floor = -Infinity;
  for (const item of order) {
    const y = Math.max(item.y, floor + gap);
    placed[item.index] = y - item.y;
    floor = y;
  }
  return placed;
}

/** 閲覧数の記録が無いため予想と比べていない応募の内訳（媒体と件数）。 */
export interface ExpectedGap { label: string; count: number }

/** 閲覧数からの予想応募数。予想と実際の累計を並べて、多いか少ないかを言葉で添える。 */
export function ExpectedBlock({ view, labels, noun, testId, className, total, totalSeries, gap, perListingTotal }: {
  view: ExpectedView | null; labels: string[]; noun: string; testId: string; className: string;
  /** 累計グラフの応募（閲覧数の記録がない週も含む）。 */
  total?: number;
  /** 累計グラフと同じ応募すべての累計（labels と同じ長さのときだけ線を出す）。 */
  totalSeries?: readonly number[];
  /** 比べていない応募の媒体ごとの内訳。合計が（求人ごとの応募 − 実際）と合うときだけ渡す。 */
  gap?: readonly ExpectedGap[] | undefined;
  /** 求人ごとに数えた応募（同じ応募が複数の求人に結び付いていれば重ねて数える）。実際と同じ単位。無ければ total を使う。 */
  perListingTotal?: number | undefined;
}) {
  if (!view) return <p className={className}>閲覧数の記録がある週がないため、予想応募数は出せません。</p>;
  // 10 件未満は小数 1 位まで出す（丸めると「予想 2件・実際 1件」で「ほぼ予想どおり」に見えるため）。
  const guess = (value: number) => value < 10 ? (Math.round(value * 10) / 10).toFixed(1) : String(Math.round(value));
  const expected = guess(view.expected.at(-1) ?? 0);
  const actual = view.actual.at(-1) ?? 0;
  // 内訳は、実際（求人ごと・実績の週ごとに数えた応募）と同じ単位の「求人ごとの応募」から引く（重複を除いた累計と混ぜない）。
  const base = perListingTotal ?? total;
  const missing = base !== undefined && base > actual ? base - actual : 0;
  const sameUnit = base === total;
  const allLine = missing > 0 && sameUnit && totalSeries?.length === labels.length ? totalSeries : null;
  const lastExpected = view.expected.at(-1) ?? 0;
  const lasts = allLine ? [lastExpected, actual, allLine.at(-1) ?? 0] : [lastExpected, actual];
  const top = Math.max(1, ...view.expected, ...view.actual, ...(allLine ?? []));
  const [offExpected = 0, offActual = 0, offAll = 0] = separateEndLabels(lasts, top, 152);
  const option: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `閲覧数から見た予想の応募数と、実際の応募数（累計）。予想 ${expected}件、実際 ${String(actual)}件${allLine ? `、応募すべて ${String(total)}件` : ''}` },
    grid: { left: 40, right: 112, top: 24, bottom: 24 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => `${String(value)}件` },
    xAxis: { type: 'category', data: labels, axisLabel: { fontSize: 10 } },
    yAxis: { type: 'value', min: 0 },
    series: [
      ...(allLine ? [{ type: 'line', name: '応募すべて（上のグラフと同じ）', data: allLine, symbol: 'none', lineStyle: { width: 1.5, color: OWN_COLOR, opacity: 0.4 }, itemStyle: { color: OWN_COLOR, opacity: 0.4 }, endLabel: { show: true, formatter: (item: { value?: unknown }) => `すべて ${String(item.value)}件`, fontSize: 12, color: '#5f6b6d', offset: [0, offAll] } }] : []),
      { type: 'line', name: '閲覧数からの予想', data: view.expected, symbol: 'none', lineStyle: { width: 2, color: GUESS_COLOR, type: 'dashed' }, itemStyle: { color: GUESS_COLOR }, endLabel: { show: true, formatter: (item: { value?: unknown }) => `予想 ${guess(Number(item.value))}件`, fontSize: 12, color: GUESS_COLOR, offset: [0, offExpected] } },
      { type: 'line', name: '実際の応募（閲覧数のある週）', data: view.actual, symbolSize: 5, lineStyle: { width: 3, color: OWN_COLOR }, itemStyle: { color: OWN_COLOR }, endLabel: { show: true, formatter: (item: { value?: unknown }) => allLine ? `比べた ${String(item.value)}件` : `実際 ${String(item.value)}件（同じ週）`, fontSize: 12, fontWeight: 700, color: OWN_COLOR, offset: [0, offActual] } },
    ],
  };
  const gapText = gap && gap.length > 0 ? `（${gap.map(item => `${item.label} ${String(item.count)}件`).join('、')}）` : '';
  return <div className={className}>
    <h3 className="wb-heading">閲覧数から見た、予想の応募数</h3>
    {missing > 0 && <p className="wb-breakdown" data-testid={`${testId}-breakdown`}>{sameUnit ? '応募' : '求人ごとに数えた応募'} <strong>{String(base)} 件</strong>{sameUnit ? '' : `（同じ応募が複数の求人に結び付いているため、上の累計 ${String(total)} 件より多くなります）`}のうち、閲覧数の記録がある <strong>{String(actual)} 件</strong>で予想と比べています。<br />残りの {String(missing)} 件は、閲覧数の記録が無い求人・週の応募です{gapText}。</p>}
    <p className="wb-sentence"><strong>{expectedVerdict(view)}。</strong>閲覧数が記録されている{String(view.weeksWithViews)}週の閲覧は {view.views.toLocaleString('ja-JP')} 回で、{view.basis}の「応募 ÷ 閲覧」（{(view.perView * 100).toFixed(2)}%）で見ると応募は約 {expected} 件、同じ週の実際は {String(actual)} 件です。</p>
    <EChart option={option} testId={testId} height={200} renderer="svg" />
    {base !== undefined && actual > base && <p className="wb-small">比べた応募（{String(actual)} 件）が、求人ごとの応募（{String(base)} 件）より多くなっています。ここでは求人ごと・実績の週（月〜日）ごとに数えるため、複数の求人に結び付いた同じ応募や、累計の最後の日より後の応募も入ることがあります。</p>}
    {allLine && <p className="wb-small">薄い線は上のグラフと同じ応募すべての累計です。薄い線と濃い線の間が、閲覧数の記録が無いため比べていない応募です。</p>}
    <p className="wb-small">この{noun}の閲覧数（Indeed・AirWork の週ごとの実績）が記録されている週だけを積み上げています。応募は HubSpot の応募の記録です。</p>
  </div>;
}
