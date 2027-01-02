// 初回 MTG の前半: FS が顧客の候補日を入れ、CS の責任者が、予定の合う CS と日時を 1 つ選ぶ。【練習】の取引だけ、オーナーだけ。
// 選んだ後 (担当・会議・予定・案内) は後半の口 /api/flow/practice/first-mtg を 1 回呼ぶだけで、結果は下の「初回 MTG」に出る。
import { useEffect, useState } from 'react';
import { apiGet, apiPost, apiPut, type ApiResult } from '../../api/client';
import type { FlowPracticeDates } from '../../generated/FlowPracticeDates';
import type { FlowPracticeDatesStep } from '../../generated/FlowPracticeDatesStep';
import { messageOf } from './practiceMessage';

const PATH = '/api/flow/practice/first-dates';
/** CS 全員の予定を読む・会議と案内まで続けて動くので、長めにする */
const WAIT = { timeoutMs: 180_000 };
/** サーバの上限 (MAX_DATES) と同じ */
const MAX = 10;

const NEXT: Record<FlowPracticeDatesStep, string> = {
  none: '',
  ask: '次は FS: 初回 MTG の候補日を顧客に聞いて、入れてください',
  ask_again: '次は FS: 別の候補日を聞いてください',
  pick: '次は CS の責任者: 担当の CS と日時を選んでください',
  chosen: '担当の CS と日時が決まりました',
};

interface Props {
  dealId: string;
  dealName: string;
  /** 変わったら読み直す (実行の記録) */
  refreshKey: unknown;
  fixture: boolean;
  onDone: () => void;
}

