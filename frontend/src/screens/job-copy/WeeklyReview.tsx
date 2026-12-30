import { useCallback, useEffect, useState } from 'react';
import type { MouseEvent } from 'react';
import { apiGet, apiPost, ApiHttpError } from '../../api/client';
import type { WorkspaceResponse } from '../../generated/WorkspaceResponse';
import { classifyPatch } from '../crm/crmWrite';
import type { WriteApi } from '../crm/crmWrite';
import { useCrmWrite, WRITES_OFF_NOTE } from '../crm/useCrmWrite';
import type { EditSchema, OperationStatus, PatchResponse, PropValues } from '../crm/writeTypes';
import { ExpiryDays, jobsHref } from './ConsultantRisk';
import { OverdueBadge, defaultTodoDate, todoRequest, validTodoDate } from './NextTodo';
import { ownerParams } from './OwnerTodo';
import { navigateJobCopy, rememberDealName, useJobCopySearch } from './navigation';
import { formatDateJst } from './format';
import { zoomNote } from '../../shared/zoomNote';
import { backoff, runWhenDue } from '../../shared/preparingRetry';
import { useConsultingTester, useNavAdmin } from '../../shell/consultingTester';
import './consultant-risk.css';
import './next-todo.css';
import './weekly-review.css';

/** 理由 1 つ（点数は仮。設定 `WEEKLY_REVIEW_SETTINGS` で変える）。 */
export interface WeeklyReviewReason { key: string; text: string; points: number }
export interface WeeklyReviewRow {
  deal_id: string;
  name: string | null;
  company: string | null;
  consultant: string | null;
  score: number;
  reasons: WeeklyReviewReason[];
  days_left: number | null;
  days_since_contact: number | null;
  /** 接触の記録を読めていないときは null。 */
  n_contact: number | null;
  mtg_days: number | null;
  actionyotei: string | null;
  actionnaiyou: string | null;
}
export interface WeeklyReviewGroup {
  consultant: string;
  /** 理由のある案件の件数（上限で切る前の数）。 */
  total: number;
  /** 並びは確定している。最初は `limit` 件だけ出し、残りは「残りを見る」で開く。 */
  rows: WeeklyReviewRow[];
}
export interface WeeklyReviewResponse {
  status: string;
  as_of?: string | null;
  /** 次の手の保存が開いているか（`WEEKLY_REVIEW_WRITES_ENABLED`）。 */
  writes_enabled: boolean;
  applications_status?: 'ready' | 'preparing' | 'failed';
  applications_period?: string;
  zoom_status?: 'ready' | 'stale' | 'missing';
  zoom_last_success_at?: string | null;
  problems?: string[];
  groups?: WeeklyReviewGroup[];
  /** 1 人あたりに最初に出す件数（設定 `max_per_consultant`）。 */
  limit?: number;
  hubspot_portal_id?: string;
  refreshing?: boolean;
  refresh_failed?: boolean;
}

/** 保存の栓が閉じているときに出す文（設定 `WEEKLY_REVIEW_WRITES_ENABLED` が無いとき）。 */
export const WEEKLY_REVIEW_SAVING_OFF_NOTE = 'まだ保存されません（次の手はこの画面の下書きだけです。保存の設定を開くと HubSpot の案件に書きます）';
/** テスターでも管理者でもない人に出す文。 */
export const WEEKLY_REVIEW_FORBIDDEN_NOTE = '今週の見直しは、テスターと管理者だけが使えます。';
/** 1 人あたりに最初に出す件数（応答に無いときの既定）。 */
export const WEEKLY_REVIEW_DEFAULT_LIMIT = 10;

const ACTION_FIELDS = ['actionyotei', 'actionnaiyou'] as const;

/** 次の手の下書き（行ごとに持つ。別の行を開いても消えない）。 */
export interface WeeklyReviewDraft { due: string; content: string }

/**
 * 次の手の保存は、案件管理のうちのこの画面用の口（`POST /api/job-copy/weekly-review/{id}/next-action`）へ送る。
 * サーバー側で `WEEKLY_REVIEW_WRITES_ENABLED` を見て、閉じていれば HubSpot に触れずに断る。
 * 開いているときは、既存の書き込みの経路（`PATCH /api/crm/deals/{id}`）をそのまま通る。
 */
