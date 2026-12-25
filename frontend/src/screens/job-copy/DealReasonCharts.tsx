import { useCallback, useMemo, useState } from 'react';
import { apiGet } from '../../api/client';
import { useReportPolling } from './useReportPolling';
import { ReportFreshness } from './ReportFreshness';
import { TallyGrid } from './HearingSummary';
import { HEARING_SCOPE_NOTE, HEARING_UNAVAILABLE_NOTE, tallyReport } from './hearingTally';
import type { ApplyReasonResponse } from './applyReasonCrosstabModel';

const PERIODS = [[1, '直近1か月'], [3, '直近3か月'], [6, '直近6か月']] as const;
/** サーバーが一度に受け付ける求人の数 */
const MAX_LISTINGS = 500;

/** 案件（または顧客）の求人に届いた応募の、応募理由と電話ヒアリングの答えを項目ごとに数えた図。 */
export function DealReasonCharts({ listingIds, noun }: { listingIds: readonly string[]; noun: string }) {
  const all = useMemo(() => [...new Set(listingIds.filter(id => /^\d+$/.test(id)))].sort(), [listingIds]);
  const ids = useMemo(() => all.slice(0, MAX_LISTINGS), [all]);
  const key = ids.join(',');
  const [data, setData] = useState<ApplyReasonResponse | null>(null);
  const [failed, setFailed] = useState(false);
  const [months, setMonths] = useState(6);
  const load = useCallback(async (signal: AbortSignal) => {
    if (!key) return false;
    const r = await apiGet<ApplyReasonResponse>(`/api/job-copy/apply-reasons?listings=${key}`, { signal });
    if (signal.aborted) return false;
    if (!r.ok || r.data.status === 'failed') { setFailed(true); setData(null); return false; }
    setFailed(false); setData(r.data);
    return r.data.status === 'preparing';
  }, [key]);
  useReportPolling(load, Boolean(key), 0);
  const report = data?.status === 'ready' ? data.report : undefined;
  const overview = useMemo(() => report ? tallyReport(report, { months }) : null, [report, months]);
  if (!key) return <p className="ds-note">この{noun}には求人が無いため、応募理由は数えられません。</p>;
  if (failed) return <p role="alert" className="ds-note">応募理由の集計を作れませんでした。</p>;
  if (!overview) return <p role="status" className="ds-note">応募理由の集計を作っています。</p>;
  return <section className="hs-section" aria-label={`${noun}の応募理由と電話ヒアリング`}>
    <ReportFreshness builtAt={data?.built_at} stale={data?.stale} refreshing={data?.refreshing} />
    <div className="ds-filter-line"><label>期間 <select value={months} onChange={e => { setMonths(Number(e.target.value)); }}>{PERIODS.map(([m, l]) => <option key={m} value={m}>{l}</option>)}</select></label></div>
    <h3>応募理由と電話ヒアリング<small>この{noun}の求人に届いた応募のうち、応募理由か電話ヒアリングに答えのある応募 {overview.answeredRows} 件を、項目ごとに答えのあった応募で数えています。複数の求人に届いた同じ応募は 1 回だけ数えます。</small></h3>
    {all.length > ids.length && <p role="status" className="ds-note">求人が {all.length} 件あるため、先頭の {ids.length} 件の求人に届いた応募だけを数えています。</p>}
    {overview.hearingUnavailable && <p role="status" className="ds-note">{HEARING_UNAVAILABLE_NOTE}</p>}
    <p className="lo-note">{HEARING_SCOPE_NOTE}</p>
    {overview.tallies.length ? <TallyGrid tallies={overview.tallies} prefix="deal-reasons" /> : <p className="lo-note">この期間に、答えのある応募はありません。</p>}
  </section>;
}
