import { useCallback, useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { WorkspaceResponse } from '../../generated/WorkspaceResponse';
import { useCrmWrite, WRITES_OFF_NOTE } from '../crm/useCrmWrite';
import { fieldKey } from '../crm/writeModel';
import { contractWriteApi } from './dealContractApi';
import { SaveStatus } from './DealContract';
import { MAX_SAVED, readSaved, REPORT_SAVE_PROP, savedLabel, savedValue } from './reportSaveModel';
import type { SavedReport } from './reportSaveModel';
import type { ReportDraft } from './reportSlidesModel';
import './deal-contract.css';

interface Loaded { value: string | null; fetchedAt: string }

/**
 * 報告書の下書きを HubSpot の取引に保存し、保存した直近3件から開く。書き込みは既存の CRM の書き込み（競合の確認・再送・監査）を使う。
 */
export function ReportSave({ dealId, draft, onOpen }: { dealId: string; draft: ReportDraft; onOpen: (draft: ReportDraft) => void }) {
  const [state, setState] = useState<Loaded | null>(null);
  const [error, setError] = useState('');
  const [tooLong, setTooLong] = useState(false);
  const [revision, setRevision] = useState(0);
  const done = useCallback(() => { setRevision(value => value + 1); }, []);
  const write = useCrmWrite({ dealId, api: contractWriteApi, onSaved: done });
  const ctlRef = useRef<AbortController | null>(null);

  useEffect(() => {
    ctlRef.current?.abort();
    const ctl = new AbortController();
    ctlRef.current = ctl;
    const query = new URLSearchParams({ deal_props: REPORT_SAVE_PROP, deal_only: '1', fresh: '1' });
    void apiGet<WorkspaceResponse>(`/api/crm/workspace/deals/${encodeURIComponent(dealId)}?${query}`, { signal: ctl.signal, timeoutMs: 35_000 }).then(detail => {
      if (ctl.signal.aborted) return;
      if (!detail.ok || detail.data.partial.some(part => part.part === 'selected_properties')) { setError('保存した報告書を読み込めませんでした。'); return; }
      setState({ value: detail.data.selected.deal[REPORT_SAVE_PROP] ?? null, fetchedAt: detail.data.fetched_at });
      setError('');
    }).catch(() => { if (!ctl.signal.aborted) setError('保存した報告書を読み込めませんでした。'); });
    return () => { ctl.abort(); };
  }, [dealId, revision]);

  const overlay = write.overlay[fieldKey(dealId, 'deal', REPORT_SAVE_PROP)];
  const value = overlay && (overlay.pending || !overlay.fetchedAt || !state || state.fetchedAt <= overlay.fetchedAt) ? overlay.value : state?.value ?? null;
  const saved: SavedReport[] = readSaved(value);
  const schema = write.schema.phase === 'ready' ? write.schema.schema : null;
  const editable = schema && Array.isArray(schema.editable) ? schema.editable : [];
  const writable = editable.some(item => item.object === 'deal' && item.name === REPORT_SAVE_PROP);
  const status = write.statuses[fieldKey(dealId, 'deal', REPORT_SAVE_PROP)];
  const busy = status?.phase === 'saving' || status?.phase === 'queued' || write.conflict !== null;
  const canSave = state !== null && write.writesEnabled === true && writable && !error;

  const save = () => {
    if (!state) return;
    const next = savedValue(readSaved(state.value), { savedAt: new Date().toISOString(), savedBy: draft.owner.trim() || null, draft });
    if (next === null) { setTooLong(true); return; }
    setTooLong(false);
    void write.save({ dealId, fetchedAt: state.fetchedAt, changes: [{ object: 'deal', name: REPORT_SAVE_PROP, base: state.value, value: next }] });
  };

  return <section className="rs-saved" aria-label="保存">
    <h2>保存（HubSpot の取引）</h2>
    <p className="rs-basis">期間・表紙・入れるスライド・図の形・書いた文章を、この案件の取引に保存します。直近 {String(MAX_SAVED)}件まで残ります。数字は開くたびに集計から作ります。</p>
    {!state && !error && <p role="status">保存した報告書を読み込んでいます…</p>}
    {error && <p role="alert">{error} <button type="button" className="jc-button" onClick={done}>もう一度読み込む</button></p>}
    {state && <>
      {write.writesEnabled === false ? <p>{WRITES_OFF_NOTE}</p> : write.schema.phase === 'error' ? <p>保存できるか確認できないため、ここでは保存できません。</p>
        : schema && !writable ? <p>HubSpot で保存用の項目が編集できないため、ここでは保存できません。</p> : null}
      <button type="button" className="jc-button jc-primary" disabled={!canSave || busy} onClick={save}>今の内容を保存</button>
      {tooLong && <p role="alert">書いた文章が長すぎて保存できません。文章を短くしてください。</p>}
      {!write.conflict && status && <SaveStatus statuses={[status]} />}
      {write.conflict && <div role="alert" className="dc-conflict"><p>開いたあとに、ほかの人がこの案件の報告書を保存しました。今回の内容はまだ保存されていません。</p>
        <button type="button" className="jc-button" onClick={() => { write.resolveConflict('theirs'); done(); }}>読み直す（もう一度保存すると、ほかの人の保存も残したまま足されます）</button></div>}
      {saved.length > 0 ? <ul className="rs-saved-list">{saved.map(item => <li key={item.savedAt}>
        <span>{savedLabel(item)}{item.savedBy ? ` ${item.savedBy}` : ''}<small>期間 {item.draft.from.replaceAll('-', '/')}〜{item.draft.to.replaceAll('-', '/')}</small></span>
        <button type="button" className="jc-button" disabled={busy} onClick={() => { onOpen(item.draft); }}>開く</button>
      </li>)}</ul> : <p className="rs-basis">まだ保存した報告書はありません。</p>}
    </>}
  </section>;
}
