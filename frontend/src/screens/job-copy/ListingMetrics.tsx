import { Fragment, useEffect, useMemo, useState } from 'react';
import { apiGet, AuthRequiredError } from '../../api/client';
import { usePreparingRetry } from '../../shared/preparingRetry';
import { jobsHref } from './ConsultantRisk';
import { mediaLabel } from './hubspotListings';
import type { HubSpotListing, PerfWindow } from './hubspotListings';
import { navigateJobCopy } from './navigation';
import { periodLabel } from './OccupationBulk';
import { PageNav } from './SharedTable';
import { ChoiceSwitch } from './StatusSwitch';

/** 求人一覧の数字の列。求人ごと・案件ごとで同じ並び・同じ計算にする。 */
export const METRIC_HEADS = ['閲覧', 'クリック', 'クリック率', '応募開始', '応募開始率', '応募（媒体）', '課金', 'クリック1回の課金', '応募1件あたり（媒体）'] as const;

const num = (value: number | null | undefined) => value == null ? '—' : value.toLocaleString('ja-JP');
const yen = (value: number | null | undefined) => value == null ? '—' : `¥${Math.round(value).toLocaleString('ja-JP')}`;
const pct = (value: number | null) => value === null ? '—' : `${value.toFixed(1)}%`;
const rate = (top: number | null | undefined, bottom: number | null | undefined) => top == null || !bottom ? null : top / bottom * 100;
const per = (cost: number | null | undefined, count: number | null | undefined) => cost == null || !count ? null : cost / count;

interface Metric { key: string; now: number | null; before: number | null; text: (value: number | null) => string; /** 下がると良い数（単価）。 */ lowerIsBetter?: boolean }

function metricsOf(now: PerfWindow | null | undefined, before: PerfWindow | null | undefined): Metric[] {
  const pick = (window: PerfWindow | null | undefined, key: keyof PerfWindow) => window?.[key] ?? null;
  const both = (make: (w: PerfWindow | null | undefined) => number | null) => [make(now), before ? make(before) : null] as const;
  const plain = (key: keyof PerfWindow, text: (value: number | null) => string = num): Metric => ({ key, now: pick(now, key), before: before ? pick(before, key) : null, text });
  const derived = (key: string, make: (w: PerfWindow | null | undefined) => number | null, text: (value: number | null) => string, lowerIsBetter = false): Metric => { const [a, b] = both(make); return { key, now: a, before: b, text, lowerIsBetter }; };
  return [
    plain('impressions'),
    plain('clicks'),
    derived('ctr', w => rate(w?.clicks, w?.impressions), pct),
    plain('apply_starts'),
    derived('start_rate', w => rate(w?.apply_starts, w?.clicks), pct),
    plain('applications'),
    plain('cost_yen', yen),
    derived('cpc', w => per(w?.cost_yen, w?.clicks), yen, true),
    derived('cpa', w => per(w?.cost_yen, w?.applications), yen, true),
  ];
}

/** 前の 4 週より 1 割以上動いたら色を付ける（求人ページのまとめと同じ決まり）。 */
function MetricCell({ metric, partial }: { metric: Metric; partial: boolean }) {
  const move = metric.now !== null && metric.before !== null && metric.before > 0 ? metric.now / metric.before - 1 : null;
  const up = move !== null && move >= 0.1; const down = move !== null && move <= -0.1;
  const good = up ? !metric.lowerIsBetter : down ? metric.lowerIsBetter === true : null;
  return <td className={`ob-num lm-cell${good === true ? ' lm-good' : good === false ? ' lm-bad' : ''}`}>
    {metric.text(metric.now)}{partial && metric.now !== null && <span className="lm-mark" title="この数を持たない求人を除いた合計です">※</span>}
    {metric.before !== null && <small>{up ? '▲' : down ? '▼' : ''}前 {metric.text(metric.before)}</small>}
  </td>;
}

/** 求人ごとの行の数字の列。 */
export function ListingMetricCells({ recent }: { recent: (PerfWindow & { period_start: string; period_end: string; previous?: PerfWindow | null }) | null | undefined }) {
  const metrics = metricsOf(recent, recent?.previous ?? null);
  return <>
    <td className="lb-nowrap lm-period">{recent ? periodLabel(recent.period_start, recent.period_end) : '実績なし'}</td>
    {metrics.map(metric => <MetricCell key={metric.key} metric={metric} partial={false} />)}
  </>;
}

interface DealMetricRow {
  id: string; media: HubSpotListing['media']; name: string | null; company: string | null;
  listings: number; included: number; older: number; no_perf: number;
  period_start: string | null; period_end: string | null;
  recent: PerfWindow; previous: PerfWindow; partial: string[];
  hubspot_recent: number | null; hubspot_previous: number | null;
}
interface DealMetricsPage { status: 'ready' | 'preparing' | 'failed'; rows: DealMetricRow[]; applications_status?: string }

