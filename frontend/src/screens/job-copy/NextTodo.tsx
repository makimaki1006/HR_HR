import { useCallback, useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { WorkspaceResponse } from '../../generated/WorkspaceResponse';
import { useCrmWrite, WRITES_OFF_NOTE } from '../crm/useCrmWrite';
import { fieldKey } from '../crm/writeModel';
import type { SaveRequest } from '../crm/writeModel';
import type { PropValues } from '../crm/writeTypes';
import { contractWriteApi } from './dealContractApi';
import { formatDateJst } from './format';
import { backoff, runWhenDue } from '../../shared/preparingRetry';
import { todayJst } from './timelineModel';
import { dayOf } from './DealHeading';
import './next-todo.css';

const FIELDS = ['actionyotei', 'actionnaiyou'] as const;
export function defaultTodoDate(now = new Date()): string {
  return new Date(now.getTime() + (9 + 7 * 24) * 3600_000).toISOString().slice(0, 10);
}
export function validTodoDate(value: string): boolean {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
  const parsed = new Date(`${value}T00:00:00Z`);
  return Number.isFinite(parsed.getTime()) && parsed.toISOString().slice(0, 10) === value;
}
export function todoRequest(dealId: string, base: PropValues, due: string, content: string): SaveRequest {
  return { dealId, changes: FIELDS.map(name => ({ object: 'deal' as const, name, base: base[name] ?? null, value: name === 'actionyotei' ? due : content })) };
}
export interface TodoReason { kind: 'expiration' | 'expired' | 'contact' | 'stalled' | 'first_contract' | 'nps' | 'target' | 'cpa' | 'mtg' | 'mtg_gap'; text: string; strong?: boolean; unlinked_mtg?: boolean }
/** 「MTGが60日以上空いている」に添える。同じ会社に、案件へ結び付いていないMTG録画があるときの一覧への入口。 */
export function UnlinkedMtgLink() {
  return <a className="nt-unlinked" href="/app/job-copy?view=unlinked" onClick={event => { event.stopPropagation(); }}>未連携のMTGあり</a>;
}
export function ReasonChips({ reasons }: { reasons: TodoReason[] }) {
  return <span className="nt-reasons">{reasons.map(reason => <span className="nt-reason-item" key={reason.kind}><span className={`nt-reason${reason.strong ? ' nt-strong' : ''}`}>{reason.text}</span>{reason.unlinked_mtg && <UnlinkedMtgLink />}</span>)}</span>;
}
/** 予定を入れるボタン・小窓の題。予定があるときは「済みにして次を入れる」とそろえる。 */
export function nextTodoLabel(hasPlan: boolean): string {
  return hasPlan ? 'この予定を済みにして、次の予定を入れる' : '次の予定を入れる';
}
/** 予定の日が今日より前なら何日過ぎたか。過ぎていない・日付が無いときは null。 */
export function overdueDays(due: string | null | undefined, today = todayJst()): number | null {
  const day = dayOf(due);
  if (!day) return null;
  const days = Math.round((Date.parse(`${today}T00:00:00Z`) - Date.parse(`${day}T00:00:00Z`)) / 86_400_000);
  return days > 0 ? days : null;
}
/** 過ぎた予定の赤い札「◯日過ぎています」。 */
export function OverdueBadge({ due, expiration = null }: { due: string | null | undefined; /** 契約満了日。満了から8週を過ぎた案件は、やることに出さないので赤い札にしない。 */ expiration?: string | null }) {
  const days = overdueDays(due);
  const sinceEnd = overdueDays(expiration);
  if (days !== null && sinceEnd !== null && sinceEnd >= 56) return <span className="nt-note">（満了から{sinceEnd}日たった案件のため、次のアクションの予定には出していません）</span>;
  return days === null ? null : <span className="nt-overdue">{days}日過ぎています</span>;
}
/** compact: 表の中に置くときの短い文字。読み上げと title は全文のまま。 */
export function NextTodoButton({ dealId, hasPlan = false, onSaved, compact = false }: { dealId: string; hasPlan?: boolean; onSaved?: (() => void) | undefined; compact?: boolean }) {
  const [open, setOpen] = useState(false);
  return <><button className="jc-button" type="button" aria-label={`${nextTodoLabel(hasPlan)}…`} title={compact ? nextTodoLabel(hasPlan) : undefined} onClick={() => { setOpen(true); }}>{compact && hasPlan ? '済みにして次を入れる' : nextTodoLabel(hasPlan)}…</button>{open && <NextTodoDialog dealId={dealId} hasPlan={hasPlan} onClose={() => { setOpen(false); }} onSaved={onSaved} />}</>;
}
export function NextTodoDialog({ dealId, hasPlan = false, onClose, onSaved }: { dealId: string; hasPlan?: boolean; onClose: () => void; onSaved?: (() => void) | undefined }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [base, setBase] = useState<PropValues | null>(null);
  const [due, setDue] = useState(defaultTodoDate);
  const [content, setContent] = useState('');
  const [error, setError] = useState('');
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => {
    void apiGet(`/api/job-copy/deals/${encodeURIComponent(dealId)}/refresh`).then(r => {
      if (!r.ok) setError('保存済みですが、一覧を更新できませんでした。再読み込みしてください。');
      onSaved?.(); setRevision(n => n + 1); window.dispatchEvent(new Event('job-copy-plan-saved'));
    });
  }, [onSaved, dealId]);
  const write = useCrmWrite({ dealId, api: contractWriteApi, onSaved: refresh });
  useEffect(() => { const el = dialog.current; el?.showModal(); return () => { el?.close(); }; }, []);
  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<WorkspaceResponse>(`/api/crm/workspace/deals/${encodeURIComponent(dealId)}?deal_props=${FIELDS.join(',')}&fresh=1&deal_only=1`, { signal: ctl.signal }).then(r => {
      if (ctl.signal.aborted) return;
      if (r.ok && !r.data.partial.some(p => p.part === 'selected_properties')) { setBase(r.data.selected.deal); setError(''); } else setError('予定を取得できませんでした。開き直してください。');
    });
    return () => { ctl.abort(); };
  }, [dealId, revision]);
  const schema = write.schema.phase === 'ready' ? write.schema.schema : null;
  const options = schema?.editable.find(p => p.object === 'deal' && p.name === 'actionnaiyou')?.options ?? [];
  const statuses = Object.values(write.statuses);
  const busy = statuses.some(s => s.phase === 'saving' || s.phase === 'queued');
  const dismiss = () => { for (const name of FIELDS) write.dismiss(fieldKey(dealId, 'deal', name)); };
  const saved = statuses.length > 0 && statuses.every(s => s.phase === 'saved');
  const queued = statuses.some(s => s.phase === 'queued');
  const failures = statuses.flatMap(s => s.phase === 'error' || s.phase === 'invalid' ? [s.message] : []);
  const display = (name: string, value: string | null | undefined) => name === 'actionyotei' ? formatDateJst(value ?? null, '未登録') : options.find(o => o.value === value)?.label ?? '未登録';
  return <dialog ref={dialog} className="nt-dialog" aria-labelledby="nt-title" onCancel={e => { if (statuses.some(s => s.phase === 'saving')) e.preventDefault(); else onClose(); }}><h2 id="nt-title">{nextTodoLabel(hasPlan)}</h2><p className="nt-current">保存すると HubSpot の案件の次の予定（日付と内容）が書き換わります。{hasPlan && '前の予定は上書きされ、残りません。'}</p>
    {base && <p className="nt-current">現在の予定：{display('actionyotei', base.actionyotei)} ・ {display('actionnaiyou', base.actionnaiyou)}</p>}
    <label>日付<input type="text" inputMode="numeric" placeholder="YYYY/MM/DD" value={due.replaceAll('-', '/')} disabled={busy} onChange={e => { setDue(e.target.value.replaceAll('/', '-')); dismiss(); }} /></label>
    {due.length >= 10 && !validTodoDate(due) && <p role="alert">存在する日付を YYYY/MM/DD で入力してください。</p>}
    <label>内容<select value={content} disabled={busy} onChange={e => { setContent(e.target.value); dismiss(); }}><option value="">選んでください</option>{options.map(o => <option value={o.value} key={o.value}>{o.label}</option>)}</select></label>
    {(!base || !schema) && !error && <p role="status">予定を確認しています…</p>}
    {(error || write.schema.phase === 'error') && <p role="alert">{error || '編集できるか確認できませんでした。開き直してください。'}</p>}
    {write.writesEnabled === false && <p>{WRITES_OFF_NOTE}</p>}
    {saved && <p role="status" className="nt-green">保存済み</p>}
    {busy && <p role="status" className="nt-yellow">{queued ? '一時保存済み・HubSpotへの反映待ち' : '保存しています…'}</p>}
    {failures.length > 0 && <p role="alert" className="nt-red">{[...new Set(failures)].join(' ')}</p>}
    {write.conflict && <div role="alert" className="nt-red"><p>ほかの更新があります。現在の値を確認してください。</p>{FIELDS.map(name => <p key={name}>{name === 'actionyotei' ? '日付' : '内容'}：現在「{display(name, write.conflict?.current[name])}」</p>)}<button className="jc-button" onClick={() => { write.resolveConflict('theirs'); }}>現在の値を使う</button><button className="jc-button" onClick={() => { write.resolveConflict('mine'); }}>確認して入力した値で保存</button></div>}
    <footer><button className="jc-button" disabled={!base || !validTodoDate(due) || !content || write.writesEnabled !== true || busy || !!write.conflict || !FIELDS.every(name => schema?.editable.some(p => p.object === 'deal' && p.name === name))} onClick={() => { if (base) void write.save(todoRequest(dealId, base, due, content)); }}>保存</button><button className="jc-button" disabled={statuses.some(s => s.phase === 'saving')} onClick={onClose}>閉じる</button></footer>
  </dialog>;
}

