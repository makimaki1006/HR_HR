import { useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { ApplicantReportList } from '../../generated/ApplicantReportList';
import type { ApplicantReportRow } from '../../generated/ApplicantReportRow';
import { backoff, runWhenDue } from '../../shared/preparingRetry';
import { formatDateJst, formatDateTimeJst } from './format';
import { ownerParams } from './OwnerTodo';
import { useConsultingTester } from '../../shell/consultingTester';
import { updateJobCopyQuery, useJobCopySearch } from './navigation';
import { GoLink, OutLink } from './Pressable';
import { demoApplicantReports } from './demoApplicantReports';
import './home.css';
import './applicant-reports.css';

const path = (query: string) => `/api/job-copy/applicant-reports?${query}`;
const usable = (data: ApplicantReportList) => data.status !== 'ready' || Array.isArray(data.rows);
const SHEET_PROBLEM = {
  missing: 'シートの URL が見つかりません（HubSpot の取引を確かめてください）',
  not_web: '取引に入っているシートの URL の形が正しくありません',
  other_company: '同じ会社と確かめられない取引のシートしか無いため、リンクを出していません',
};
/** サマリーに出す内訳。担当が確かめるもの（見つからない・同じ日）と、まだ分からないものを分ける。 */
function breakdown(rows: ApplicantReportRow[]): string {
  const count = (report: ApplicantReportRow['report']) => rows.filter(row => row.report === report).length;
  return ([['報告メールの記録が見つからない', count('unknown')], ['応募と同じ日の記録で前後が分からない', count('same_day')], ['まだ確かめられない', count('not_yet')], ['メールの記録を見られない', count('unavailable')]] as const)
    .filter(([, n]) => n > 0).map(([label, n]) => `${label} ${String(n)}件`).join('・');
}

/** サマリーの 1 行。いまはテスターだけに出す（ほかの人の画面からは API も呼ばない）。 */
export function ApplicantReportLine() {
  return useConsultingTester() ? <TesterLine /> : null;
}
/** 直近に応募があった案件があるときに出し、押すと一覧（view=applicants）へ移る。 */
function TesterLine() {
  const search = useJobCopySearch(); const query = ownerParams(search);
  const demo = new URLSearchParams(search).get('demo') === '1';
  const [loaded, setLoaded] = useState<{ query: string; data: ApplicantReportList | null } | null>(null);
  useEffect(() => {
    if (demo) return;
    const ctl = new AbortController(); const wait = backoff(5000); let mailRetries = 5;
    const load = async () => {
      const r = await apiGet<ApplicantReportList>(path(query), { signal: ctl.signal });
      if (ctl.signal.aborted) return;
      if (!r.ok || !usable(r.data)) { setLoaded({ query, data: null }); return; }
      if (r.data.status === 'preparing') { runWhenDue(ctl.signal, wait(), () => { void load(); }); return; }
      setLoaded({ query, data: r.data });
      // 再起動の直後など、メールの記録が手元に無いときだけ、少し待って取り直す。
      if (r.data.status === 'ready' && r.data.rows.length > 0 && r.data.mail_until === null && mailRetries-- > 0) runWhenDue(ctl.signal, wait(), () => { void load(); });
    };
    void load(); return () => { ctl.abort(); };
  }, [query, demo]);
  if (!demo && loaded?.query !== query) return null;
  const data = demo ? demoApplicantReports : loaded?.data;
  const open = <GoLink onClick={() => { updateJobCopyQuery({ view: 'applicants' }); }}>応募の報告を確かめる</GoLink>;
  if (data?.status !== 'ready') return <p className="jh-note ar-line-failed"><span>直近の応募と報告の記録を読み込めませんでした。</span>{open}</p>;
  if (data.rows.length === 0) return null;
  const detail = breakdown(data.rows);
  return <p className="jh-go-line"><span>直近{data.days}日に応募があった案件 {data.rows.length}件{detail && `（${detail}）`}{data.refresh_failed && ' ※前の集計です'}</span>{open}</p>;
}

function ReportState({ row, until }: { row: ApplicantReportRow; until: string | null }) {
  const mail = row.last_mail && `${formatDateJst(row.last_mail.date)} ${row.last_mail.subject || '件名なし'}`;
  const newer = row.checked_application !== null && row.checked_application !== row.latest_application;
  const pending = newer && <small>それより後の応募は、まだ確かめられません</small>;
  switch (row.report) {
    case 'after': return <><span className="ar-state">応募のあとに記録あり</span><small>{mail}</small><small>報告のメールか、件名を確かめてください</small></>;
    case 'same_day': return <><span className="ar-state is-unknown">同じ日に記録あり（前後は不明）</span><small>{mail}</small>{pending}</>;
    case 'unknown': return <><span className="ar-state is-unknown">不明</span><small>{formatDateJst(row.checked_application)} の応募のあとの記録が見つかりません</small>{mail && <small>それより前の記録：{mail}</small>}{pending}</>;
    case 'not_yet': return <><span className="ar-state">まだ確かめられない</span><small>メールの記録が {formatDateJst(until)} の途中までのため</small>{mail && <small>最後の記録：{mail}</small>}</>;
    case 'unavailable': return <><span className="ar-state">不明</span><small>メールの記録を見られません</small></>;
  }
}

/** 応募の報告。担当が新しい応募に気づき、顧客のシートと報告メールの確認画面を開くための一覧。ここからは送らない。 */
export function ApplicantReports() {
  const search = useJobCopySearch(); const query = ownerParams(search);
  const demo = new URLSearchParams(search).get('demo') === '1';
  const [data, setData] = useState<ApplicantReportList | null>(demo ? demoApplicantReports : null);
  const [error, setError] = useState(false); const [reload, setReload] = useState(0);
  const shownQuery = useRef(query);
  useEffect(() => {
    if (demo) return;
    // 担当者を切り替えたら、前の人の一覧は出したままにしない。
    if (shownQuery.current !== query) { shownQuery.current = query; setData(null); }
    const ctl = new AbortController(); const wait = backoff(2000);
    const load = async () => {
      const r = await apiGet<ApplicantReportList>(path(query), { signal: ctl.signal });
      if (ctl.signal.aborted) return;
      if (!r.ok || !usable(r.data)) { setError(true); return; }
      setData(prev => (r.data.status === 'preparing' && prev?.status === 'ready' ? prev : r.data)); setError(false);
      if (r.data.status === 'preparing') runWhenDue(ctl.signal, wait(), () => { void load(); });
    };
    void load(); return () => { ctl.abort(); };
  }, [query, reload, demo]);
  const ready = data?.status === 'ready' ? data : null;
  return <div className="jc-page"><main className="ar-main" id="job-details"><header><div><h1>応募の報告{ready && ` ${String(ready.rows.length)}件`}</h1>
    <p className="ar-sub">直近{data?.days ?? 7}日に応募があった、契約中の案件です。応募がシートに載っているかを確かめてから、顧客に報告してください。</p>
    {ready && <p className="ar-sub">応募の集計：{formatDateTimeJst(ready.facts_built_at, '時刻不明')} ／ メールの記録：{ready.mail_until ? `${formatDateJst(ready.mail_until)} の途中まで` : '読み込めていません。少し待ってから再読み込みしてください'}</p>}
  </div><button type="button" className="jc-button" onClick={() => { setReload(n => n + 1); }}>再読み込み</button></header>
    {error && <p role="alert">一覧を読み込めませんでした。再読み込みしてください。</p>}
    {!error && (!data || data.status === 'preparing') && <p role="status">応募を集計しています…</p>}
    {data?.status === 'failed' && <p role="alert">応募を集計できませんでした。時間を置いて再読み込みしてください。</p>}
    {ready?.refresh_failed && <p role="status">新しい集計を作れなかったため、前の集計を表示しています。</p>}
    {ready && <>
      <p className="ar-sub">報告したかどうかは、HubSpot に残ったメールから探しています（夜に更新）。残らないメールもあるため、「不明」は送っていないという意味ではありません。面接の連絡など、報告以外のメールが当たることもあります。</p>
      <p className="ar-sub">HubSpot に入っていない応募と、オプション契約だけに付く応募は出ません。{ready.ended_applications > 0 && `ほかに、終わった契約だけに付く応募が ${String(ready.ended_applications)}件あります。`}</p>
      {!ready.confirm_ready && ready.rows.length > 0 && <p className="ar-sub">報告メールの確認画面は、シートのメニュー「機能」→「機能1」で開きます。</p>}
      {ready.rows.length === 0 ? <p>直近{ready.days}日に応募があった、契約中の案件はありません。</p> : <div className="ar-scroll"><table className="ar-table" aria-label="応募の報告"><thead><tr><th scope="col">案件・顧客</th><th scope="col">担当</th><th scope="col">直近{ready.days}日の応募</th><th scope="col">報告メールの記録</th><th scope="col">報告する</th></tr></thead><tbody>
        {ready.rows.map(row => <tr key={row.deal_id}>
          <th scope="row"><button type="button" className="jc-go" onClick={() => { updateJobCopyQuery({ view: null, deal: row.deal_id, from: 'applicants' }); }}>{row.deal_name ?? '案件名未登録'}</button>{row.company && <small>{row.company}</small>}</th>
          <td className="ar-nowrap">{row.consultant ?? '未設定'}</td>
          <td className="ar-nowrap"><span className="ar-count">{row.applications}件</span><small>最後の応募 {formatDateJst(row.latest_application)}</small></td>
          <td><ReportState row={row} until={ready.mail_until} /></td>
          <td><div className="ar-links">{row.sheet_url ? <OutLink href={row.sheet_url} label="顧客シートを開く" name={`${row.deal_name ?? '案件'}の顧客シートを開く（新しいタブ）`} /> : <span className="ar-problem">{SHEET_PROBLEM[row.sheet_problem ?? 'missing']}</span>}
            {row.sheet_from_other_deal && row.sheet_url && <small>同じ会社の、別の契約の取引に入っているシートです</small>}
            {row.confirm_url && <OutLink href={row.confirm_url} label="報告メールの確認画面を開く" name={`${row.deal_name ?? '案件'}の報告メールの確認画面を開く（新しいタブ）`} />}</div></td>
        </tr>)}</tbody></table></div>}
    </>}
  </main></div>;
}
