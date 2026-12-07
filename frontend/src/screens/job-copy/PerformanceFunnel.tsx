import { md } from './listingEventsModel';
import { funnelRates, FUNNEL_WEEKS } from './performanceFunnelModel';
import type { FunnelCounts, FunnelKey, FunnelWindow } from './performanceFunnelModel';
import { addDays } from './timelineModel';

const num = (value: number | null) => value === null ? '記録なし' : value.toLocaleString('ja-JP');
const pct = (value: number | null) => value === null ? '—' : `${value.toFixed(1)}%`;
/** 4週のうち一部の週にしか記録が無いときの添え書き。 */
const partial = (counts: FunnelCounts, key: FunnelKey) => counts.weeks[key] > 0 && counts.weeks[key] < counts.total ? `${String(counts.total)}週のうち${String(counts.weeks[key])}週分` : null;

/** 直近4週の「表示 → クリック → 応募開始 → 応募（媒体）」を1段で見せる。段の間に、次へ進んだ率と前の4週との比べを置く。 */
export function PerformanceFunnel({ window: win, scope, stale = false }: { window: FunnelWindow | null; scope: string; /** 媒体の実績が今より前で止まっている。 */ stale?: boolean }) {
  if (!win) return <p className="lo-note" role="status">{scope}の週ごとの実績がまだ記録されていません。</p>;
  const { counts, previous } = win;
  const stages: { label: string; key: FunnelKey }[] = [
    { label: '表示', key: 'impressions' }, { label: 'クリック', key: 'clicks' }, { label: '応募開始', key: 'applyStarts' }, { label: '応募（媒体）', key: 'applications' },
  ];
  const rates = funnelRates(win);
  const worst = rates.reduce<number>((pick, rate, index) => rate.down && (pick < 0 || (rate.rate ?? 0) / (rate.previous ?? 1) < (rates[pick]?.rate ?? 0) / (rates[pick]?.previous ?? 1)) ? index : pick, -1);
  return <div className="lt-funnel" role="group" aria-label={`${stale ? '実績がある最後の' : '直近'}${String(FUNNEL_WEEKS)}週の流れ（${scope}）`}>
    <p className="lt-funnel-range">{md(win.start)}〜{md(addDays(win.end, 6))}の{String(FUNNEL_WEEKS)}週・{scope}。{stale ? `媒体の実績は${md(addDays(win.end, 6))}までで止まっています（掲載終了など）。上の帯の応募（HubSpot）は今日までの直近4週なので、期間が違います` : '上の帯の応募（HubSpot）とは期間が少しずれます'}{previous ? '（小さい数字は、その前の4週）' : '（その前の4週の実績は記録がありません）'}</p>
    <ol className="lt-funnel-row">
      {stages.flatMap((stage, index) => {
        const value = counts.values[stage.key]; const before = previous?.values[stage.key] ?? null;
        const note = partial(counts, stage.key);
        const items = [<li key={stage.key} className="lt-fstage"><span className="lt-flabel">{stage.label}</span><b className={value === null ? 'lt-fnone' : undefined}>{num(value)}</b>{note && <small>{note}</small>}{before !== null && <small>前4週 {num(before)}</small>}</li>];
        const rate = rates[index];
        if (rate) items.push(<li key={`${stage.key}-rate`} className={`lt-frate${rate.down ? ' lt-down' : rate.up ? ' lt-up' : ''}${worst === index ? ' lt-worst' : ''}`} aria-label={`${rate.label} ${pct(rate.rate)}${rate.previous !== null ? `、前の4週は${pct(rate.previous)}` : ''}`}>
          <span className="lt-flabel">{rate.label}</span><b>{pct(rate.rate)}</b>
          {rate.previous !== null && <small>{rate.down ? '▼ ' : rate.up ? '▲ ' : ''}前4週 {pct(rate.previous)}</small>}
          {rate.rate === null && index === 1 && counts.values.applyStarts === null && <small>応募開始の記録なし</small>}
        </li>);
        return items;
      })}
    </ol>
    {worst >= 0 && <p className="lt-funnel-hint">前の4週より落ちているのは「{rates[worst]?.label}」です。</p>}
  </div>;
}