export function PracticeFirstDates({ dealId, dealName, refreshKey, fixture, onDone }: Props) {
  const [data, setData] = useState<FlowPracticeDates | null>(fixture ? { ...DATES_FIXTURE, deal_id: dealId } : null);
  /** 入れ直している途中の候補日。null なら、保存してあるもの */
  const [draft, setDraft] = useState<string[] | null>(null);
  const [pick, setPick] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (fixture) return undefined;
    let live = true;
    void apiGet<FlowPracticeDates>(`${PATH}?deal=${encodeURIComponent(dealId)}`, WAIT).then((r) => {
      if (!live) return;
      if (r.ok) { setData(r.data); setError(''); } else setError(messageOf(r.error));
    });
    return () => { live = false; };
  }, [dealId, refreshKey, fixture]);

  const act = <T,>(go: () => Promise<ApiResult<T>>, ok: (v: T) => void) => {
    if (fixture) { setError('架空の見本なので、何も動かしません'); return; }
    setBusy(true);
    setError('');
    void go().then((r) => {
      setBusy(false);
      if (r.ok) ok(r.data); else setError(messageOf(r.error));
      onDone();
    });
  };

  // 出す時でない取引には、何も出さない
  if (data?.step === 'none' && error === '') return null;

  const saved = data?.dates.map((d) => d.at) ?? [];
  const dates = draft ?? (saved.length > 0 ? saved : ['']);
  const filled = dates.filter((d) => d !== '');
  const labels = new Map(data?.dates.map((d) => [d.at, d.label]));
  const save = () => {
    act(() => apiPut<FlowPracticeDates>(PATH, { deal_id: dealId, dates: filled }, WAIT), (v) => { setData(v); setDraft(null); setPick(''); });
  };
  const choose = () => {
    const [cs, at] = pick.split('|');
    act(() => apiPost(`/api/flow/practice/first-mtg`, { deal_id: dealId, cs_id: cs, at }, WAIT), () => { setPick(''); });
  };

  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <h2 className="w8-h2">初回 MTG の候補日と担当: {dealName}</h2>
      {error !== '' && <p className="w8-alert w8-alert-red" role="alert">{error}</p>}
      {data === null ? error === '' && <p>読み込み中…（CS の予定を読んでいます）</p> : (
        <>
          <p><strong>{NEXT[data.step]}</strong>{data.fs !== '' && <span className="w8-subtle"> 取引の担当（FS）: {data.fs}</span>}</p>
          {data.chosen !== '' && <p>{data.step === 'chosen' ? '決まった担当と日時' : '前に決めた担当と日時'}: <strong>{data.chosen}</strong></p>}
          {data.message !== '' && <p className="w8-alert">{data.message}</p>}
          <fieldset disabled={busy} style={{ border: 0, padding: 0, margin: '8px 0' }}>
            <legend>顧客の候補日（1 回 90 分。始まりの時刻）</legend>
            {dates.map((d, i) => (
              <p key={i} style={{ display: 'flex', gap: 8, margin: '4px 0' }}>
                <input type="datetime-local" aria-label={`候補日 ${String(i + 1)}`} value={d} onChange={(e) => { setDraft(dates.map((x, j) => (j === i ? e.target.value : x))); }} />
                {dates.length > 1 && <button type="button" className="w8-button" aria-label={`候補日 ${String(i + 1)} を消す`} onClick={() => { setDraft(dates.filter((_, j) => j !== i)); }}>消す</button>}
              </p>
            ))}
            {dates.length < MAX && <button type="button" className="w8-button" onClick={() => { setDraft([...dates, '']); }}>候補日を足す</button>}{' '}
            <button type="button" className="w8-button" disabled={draft === null || filled.length === 0} onClick={save}>候補日を保存する</button>
          </fieldset>
          {draft !== null && data.candidates.length > 0 && <p className="w8-subtle">候補日を直している途中です。保存すると、合う CS を探し直します。</p>}
          {draft === null && data.candidates.length > 0 && (
            <>
              <table className="w8-table">
                <thead><tr><th>CS（担当件数の少ない順）</th><th>担当件数</th><th>空いている候補日</th></tr></thead>
                <tbody>
                  {data.candidates.map((c) => (
                    <tr key={c.id}>
                      <td>{c.name}{!c.allowed && <span className="w8-subtle"> ※練習では選べません</span>}</td>
                      <td>{c.load === null ? '読めていません' : `${String(c.load)} 件`}</td>
                      <td>
                        {c.free.map((at) => (
                          <label key={at} style={{ display: 'block' }}>
                            <input type="radio" name={`first-${dealId}`} disabled={busy || !c.allowed} checked={pick === `${c.id}|${at}`} onChange={() => { setPick(`${c.id}|${at}`); }} /> {labels.get(at) ?? at}
                          </label>
                        ))}
                        {c.unknown.map((at) => <span key={at} className="w8-subtle" style={{ display: 'block' }}>？ {labels.get(at) ?? at}（空いているか分かりません）</span>)}
                        <span className="w8-subtle">{c.calendar ? 'Zoom と Google カレンダーで確認' : 'Zoom の予定だけで確認'}</span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
              <p>
                <button type="button" className="w8-button" disabled={busy || pick === ''} onClick={choose}>この担当と日時に決める</button>{' '}
                <span className="w8-subtle">押すと、担当・会議・CS のカレンダー・顧客への案内のメールが続けて動きます。</span>
              </p>
            </>
          )}
          {data.unread.length > 0 && (
            <>
              <p>空いているか確かめられなかった CS（予定を本人に確かめてください）</p>
              <ul>{data.unread.map((u) => <li key={u}>{u}</li>)}</ul>
            </>
          )}
          {busy && <p>動かしています…</p>}
        </>
      )}
    </div>
  );
}

export const DATES_FIXTURE: FlowPracticeDates = {
  deal_id: '7001', step: 'pick', fs: '架空 太郎', chosen: '', message: '',
  dates: [
    { at: '2027-01-20T10:00', label: '2027年01月20日（水）10:00〜11:30' },
    { at: '2027-01-21T14:00', label: '2027年01月21日（木）14:00〜15:30' },
  ],
  candidates: [
    { id: '603', name: '架空 三郎', load: 12, free: ['2027-01-21T14:00'], unknown: [], calendar: false, allowed: false },
    { id: '501', name: '架空 太郎', load: 18, free: ['2027-01-20T10:00', '2027-01-21T14:00'], unknown: [], calendar: true, allowed: true },
  ],
  unread: ['架空 四郎: Zoom の予定を読めませんでした'],
};