export const weeklyReviewWriteApi: WriteApi = {
  editSchema: (dealId, signal) => apiGet<EditSchema>(`/api/crm/edit-schema?deal_id=${encodeURIComponent(dealId)}`, { signal, timeoutMs: 35_000 }),
  patchDeal: async (dealId, body) => {
    const result = await apiPost<PatchResponse>(`/api/job-copy/weekly-review/${encodeURIComponent(dealId)}/next-action`, body, { timeoutMs: 35_000 });
    if (!result.ok && result.error instanceof ApiHttpError && result.error.status === 403) {
      const body = result.error.body as { code?: string } | undefined;
      if (body?.code === 'weekly_review_writes_disabled') return { kind: 'writes_disabled' };
    }
    return classifyPatch(result);
  },
  operation: operationId => apiGet<OperationStatus>(`/api/crm/operations/${encodeURIComponent(operationId)}`, { timeoutMs: 15_000 }),
};

/** 最後の接触の欄（案件管理のアラート案件と同じ言い方）。 */
export function lastContactText(row: WeeklyReviewRow): string {
  if (row.days_since_contact !== null) return `${String(row.days_since_contact)}日前`;
  return row.n_contact === null ? '未取得' : '記録なし';
}

/** 1 行の「次の手」を入れる欄。保存の栓が閉じているときは下書きだけ（保存ボタンは出さない）。 */
export function WeeklyReviewActionForm({ row, savingEnabled, draft, onDraft, onClose, onSaved }: { row: WeeklyReviewRow; savingEnabled: boolean; draft: WeeklyReviewDraft; onDraft: (draft: WeeklyReviewDraft) => void; onClose: () => void; onSaved: () => void }) {
  const [base, setBase] = useState<PropValues | null>(null);
  const [error, setError] = useState('');
  const refresh = useCallback(() => { onSaved(); }, [onSaved]);
  const write = useCrmWrite({ dealId: row.deal_id, api: weeklyReviewWriteApi, onSaved: refresh });
  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<WorkspaceResponse>(`/api/crm/workspace/deals/${encodeURIComponent(row.deal_id)}?deal_props=${ACTION_FIELDS.join(',')}&fresh=1&deal_only=1`, { signal: ctl.signal }).then(r => {
      if (ctl.signal.aborted) return;
      if (r.ok && !r.data.partial.some(p => p.part === 'selected_properties')) { setBase(r.data.selected.deal); setError(''); }
      else setError('予定を取得できませんでした。開き直してください。');
    });
    return () => { ctl.abort(); };
  }, [row.deal_id]);
  const schema = write.schema.phase === 'ready' ? write.schema.schema : null;
  const options = schema?.editable.find(p => p.object === 'deal' && p.name === 'actionnaiyou')?.options ?? [];
  const statuses = Object.values(write.statuses);
  const busy = statuses.some(s => s.phase === 'saving' || s.phase === 'queued');
  const saved = statuses.length > 0 && statuses.every(s => s.phase === 'saved');
  const queued = statuses.some(s => s.phase === 'queued');
  const failures = statuses.flatMap(s => s.phase === 'error' || s.phase === 'invalid' ? [s.message] : []);
  const display = (name: string, value: string | null | undefined) => name === 'actionyotei' ? formatDateJst(value ?? null, '未登録') : options.find(o => o.value === value)?.label ?? '未登録';
  const editable = ACTION_FIELDS.every(name => schema?.editable.some(p => p.object === 'deal' && p.name === name));
  const { due, content } = draft;
  return <div className="wr-action">
    <p className="nt-current">現在の予定：{display('actionyotei', base?.actionyotei)} ・ {display('actionnaiyou', base?.actionnaiyou)}</p>
    <label>日付<input type="text" inputMode="numeric" placeholder="YYYY/MM/DD" value={due.replaceAll('-', '/')} disabled={busy} onChange={e => { onDraft({ ...draft, due: e.target.value.replaceAll('/', '-') }); }} /></label>
    {due.length >= 10 && !validTodoDate(due) && <p role="alert">存在する日付を YYYY/MM/DD で入力してください。</p>}
    <label>内容<select value={content} disabled={busy} onChange={e => { onDraft({ ...draft, content: e.target.value }); }}><option value="">選んでください</option>{options.map(o => <option value={o.value} key={o.value}>{o.label}</option>)}</select></label>
    {!base && !error && <p role="status">予定を確認しています…</p>}
    {error && <p role="alert">{error}</p>}
    {!savingEnabled && <p role="status" className="wr-draft">{WEEKLY_REVIEW_SAVING_OFF_NOTE}</p>}
    {savingEnabled && write.writesEnabled === false && <p role="status">{WRITES_OFF_NOTE}</p>}
    {saved && <p role="status" className="nt-green">保存済み</p>}
    {busy && <p role="status" className="nt-yellow">{queued ? '一時保存済み・HubSpotへの反映待ち' : '保存しています…'}</p>}
    {failures.length > 0 && <p role="alert" className="nt-red">{[...new Set(failures)].join(' ')}</p>}
    {write.conflict && <div role="alert" className="nt-red"><p>ほかの更新があります。現在の値を確認してください。</p>{ACTION_FIELDS.map(name => <p key={name}>{name === 'actionyotei' ? '日付' : '内容'}：現在「{display(name, write.conflict?.current[name])}」</p>)}<button className="jc-button" onClick={() => { write.resolveConflict('theirs'); }}>現在の値を使う</button><button className="jc-button" onClick={() => { write.resolveConflict('mine'); }}>確認して入力した値で保存</button></div>}
    <div className="wr-action-buttons">
      {savingEnabled && <button className="jc-button" disabled={!base || !validTodoDate(due) || !content || busy || !!write.conflict || !editable} onClick={() => { if (base) void write.save(todoRequest(row.deal_id, base, due, content)); }}>保存</button>}
      <button className="jc-button" disabled={statuses.some(s => s.phase === 'saving')} onClick={onClose}>閉じる</button>
    </div>
  </div>;
}