type SortKey = 'name' | 'impressions' | 'clicks' | 'ctr' | 'apply_starts' | 'start_rate' | 'applications' | 'cost_yen' | 'cpc' | 'cpa' | 'hubspot';
const PAGE = 50;

type MediaFilter = 'all' | 'hrh' | 'airwork';
/** 求人一覧の「案件ごと」。案件に結び付いた求人の媒体の実績を、案件と媒体の組ごとに足した表。行を押すと案件のページへ移る。 */
export function DealMetricsTable({ search, ownerQuery }: { search: string; ownerQuery: string }) {
  const [page, setPage] = useState<DealMetricsPage | null>(null);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);
  const [text, setText] = useState('');
  const [media, setMedia] = useState<MediaFilter>('all');
  const [sort, setSort] = useState<SortKey>('impressions');
  const [descending, setDescending] = useState(true);
  const [offset, setOffset] = useState(0);
  const [loadedKey, setLoadedKey] = useState('');
  const key = `${ownerQuery}|${String(reload)}`;
  useEffect(() => {
    const controller = new AbortController();
    void apiGet<DealMetricsPage>(`/api/job-copy/listings/by-deal?${ownerQuery}`, { signal: controller.signal, timeoutMs: 120_000 }).then(result => {
      if (controller.signal.aborted) return;
      setLoadedKey(key);
      if (!result.ok) { setError(result.error instanceof AuthRequiredError ? 'Googleでログインしてから再取得してください。' : '案件の数字を読み込めませんでした。時間を置いて再取得してください。'); return; }
      setError(''); setPage(result.data);
    });
    return () => { controller.abort(); };
  }, [ownerQuery, key]);
  usePreparingRetry(page?.status === 'preparing', 5_000, loadedKey, () => { setReload(n => n + 1); }, key);

  const rows = useMemo(() => {
    const q = text.trim().toLowerCase();
    const value = (row: DealMetricRow): number | string | null => {
      const m = metricsOf(row.recent, row.previous);
      if (sort === 'name') return row.name ?? '';
      if (sort === 'hubspot') return row.hubspot_recent;
      return m.find(metric => metric.key === sort)?.now ?? null;
    };
    return (page?.rows ?? [])
      .filter(row => media === 'all' || row.media === media)
      .filter(row => !q || `${row.name ?? ''} ${row.company ?? ''}`.toLowerCase().includes(q))
      .sort((a, b) => {
        const x = value(a); const y = value(b);
        // 値の無い行は、並べる向きによらず下に置く。
        if (x === null || y === null) return x === y ? 0 : x === null ? 1 : -1;
        const order = typeof x === 'string' ? x.localeCompare(String(y), 'ja') : x - Number(y);
        return descending ? -order : order;
      });
  }, [page, text, media, sort, descending]);
  const shown = rows.slice(offset, offset + PAGE);
  const head = (label: string, sortKey: SortKey) => <th scope="col" className={sortKey === 'name' ? 'lb-title' : 'ob-num'} aria-sort={sort === sortKey ? descending ? 'descending' : 'ascending' : 'none'}>
    <button type="button" className="lm-sort" onClick={() => { setOffset(0); if (sort === sortKey) setDescending(!descending); else { setSort(sortKey); setDescending(sortKey !== 'name'); } }}>{label}{sort === sortKey ? descending ? ' ▼' : ' ▲' : ''}</button>
  </th>;
  const sortKeys: SortKey[] = ['impressions', 'clicks', 'ctr', 'apply_starts', 'start_rate', 'applications', 'cost_yen', 'cpc', 'cpa'];
  const open = (id: string) => { navigateJobCopy(new URL(jobsHref(search, id), window.location.origin)); };
  return <>
    <div className="ob-controls">
      <label className="ob-search"><span className="jc-visually-hidden">案件名・顧客名で探す</span><input type="search" value={text} placeholder="案件名・顧客名で探す" onChange={event => { setText(event.target.value); setOffset(0); }} /></label>
      <ChoiceSwitch label="媒体" value={media} options={[{ key: 'all', label: 'すべての媒体' }, { key: 'airwork', label: 'AirWork' }, { key: 'hrh', label: 'HRハッカー' }]} onChange={next => { setMedia(next); setOffset(0); }} />
    </div>
    {error && <p role="alert" className="ob-error">{error}</p>}
    {page?.status === 'preparing' && <p role="status">案件の数字を準備しています。しばらくお待ちください。</p>}
    {page?.status === 'failed' && <p role="alert" className="ob-error">案件の情報を読み込めませんでした。<button type="button" className="jc-button" onClick={() => { setReload(n => n + 1); }}>再取得</button></p>}
    <section className="ob-table-wrap lm-wrap" aria-label="案件ごとの数字" aria-busy={loadedKey !== key}>
      <table className="ob-table lb-table">
        <thead><tr>{head('案件 ／ 顧客', 'name')}<th scope="col">媒体</th><th scope="col">求人</th><th scope="col">媒体の実績の期間</th>{METRIC_HEADS.map((label, index) => <Fragment key={label}>{head(label, sortKeys[index] ?? 'impressions')}</Fragment>)}{head('応募（HubSpot・案件の合計・直近4週）', 'hubspot')}</tr></thead>
        <tbody>
          {shown.map(row => {
            const metrics = metricsOf(row.recent, row.previous);
            const keys: Record<string, string[]> = { ctr: ['clicks', 'impressions'], start_rate: ['apply_starts', 'clicks'], cpc: ['cost_yen', 'clicks'], cpa: ['cost_yen', 'applications'] };
            const partialIn = (metric: Metric, side: 'recent' | 'previous') => (keys[metric.key] ?? [metric.key]).some(k => row.partial.includes(`${side}.${k}`));
            const isPartial = (metric: Metric) => partialIn(metric, 'recent');
            // 前の 4 週が一部の求人だけの合計なら、比べる相手が違うので前の数を出さない。
            for (const metric of metrics) if (partialIn(metric, 'previous') || partialIn(metric, 'recent')) metric.before = null;
            return <tr key={`${row.id}-${row.media}`} onClick={event => { if (!(event.target as HTMLElement).closest('button, a')) open(row.id); }}>
              <th scope="row"><button type="button" className="jc-row-name" onClick={() => { open(row.id); }}>{row.name ?? '案件名なし'}</button><div className="ob-sub">{row.company ?? '顧客名なし'}</div></th>
              <td className="lb-nowrap">{mediaLabel(row.media)}</td>
              <td className="lb-nowrap">{row.included}／{row.listings} 件{(row.older > 0 || row.no_perf > 0) && <small className="lm-note">{row.older > 0 ? `期間が古い ${String(row.older)}件` : ''}{row.older > 0 && row.no_perf > 0 ? '・' : ''}{row.no_perf > 0 ? `実績なし ${String(row.no_perf)}件` : ''}</small>}</td>
              <td className="lb-nowrap lm-period">{row.period_start && row.period_end ? periodLabel(row.period_start, row.period_end) : '実績なし'}</td>
              {metrics.map(metric => <MetricCell key={metric.key} metric={metric} partial={isPartial(metric)} />)}
              <td className="ob-num lm-cell">{num(row.hubspot_recent)}{row.hubspot_previous !== null && <small>前 {num(row.hubspot_previous)}</small>}</td>
            </tr>;
          })}
          {!shown.length && page?.status === 'ready' && <tr><td colSpan={METRIC_HEADS.length + 5} className="ob-empty">{text ? '一致する案件はありません。' : '担当の案件はありません。'}</td></tr>}
          {!page && !error && <tr><td colSpan={METRIC_HEADS.length + 5} className="ob-empty" role="status">読み込み中…</td></tr>}
        </tbody>
      </table>
    </section>
    <PageNav className="ob-paging" label="案件のページ送り" size={PAGE} hasPrev={offset > 0} hasNext={offset + PAGE < rows.length} onPrev={() => { setOffset(Math.max(0, offset - PAGE)); }} onNext={() => { setOffset(offset + PAGE); }}>{rows.length ? `${String(offset + 1)}〜${String(offset + shown.length)} 件目 ／ ${String(rows.length)} 件` : '0 件'}</PageNav>
    <p className="ob-note">媒体の数字（閲覧＝媒体で求人が表示された回数・クリック・応募開始・応募（媒体）・課金）は、HRハッカー（Indeed）・AirWork の週ごとの実績を、案件に結び付いた求人で、案件と媒体の組ごとに足したものです（1 つの案件に AirWork と HRハッカーの求人があれば 2 行になります）。求人ごとに実績の最新の週が違うので、案件の中でいちばん新しい 4 週がそろう求人だけを足しています（そろわない求人は「期間が古い」に数えます）。小さい数字は、その前の 4 週です（足した求人のどれかでその数が無い週があるときは出しません）。※ は、その数を持たない求人を除いた合計です。応募（HubSpot）は、案件に記録された応募の今日までの 4 週で、媒体の期間とは違います。媒体に分けられないため、同じ案件の行には同じ数を出しています。列の見出しを押すと並べ替えます。</p>
  </>;
}