/** 案件全体のタグ（接触が空いている等）を読む。案件の見出しに出す。予定を保存したときは読み直す。 */
export function DealTags({ dealId }: { dealId: string }) {
  const [reasons, setReasons] = useState<TodoReason[]>([]);
  const [state, setState] = useState('preparing');
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const onSaved = () => { setRevision(n => n + 1); };
    window.addEventListener('job-copy-plan-saved', onSaved);
    return () => { window.removeEventListener('job-copy-plan-saved', onSaved); };
  }, []);
  useEffect(() => {
    const ctl = new AbortController();
    const wait = backoff(2000);
    const poll = async () => {
      const r = await apiGet<{ status: string; reasons?: TodoReason[]; refresh_failed?: boolean; refreshing?: boolean }>(`/api/job-copy/deals/${encodeURIComponent(dealId)}/todo`, { signal: ctl.signal });
      if (ctl.signal.aborted) return;
      if (r.ok) { setState(r.data.refresh_failed ? 'stale' : r.data.status); setReasons(r.data.reasons ?? []); if (r.data.status === 'preparing' || r.data.refreshing) runWhenDue(ctl.signal, wait(), () => { void poll(); }); } else setState('failed');
    };
    void poll();
    return () => { ctl.abort(); };
  }, [dealId, revision]);
  return <div className="nt-deal-tags" aria-label="この案件のタグ"><ReasonChips reasons={reasons} />{state === 'preparing' ? <span role="status" className="nt-note">タグを集計しています…</span> : state === 'failed' ? <span role="alert">タグを取得できませんでした。</span> : state === 'stale' ? <span role="status" className="nt-note">前回取得したタグを表示しています。</span> : !reasons.length && <span className="nt-note">今、この案件に付いているタグはありません。</span>}</div>;
}