/** 週 1 の案件の見直し。担当ごとに、今週見る案件だけを理由つきで上から並べる。 */
export function WeeklyReview() {
  const search = useJobCopySearch();
  const query = ownerParams(search);
  const tester = useConsultingTester();
  const admin = useNavAdmin();
  const allowed = tester || admin;
  const [data, setData] = useState<WeeklyReviewResponse | null>(null);
  const [error, setError] = useState<'forbidden' | 'failed' | null>(null);
  const [reload, setReload] = useState(0);
  const [open, setOpen] = useState<string | null>(null);
  /** 行ごとの下書き。別の行を開いても、この画面を離れるまでは残す。 */
  const [drafts, setDrafts] = useState<Record<string, WeeklyReviewDraft>>({});
  /** 残り（上限の先の行）を開いた担当。 */
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  useEffect(() => {
    if (!allowed) return;
    const ctl = new AbortController(); const wait = backoff(2000);
    const load = async () => {
      const r = await apiGet<WeeklyReviewResponse>(`/api/job-copy/weekly-review?${query}`, { signal: ctl.signal, timeoutMs: 120_000 });
      if (ctl.signal.aborted) return;
      if (r.ok) {
        setData(r.data); setError(null);
        // 集計中・取り直し中・応募の集計がまだのときは、できたら読み直す（止まったままにしない）。
        if (r.data.status === 'preparing' || r.data.refreshing || r.data.applications_status === 'preparing') runWhenDue(ctl.signal, wait(), () => { void load(); });
      } else setError(r.error instanceof ApiHttpError && r.error.status === 403 ? 'forbidden' : 'failed');
    };
    void load(); return () => { ctl.abort(); };
  }, [query, reload, allowed]);
  const ready = data?.status === 'ready' ? data : null;
  const groups = ready?.groups ?? [];
  const limit = ready?.limit ?? WEEKLY_REVIEW_DEFAULT_LIMIT;
  const zoom = ready ? zoomNote(ready) : '';
  const openDeal = (row: WeeklyReviewRow) => (e: MouseEvent<HTMLAnchorElement>) => { e.preventDefault(); rememberDealName(row.deal_id, row.name); navigateJobCopy(new URL(e.currentTarget.href)); };
  const draftOf = (id: string): WeeklyReviewDraft => drafts[id] ?? { due: defaultTodoDate(), content: '' };
  return <div className="jc-page"><main className="cr-main" id="job-details">
    <header><div>
      <h1>今週の見直し</h1>
      {ready && <p className="cr-asof">{formatDateJst(ready.as_of ?? null, '集計日不明')}のデータ{ready.applications_period ? ` ／ 応募の減り方は ${ready.applications_period} まで` : ''}</p>}
    </div><button className="jc-button" onClick={() => { setReload(n => n + 1); }}>再読み込み</button></header>
    {!allowed && <p role="alert">{WEEKLY_REVIEW_FORBIDDEN_NOTE}</p>}
    {allowed && error === 'forbidden' && <p role="alert">{WEEKLY_REVIEW_FORBIDDEN_NOTE}</p>}
    {allowed && error === 'failed' && <p role="alert">今週の見直しを読み込めませんでした。再読み込みしてください。</p>}
    {allowed && !error && !data && <p role="status">案件を集計しています…</p>}
    {allowed && data?.status === 'preparing' && <p role="status">案件を集計しています…</p>}
    {allowed && data?.status === 'failed' && <p role="alert">案件を取得できませんでした。再読み込みしてください。</p>}
    {zoom && <p className="cr-zoom" role="status">{zoom}</p>}
    {ready && !ready.writes_enabled && <p role="status" className="wr-draft">{WEEKLY_REVIEW_SAVING_OFF_NOTE}</p>}
    {ready?.refresh_failed && <p>前に取得した担当と予定を表示しています。</p>}
    {ready?.problems?.map(problem => <p key={problem} role="note" className="wr-problem">{problem}</p>)}
    {ready && groups.length === 0 && <p>今週見る案件はありません。</p>}
    {ready && groups.map(group => {
      const shown = expanded[group.consultant] ? group.rows : group.rows.slice(0, limit);
      const rest = group.rows.length - shown.length;
      return <section key={group.consultant} aria-label={`${group.consultant}の今週の見直し`}>
        <h2>{group.consultant} <small>理由のある案件 {group.total} 件のうち {shown.length} 件</small></h2>
        <div className="cr-scroll"><table className="wr-table">
          <thead><tr>{['案件・顧客', '理由', '満了まで', '最後の接触', '次の手'].map(label => <th key={label}>{label}</th>)}</tr></thead>
          <tbody>{shown.map(row => <tr key={row.deal_id}>
            <th scope="row"><a className="jc-row-name" href={jobsHref(search, row.deal_id)} onClick={openDeal(row)}>{row.name ?? '案件名なし'}</a><small>{row.company ?? '顧客未登録'}</small></th>
            <td><ul className="cr-flags">{row.reasons.map((reason, i) => <li key={`${reason.key}-${String(i)}`}>{reason.text}</li>)}</ul></td>
            <td className="cr-nowrap"><ExpiryDays days={row.days_left} empty="未登録" /></td>
            <td className="cr-nowrap">{lastContactText(row)}</td>
            <td>
              <span className="cr-date">{formatDateJst(row.actionyotei, '予定なし')}</span><OverdueBadge due={row.actionyotei} /><small>{row.actionnaiyou ?? '内容未登録'}</small>
              {open === row.deal_id
                ? <WeeklyReviewActionForm row={row} savingEnabled={ready.writes_enabled} draft={draftOf(row.deal_id)} onDraft={draft => { setDrafts(current => ({ ...current, [row.deal_id]: draft })); }} onClose={() => { setOpen(null); }} onSaved={() => { setReload(n => n + 1); }} />
                : <button type="button" className="jc-button" onClick={() => { setOpen(row.deal_id); }}>次の手を入れる</button>}
            </td>
          </tr>)}</tbody>
        </table></div>
        {rest > 0 && <p className="wr-more"><button type="button" className="jc-button" onClick={() => { setExpanded(current => ({ ...current, [group.consultant]: true })); }}>残り {rest} 件を見る</button></p>}
      </section>;
    })}
  </main></div>;
}
