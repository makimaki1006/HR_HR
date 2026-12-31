import { useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { ApplicantReportList } from '../../generated/ApplicantReportList';
import type { ApplicantReportRow } from '../../generated/ApplicantReportRow';
import { backoff, runWhenDue } from '../../shared/preparingRetry';
import { formatDateJst, formatDateTimeJst } from './format';
import { ownerParams } from './OwnerTodo';
import { useConsultingTester, useNavAdmin } from '../../shell/consultingTester';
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
/** サマリーに出す内訳。報告が要りそうなものを先に。 */
function breakdown(rows: ApplicantReportRow[]): string {
  const count = (report: ApplicantReportRow['report']) => rows.filter(row => row.report === report).length;
  const waiting = rows.reduce((n, row) => n + (row.report === 'unreported' ? row.unreported : 0), 0);
  return ([['HubSpot に報告の記録がない応募がある', count('unreported'), `（応募 ${String(waiting)}件）`], ['担当のメールが残っておらず確かめられない', count('no_log'), ''], ['メールをまだ読めておらず確かめられない', count('unread'), ''], ['報告が要るか確かめる', count('check'), ''], ['メールの記録を見られない', count('unavailable'), '']] as const)
    .filter(([, n]) => n > 0).map(([label, n, more]) => `${label} ${String(n)}件${more}`).join('、');
}
/** いまのメールまで読み終えていないので、少し待って取り直す状態。 */
const rereading = (status: ApplicantReportList['mail_status']) => status === 'loading' || status === 'stale' || status === 'updating';
const ago = (days: number) => (days === 0 ? '今日' : `${String(days)}日前`);

/** サマリーの 1 行。いまはテスターと管理者だけに出す（ほかの人の画面からは API も呼ばない）。 */
export function ApplicantReportLine() {
  const tester = useConsultingTester();
  const admin = useNavAdmin();
  return tester || admin ? <TesterLine /> : null;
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
      // 再起動の直後など、いまのメールをまだ読み終えていないときだけ、少し待って取り直す。
      if (r.data.status === 'ready' && r.data.rows.length > 0 && rereading(r.data.mail_status) && mailRetries-- > 0) runWhenDue(ctl.signal, wait(), () => { void load(); });
    };
    void load(); return () => { ctl.abort(); };
  }, [query, demo]);
  if (!demo && loaded?.query !== query) return null;
  const data = demo ? demoApplicantReports : loaded?.data;
  const open = <GoLink onClick={() => { updateJobCopyQuery({ view: 'applicants' }); }}>応募の報告を確かめる</GoLink>;
  if (data?.status !== 'ready') return <p className="jh-note arp-line-failed"><span>直近の応募と報告の記録を読み込めませんでした。</span>{open}</p>;
  if (data.rows.length === 0) return null;
  const detail = breakdown(data.rows);
  return <p className="jh-go-line"><span>直近{data.days}日に応募があった案件 {data.rows.length}件{detail && `（${detail}）`}{data.refresh_failed && ' ※前の集計です'}</span>{open}</p>;
}

