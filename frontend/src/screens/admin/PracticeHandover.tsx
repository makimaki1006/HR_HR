// アポの引き渡し: FS を選ぶと、担当替え → Zoom の会議 → 自分のカレンダー → 案内のメール が続けて動く。【練習】の取引だけ、オーナーだけ。
import { useEffect, useState } from 'react';
import { ApiHttpError, apiGet, apiPost, type ApiResult } from '../../api/client';
import type { FlowActionState } from '../../generated/FlowActionState';
import type { FlowPracticeHandover } from '../../generated/FlowPracticeHandover';

const PATH = '/api/flow/practice/handover';
/** 担当替えと会議を続けて待つので、長めにする */
const WAIT = { timeoutMs: 180_000 };

const MARK: Record<FlowActionState, string> = { reserved: '… 実行の途中', done: '✓ できた', failed: '× できなかった', unknown: '？ 分からない' };

function messageOf(e: unknown): string {
  const message = e instanceof ApiHttpError ? (e.body as { message?: unknown } | undefined)?.message : undefined;
  return typeof message === 'string' && message !== '' ? message : '読めませんでした。画面を開き直してください';
}

interface Props {
  dealId: string;
  dealName: string;
  /** 変わったら読み直す (実行の記録) */
  refreshKey: unknown;
  fixture: boolean;
  /** 動かした後に呼ぶ (実行の記録を読み直す) */
  onDone: () => void;
}

export function PracticeHandover({ dealId, dealName, refreshKey, fixture, onDone }: Props) {
  const [data, setData] = useState<FlowPracticeHandover | null>(fixture ? HANDOVER_FIXTURE : null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [fs, setFs] = useState('');

  useEffect(() => {
    if (fixture) return undefined;
    let live = true;
    void apiGet<FlowPracticeHandover>(`${PATH}?deal=${encodeURIComponent(dealId)}`, WAIT).then((r) => {
      if (!live) return;
      if (r.ok) { setData(r.data); setError(''); } else setError(messageOf(r.error));
    });
    return () => { live = false; };
  }, [dealId, refreshKey, fixture]);

  const run = (body: { deal_id: string; owner_id?: string }) => {
    if (fixture) { setError('架空の見本なので、何も動かしません'); return; }
    setBusy(true);
    setError('');
    void apiPost<FlowPracticeHandover>(PATH, body, WAIT).then((r: ApiResult<FlowPracticeHandover>) => {
      setBusy(false);
      if (r.ok) setData(r.data); else setError(messageOf(r.error));
      onDone();
    });
  };

  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <h2 className="w8-h2">アポの引き渡し: {dealName}</h2>
      {error !== '' && <p className="w8-alert w8-alert-red" role="alert">{error}</p>}
      {data === null ? error === '' && <p>読み込み中…</p> : (
        <>
          {data.steps.length > 0 && (
            <p style={{ margin: '0 0 8px' }}>
              商談: <strong>{data.when === '' ? '日時がありません' : data.when}</strong>{' / '}担当: <strong>{data.fs === '' ? 'なし' : data.fs}</strong>
            </p>
          )}
          {data.candidates.length > 0 && (
            <p style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
              <label>商談に出る FS <select value={fs} disabled={busy} onChange={(e) => { setFs(e.target.value); }}>
                <option value="">選んでください</option>
                {data.candidates.map((c) => (
                  <option key={c.id} value={c.id} disabled={!c.allowed}>
                    {c.name}{c.meetings === null ? '' : `（その日の商談 ${String(c.meetings)} 件）`}{c.allowed ? '' : ' ※練習では選べません'}
                  </option>
                ))}
              </select></label>
              <button type="button" className="w8-button" disabled={busy || fs === ''} onClick={() => { run({ deal_id: dealId, owner_id: fs }); }}>この FS に渡す</button>
              <span className="w8-subtle">押すと、担当替え・会議・FS のカレンダー・顧客への案内のメールが続けて動きます。</span>
            </p>
          )}
          <ol style={{ margin: '8px 0', paddingLeft: 24 }}>
            {data.steps.map((s) => (
              <li key={s.label}>
                {s.label}: <strong>{s.state === null ? 'まだ' : MARK[s.state]}</strong>
                {s.url !== '' ? <> <a className="w8-link" href={s.url} target="_blank" rel="noreferrer">{s.url}</a></> : s.text !== '' && <span className="w8-subtle"> {s.text}</span>}
              </li>
            ))}
          </ol>
          {data.notes.map((n) => <p key={n} className="w8-alert">{n}</p>)}
          {data.message !== '' && <p><strong>{data.message}</strong></p>}
          {busy && <p>動かしています…</p>}
          {data.can_run && <button type="button" className="w8-button" disabled={busy} onClick={() => { run({ deal_id: dealId }); }}>続きを動かす</button>}
        </>
      )}
    </div>
  );
}

export const HANDOVER_FIXTURE: FlowPracticeHandover = {
  deal_id: '7001', when: '2027/01/06 14:00', fs: '架空 太郎', needs_pick: false,
  candidates: [
    { id: '501', name: '架空 太郎', meetings: 1, allowed: true },
    { id: '601', name: '架空 花子', meetings: 2, allowed: false },
  ],
  steps: [
    { label: '取引の担当を FS に替える', state: 'done', text: 'HubSpot の担当を替えました', url: '' },
    { label: 'FS の Zoom で会議を作る', state: 'failed', text: 'Zoom の鍵に会議を作る権限がありません', url: '' },
    { label: 'FS のカレンダーに予定を入れる', state: null, text: '', url: '' },
    { label: '顧客に案内のメールを 1 通送る', state: null, text: '', url: '' },
  ],
  notes: ['前の会議が残っています（2027/01/05 14:00 https://zoom.example/j/1）。要らなければ Zoom の画面で消してください'],
  message: '', can_run: true,
};