export function DealNextTodo({ dealId, onSaved }: { dealId: string; onSaved: () => void }) {
  const [data, setData] = useState<WorkspaceResponse | null>(null);
  const [props, setProps] = useState<{ value: string; label: string }[]>([]);
  const [error, setError] = useState('');
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => { onSaved(); setRevision(n => n + 1); }, [onSaved]);
  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<WorkspaceResponse>(`/api/crm/workspace/deals/${encodeURIComponent(dealId)}?deal_props=${[...FIELDS, 'contract_expiration_date'].join(',')}&fresh=1&deal_only=1`, { signal: ctl.signal }).then(r => {
      if (!ctl.signal.aborted) { if (r.ok && Object.hasOwn(r.data, 'selected') && !r.data.partial.some(p => p.part === 'selected_properties')) setData(r.data); else setError('予定を取得できませんでした。'); }
    });
    void contractWriteApi.editSchema(dealId, ctl.signal).then(r => { if (r.ok && !ctl.signal.aborted) setProps((Array.isArray(r.data.editable) ? r.data.editable : []).find(p => p.name === 'actionnaiyou')?.options ?? []); });
    return () => { ctl.abort(); };
  }, [dealId, revision]);
  const values = data?.selected.deal;
  return <section className="dc-root nt-deal" aria-label="次の予定"><h2>次の予定</h2>{error && <p role="alert">{error}</p>}{data ? <dl className="nt-plan"><div><dt>日付</dt><dd>{formatDateJst(values?.actionyotei ?? null, '予定なし')}<OverdueBadge due={values?.actionyotei ?? null} expiration={values?.contract_expiration_date ?? null} /></dd></div><div><dt>内容</dt><dd>{props.find(o => o.value === values?.actionnaiyou)?.label ?? (values?.actionnaiyou && !props.length ? '内容を読み込んでいます…' : '内容未登録')}</dd></div></dl> : !error && <p role="status" className="nt-note">次の予定を読み込んでいます…</p>}<NextTodoButton dealId={dealId} hasPlan={!!values?.actionyotei} onSaved={refresh} /></section>;
}