type ReportMail = ApplicantReportRow['basis_mails'][number];
const SHOWN = 3;
/** そのメールを報告とみなした理由。件名で分かるときは出さない。 */
function why(mail: ReportMail): string {
  if (mail.names.length > 0) return `${mail.names.join('さん、')}さんの名前が入っています`;
  return mail.said ? `本文に「${mail.said}」とあります` : '';
}
function MailLink({ mail }: { mail: ReportMail }) {
  const label = `${formatDateTimeJst(mail.at, '時刻不明')} ${mail.subject || '件名なし'}`;
  return <OutLink href={mail.url} label={label} name={`${label}をHubSpotで開く（新しいタブ）`} />;
}
/** 記録ありとした根拠。メールと、選考が進んでいることの 2 つ。 */
function Basis({ row }: { row: ApplicantReportRow }) {
  const rest = row.basis_mails.length - SHOWN;
  const last = row.last_mail;
  return <>
    {last && <small>最後の報告：{ago(last.days_ago)}（{formatDateTimeJst(last.at, '時刻不明')}）{last.url !== row.basis_mails[0]?.url && (last.subject || '件名なし')}</small>}
    {row.basis_mails.length > 0 && <small>記録ありとした根拠のメール：</small>}
    {row.basis_mails.slice(0, SHOWN).map(m => <small key={m.url}><MailLink mail={m} />{`（${why(m) || '名前の無い知らせで、応募の時刻や人数が合っています'}）`}</small>)}
    {rest > 0 && <small>ほか {rest}通</small>}
    {row.by_stage > 0 && <small>{row.basis_mails.length > 0 ? `応募 ${String(row.applications)}件のうち ` : '応募 '}{row.by_stage}件は、書類選考・面接などに進んでいるため記録ありとしています{row.basis_mails.length === 0 && '（報告のメールは見つかっていません）'}</small>}
  </>;
}
function ReportState({ row, from }: { row: ApplicantReportRow; from: string | null }) {
  const last = row.last_mail;
  const mail = last
    ? <small>最後の報告：{ago(last.days_ago)}（{formatDateTimeJst(last.at, '時刻不明')}）{last.subject || '件名なし'}{why(last) && `（${why(last)}）`}</small>
    : <small>{formatDateJst(from)} 以降、{row.uncertain > 0 ? '報告とはっきり分かるメールはありません' : '報告の記録がありません'}</small>;
  const missing = <small>いちばん古い応募：{formatDateJst(row.unreported_since)}{row.unreported_days !== null && `（${ago(row.unreported_days)}）`}</small>;
  const check = <>{row.uncertain > 0 && <><small>この応募の報告か決めきれないメールがある応募 {row.uncertain}件：</small>
    {row.uncertain_mails.map(m => <small key={m.url}><MailLink mail={m} /></small>)}</>}
    {row.screened > 0 && <small>ペルソナ外・対象外・連絡不能で、報告の記録がない応募 {row.screened}件</small>}</>;
  const unread = row.unread > 0 && <small>メールをまだ読めておらず、確かめられない応募 {row.unread}件</small>;
  switch (row.report) {
    case 'unreported': return <><span className="arp-state is-missing">報告の記録なし {row.unreported}件</span>{missing}{mail}{check}{unread}</>;
    case 'no_log': return <><span className="arp-state is-unknown">確かめられない</span><small>担当のメールが HubSpot に残っていません</small>{missing}{mail}{check}{unread}</>;
    case 'unread': return <><span className="arp-state is-unknown">まだ確かめられない</span>{unread}{last && mail}{check}</>;
    case 'check': return <><span className="arp-state is-unknown">報告が要るか確かめる</span>{check}{last && mail}</>;
    case 'done': return <><span className="arp-state">記録あり</span><Basis row={row} /></>;
    case 'unavailable': return <><span className="arp-state is-unknown">不明</span><small>メールの記録を見られません</small></>;
  }
}
const mailTime = (data: ApplicantReportList) => data.mail_status === 'ready' || data.mail_status === 'stale' || data.mail_status === 'updating' ? `${formatDateTimeJst(data.mail_read_at, '時刻不明')} まで` : data.mail_status === 'loading' ? '読み込んでいます（1〜2分）' : '読み込めませんでした。時間を置いて再読み込みしてください';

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
      if (r.data.status === 'preparing' || (r.data.status === 'ready' && rereading(r.data.mail_status))) runWhenDue(ctl.signal, wait(), () => { void load(); });
    };
    void load(); return () => { ctl.abort(); };
  }, [query, reload, demo]);
  const ready = data?.status === 'ready' ? data : null;
  return <div className="jc-page"><main className="arp-main" id="job-details"><header><div><h1>応募の報告{ready && ` ${String(ready.rows.length)}件`}</h1>
    <p className="arp-sub">直近{data?.days ?? 7}日に応募があった、契約中の案件です。応募がシートに載っているかを確かめてから、顧客に報告してください。</p>
    {ready && <p className="arp-sub">応募の集計：{formatDateTimeJst(ready.facts_built_at, '時刻不明')} ／ メールの記録：{mailTime(ready)}</p>}
  </div><button type="button" className="jc-button" onClick={() => { setReload(n => n + 1); }}>再読み込み</button></header>
    {error && <p role="alert">一覧を読み込めませんでした。再読み込みしてください。</p>}
    {!error && (!data || data.status === 'preparing') && <p role="status">応募を集計しています…</p>}
    {data?.status === 'failed' && <p role="alert">応募を集計できませんでした。時間を置いて再読み込みしてください。</p>}
    {ready?.refresh_failed && <p role="status">新しい集計を作れなかったため、前の集計を表示しています。</p>}
    {ready?.mail_status === 'stale' && <p role="alert" className="arp-stale">{formatDateTimeJst(ready.mail_read_at, '時刻不明')} より後のメールを読み込めませんでした（読み直しています）。それより後に送った報告は、この一覧に出ていません。</p>}
    {ready?.mail_status === 'updating' && <p role="status" className="arp-updating">{formatDateTimeJst(ready.mail_read_at, '時刻不明')} より後のメールを読んでいます。終わると、この一覧は自動で新しくなります。</p>}
    {ready && <>
      <p className="arp-sub">応募ごとに、応募のあとに送った報告メールか、その方の名前が入った連絡が HubSpot にあるかを見ています。どの応募の報告か決めきれないメールは「報告が要るか確かめる」に出します。電話やチャットで伝えた分と、HubSpot に残らないメールは分かりません。待たせている日数の合計が大きい案件から並べています。</p>
      <p className="arp-sub">HubSpot に入っていない応募と、オプション契約だけに付く応募は出ません。{ready.ended_applications > 0 && `ほかに、終わった契約だけに付く応募が ${String(ready.ended_applications)}件あります。`}</p>
      {!ready.confirm_ready && ready.rows.length > 0 && <p className="arp-sub">報告メールの確認画面は、シートのメニュー「機能」→「機能1」で開きます。</p>}
      {ready.rows.length === 0 ? <p>直近{ready.days}日に応募があった、契約中の案件はありません。</p> : <div className="arp-scroll"><table className="arp-table" aria-label="応募の報告"><colgroup><col className="arp-col-deal" /><col className="arp-col-owner" /><col className="arp-col-count" /><col /><col className="arp-col-links" /></colgroup><thead><tr><th scope="col">案件・顧客</th><th scope="col">担当</th><th scope="col">直近{ready.days}日の応募</th><th scope="col">報告の記録</th><th scope="col">報告する</th></tr></thead><tbody>
        {ready.rows.map(row => <tr key={row.deal_id}>
          <th scope="row"><button type="button" className="jc-go" onClick={() => { updateJobCopyQuery({ view: null, deal: row.deal_id, from: 'applicants' }); }}>{row.deal_name ?? '案件名未登録'}</button>{row.company && <small>{row.company}</small>}</th>
          <td className="arp-nowrap">{row.consultant ?? '未設定'}</td>
          <td className="arp-nowrap"><span className="arp-count">{row.applications}件</span><small>最後の応募 {formatDateJst(row.latest_application)}</small></td>
          <td><ReportState row={row} from={ready.mail_from} /></td>
          <td><div className="arp-links">{row.sheet_url ? <OutLink href={row.sheet_url} label="顧客シートを開く" name={`${row.deal_name ?? '案件'}の顧客シートを開く（新しいタブ）`} /> : <span>{SHEET_PROBLEM[row.sheet_problem ?? 'missing']}</span>}
            {row.sheet_from_other_deal && row.sheet_url && <small>同じ会社の、別の契約の取引に入っているシートです</small>}
            {row.confirm_url && <OutLink href={row.confirm_url} label="報告メールの確認画面を開く" name={`${row.deal_name ?? '案件'}の報告メールの確認画面を開く（新しいタブ）`} />}</div></td>
        </tr>)}</tbody></table></div>}
    </>}
  </main></div>;
}
