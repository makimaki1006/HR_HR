import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import type { PhoneHearing } from '../../generated/PhoneHearing';
import type { PhoneHearingTally } from '../../generated/PhoneHearingTally';
import './phone-hearing.css';

const BAR = '#0072B2';
const pct = (count: number, base: number) => base > 0 ? Math.round(count / base * 100) : 0;
/** 選択肢が多い項目（資格など）は多い順に上位だけ図にし、残りは 1 行にまとめる */
const TOP = 8;

function TallyChart({ tally, testId }: { tally: PhoneHearingTally; testId: string }) {
  // 横棒は上から多い順に読むので、ECharts の下から並べる向きに合わせて逆にする
  const shown = tally.options.slice(0, TOP);
  const rest = tally.options.slice(TOP);
  const options = [...shown].reverse();
  const option: EChartsCoreOption = {
    animation: false,
    aria: { enabled: true, description: `${tally.label}の回答の内訳` },
    grid: { left: 8, right: 72, top: 4, bottom: 4, containLabel: true },
    tooltip: { trigger: 'item', confine: true, formatter: (p: { name: string; value: number }) => `${p.name}：${String(p.value)}件（回答の${String(pct(p.value, tally.answered))}%）` },
    xAxis: { type: 'value', show: false, max: Math.max(...tally.options.map(o => o.count)) },
    yAxis: { type: 'category', data: options.map(o => o.label), axisTick: { show: false }, axisLabel: { fontSize: 12, width: 180, overflow: 'truncate' } },
    series: [{
      type: 'bar', barMaxWidth: 18, itemStyle: { color: BAR },
      data: options.map(o => o.count),
      label: { show: true, position: 'right', fontSize: 12, formatter: (p: { value: number }) => `${String(p.value)}件 ${String(pct(p.value, tally.answered))}%` },
    }],
  };
  return <figure className="hs-item">
    <figcaption><strong>{tally.label}</strong><span>回答 {tally.answered}件</span></figcaption>
    <EChart option={option} testId={testId} height={shown.length * 26 + 12} renderer="svg" />
    {rest.length > 0 && <p className="lo-note">ほか {rest.length}種類（どれも {Math.max(...rest.map(o => o.count))}件以下）：{rest.map(o => `${o.label} ${String(o.count)}件`).join('、')}</p>}
    {tally.multiple && <p className="lo-note">複数選んだ方は選んだものごとに数えるので、足すと回答の数より多くなります。</p>}
  </figure>;
}

/** 項目ごとの横棒を並べる。 */
export function TallyGrid({ tallies, prefix }: { tallies: readonly PhoneHearingTally[]; prefix: string }) {
  return <div className="hs-grid">{tallies.map((tally, index) => <TallyChart key={tally.label} tally={tally} testId={`${prefix}-${String(index)}`} />)}</div>;
}

/** 電話ヒアリングの選択式の項目を、この求人の応募全体で数えた図。 */
export function HearingSummary({ data, loading }: { data: PhoneHearing | null; loading: boolean }) {
  if (loading) return <p role="status" className="lo-note">電話ヒアリングの集計を読み込み中です</p>;
  if (!data) return null;
  const tallies = (data.summary as PhoneHearingTally[] | undefined) ?? [];
  return <section className="hs-section" aria-label="電話ヒアリングの集計">
    <h3>電話ヒアリングの集計<small>応募 {data.total_applicants}件のうち、項目ごとに答えのあった応募で数えています</small></h3>
    {tallies.length === 0 ? <p className="lo-note">この求人の応募には、選んで答える項目の記録がまだありません。</p>
      : <TallyGrid tallies={tallies} prefix="hearing-summary" />}
  </section>;
}
