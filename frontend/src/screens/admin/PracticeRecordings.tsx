// 練習の枠の「録画を借りる」。過去の録画の文字起こしを置き換えて読み、OK した文からメモと議事を作る。オーナーだけ。
// 元の文は画面に出さない (サーバも返さない)。
import { useEffect, useState } from 'react';
import { ApiHttpError, apiGet, apiPost, type ApiResult } from '../../api/client';
import type { FlowActResponse } from '../../generated/FlowActResponse';
import type { FlowPracticeDeal } from '../../generated/FlowPracticeDeal';
import type { FlowPracticePart } from '../../generated/FlowPracticePart';
import type { FlowPracticeRecording } from '../../generated/FlowPracticeRecording';
import type { FlowPracticeRecordings } from '../../generated/FlowPracticeRecordings';
import type { FlowPracticeText } from '../../generated/FlowPracticeText';
import type { FlowPracticeWord } from '../../generated/FlowPracticeWord';
import { jstText } from './CalendarPanel';

const PATH = '/api/flow/practice/recordings';
/** Zoom と HubSpot を何回か読むので長く待つ */
const WAIT = { timeoutMs: 120_000 };
const PARTS: { part: FlowPracticePart; label: string }[] = [
  { part: 'deal', label: '商談' }, { part: 'first', label: '初回 MTG' },
  { part: 'regular', label: '定期 MTG' }, { part: 'renewal', label: '継続 MTG' },
];

function messageOf(e: unknown): string {
  if (e instanceof ApiHttpError) {
    const message = (e.body as { message?: unknown } | undefined)?.message;
    if (typeof message === 'string' && message !== '') return message;
  }
  return '結果を確かめられませんでした。「読み直す」を押して、いまの状態を見てください';
}

type Save = (path: string, body: object) => void;

function Register({ data, busy, save }: { data: FlowPracticeRecordings; busy: boolean; save: Save }) {
  const [source, setSource] = useState(data.source_deal);
  const [recs, setRecs] = useState(() => PARTS.map(({ part }) => {
    const now = data.parts.find((p) => p.part === part);
    return { part, uuid: now?.uuid ?? '', starts_at: now?.starts_at ?? '' };
  }));
  const set = (i: number, v: object) => { setRecs(recs.map((r, n) => (n === i ? { ...r, ...v } : r))); };
  return (
    <details open={data.source_deal === ''}>
      <summary><strong>1. 録画を登録する</strong>{data.source_deal !== '' && `（元の取引 ${data.source_deal}）`}</summary>
      <form onSubmit={(e) => { e.preventDefault(); save('', { source_deal: source.trim(), recs }); }}>
        <p><label>元の取引の番号 <input value={source} inputMode="numeric" onChange={(e) => { setSource(e.target.value); }} /></label></p>
        <table className="w8-table w8-table-dense">
          <thead><tr><th>段</th><th>録画の番号</th><th>練習での日時</th></tr></thead>
          <tbody>
            {recs.map((r, i) => (
              <tr key={r.part}>
                <td>{PARTS[i]?.label}</td>
                <td><input aria-label={`${PARTS[i]?.label ?? ''}の録画の番号`} size={30} value={r.uuid} onChange={(e) => { set(i, { uuid: e.target.value }); }} /></td>
                <td><input aria-label={`${PARTS[i]?.label ?? ''}の日時`} type="datetime-local" value={r.starts_at} onChange={(e) => { set(i, { starts_at: e.target.value }); }} /></td>
              </tr>
            ))}
          </tbody>
        </table>
        <p>
          <button type="submit" className="w8-button" disabled={busy || source.trim() === ''}>登録して、置き換える言葉を集める</button>{' '}
          <span className="w8-subtle">元の取引と録画は読むだけです。登録し直すと、置き換えた文と OK は消えます。</span>
        </p>
      </form>
    </details>
  );
}

function Words({ data, busy, save }: { data: FlowPracticeRecordings; busy: boolean; save: Save }) {
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [open, setOpen] = useState(false);
  const row = (w: FlowPracticeWord) => (
    <tr key={w.from} style={w.off ? { opacity: 0.6 } : undefined}>
      <td>{w.off ? <s>{w.from}</s> : w.from}</td><td>{w.to}</td><td>{w.source}</td>
      <td><button type="button" className="w8-button" disabled={busy} onClick={() => { save('/words', { from: w.from, off: !w.off }); }}>{w.off ? '戻す' : '使わない'}</button></td>
    </tr>
  );
  return (
    <div>
      <h3 className="w8-h3">2. 置き換える言葉を見直す（{data.words.filter((w) => !w.off).length} 個）</h3>
      <p>ここの言葉は、文字起こしで置き換えます。メール・予定・会議名・メモに 1 つでも残っていれば、送る前に止まります。読みや聞き間違いも足してください。</p>
      {data.notes.length > 0 && <ul className="w8-alert" style={{ paddingLeft: 32 }}>{data.notes.map((n) => <li key={n}>{n}</li>)}</ul>}
      <form
        style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}
        onSubmit={(e) => { e.preventDefault(); save('/words', { from: from.trim(), to: to.trim() }); setFrom(''); setTo(''); }}
      >
        <label>元の言葉 <input value={from} onChange={(e) => { setFrom(e.target.value); }} /></label>
        <label>置き換え先 <input value={to} placeholder="（伏せた言葉）" onChange={(e) => { setTo(e.target.value); }} /></label>
        <button type="submit" className="w8-button" disabled={busy || from.trim() === ''}>足す</button>
      </form>
      {data.short.length > 0 && (
        <p className="w8-alert">△ 短すぎるなどで、機械では探せない言葉が {data.short.length} 個あります。人が見てください（下の一覧の先頭に出ます）。「森さん」のように前後を付けて足すと、探せるようになります。</p>
      )}
      <p>
        <button type="button" className="w8-button" aria-expanded={open} onClick={() => { setOpen(!open); }}>{open ? '言葉の一覧を伏せる' : '言葉の一覧を見る'}</button>{' '}
        <span className="w8-subtle">元の顧客の名前・電話・メールがそのまま出ます。人に画面を見せているときは開かないでください。</span>
      </p>
      {open && <div>
        {data.short.length > 0 && (
          <><p><strong>機械では探せない言葉</strong></p><ul>{data.short.map((w) => <li key={w}>{w}</li>)}</ul></>
        )}
        <p className="w8-subtle">「使わない」にすると、読んだ文は消えて読み直しになります。足す・戻すと、作ったメモと議事は消えます。</p>
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense">
            <thead><tr><th>元の言葉</th><th>置き換え先</th><th>出どころ</th><th /></tr></thead>
            <tbody>{data.words.map(row)}</tbody>
          </table>
        </div>
      </div>}
    </div>
  );
}

/** 置き換えた文を最後まで見てから OK を押す */
function Reader({ deal, p, busy, save, fail }: { deal: string; p: FlowPracticeRecording; busy: boolean; save: Save; fail: (m: string) => void }) {
  const [text, setText] = useState<FlowPracticeText | null>(null);
  const [end, setEnd] = useState(false);
  const open = () => {
    setEnd(false);
    void apiGet<FlowPracticeText>(`${PATH}/text?deal_id=${deal}&part=${p.part}`, WAIT).then((r) => {
      if (r.ok) setText(r.data); else fail(messageOf(r.error));
    });
  };
  if (text === null) return <button type="button" className="w8-button" onClick={open}>読む</button>;
  const atEnd = (el: HTMLElement | null) => { if (el !== null && el.scrollTop + el.clientHeight >= el.scrollHeight - 20) setEnd(true); };
  return (
    <div>
      {text.hints.length > 0 && <p><strong>名前が残っていないか見てください:</strong> {text.hints.join('、')}</p>}
      <div
        ref={atEnd} onScroll={(e) => { atEnd(e.currentTarget); }} tabIndex={0} role="region" aria-label={`${p.label}の置き換えた文`}
        style={{ whiteSpace: 'pre-wrap', maxHeight: 420, overflowY: 'auto', border: '1px solid currentColor', padding: 12 }}
      >{text.text}</div>
      <p>
        <button type="button" className="w8-button" disabled={busy || !end} onClick={() => { save('/ok', { part: p.part, hash: text.hash, ok: true }); setText(null); }}>元の顧客の情報は残っていない。OK</button>{' '}
        <button type="button" className="w8-button" onClick={() => { setText(null); }}>閉じる</button>{' '}
        {!end && <span className="w8-subtle">最後まで読むと押せます。</span>}
      </p>
    </div>
  );
}

function PartRow({ deal, p, busy, save, fail, note }: { deal: string; p: FlowPracticeRecording; busy: boolean; save: Save; fail: (m: string) => void; note: () => void }) {
  const made = p.made;
  const what = p.part === 'deal' ? '商談メモ' : '議事';
  return (
    <div className="w8-card" style={{ marginTop: 8 }} data-testid={`part-${p.part}`}>
      <p style={{ margin: 0 }}>
        <strong>{p.label}</strong>（{p.starts_at.replace('T', ' ')}）{' '}
        {p.chars === 0 ? '□ まだ読んでいません' : p.ok ? `✓ OK 済み（${p.ok_by}、${jstText(p.ok_at)}）` : `△ 読みました（${p.chars.toLocaleString()} 字）。人の OK がまだです`}
      </p>
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', marginTop: 8 }}>
        <button type="button" className="w8-button" disabled={busy} onClick={() => { save('/read', { part: p.part }); }}>{p.chars === 0 ? '文字起こしを読んで置き換える' : 'Zoom から取り直す'}</button>
        {p.chars > 0 && !p.ok && <Reader key={p.read_at + String(p.chars)} deal={deal} p={p} busy={busy} save={save} fail={fail} />}
        {p.ok && <button type="button" className="w8-button" disabled={busy} onClick={() => { save('/ok', { part: p.part, ok: false }); }}>OK を外す</button>}
        {p.ok && <button type="button" className="w8-button" disabled={busy || made?.state === 'making'} onClick={() => { save('/make', { part: p.part }); }}>{made === null ? `${what}を作る` : `${what}を作り直す`}</button>}
      </div>
      {made?.state === 'making' && <p>{what}を作っています。数分かかります…</p>}
      {made?.state === 'failed' && <p className="w8-alert">× {made.error}</p>}
      {made?.state === 'done' && (
        <details>
          <summary>{what}（{jstText(made.at)}）{made.old && ' △ 文を変えた後に作り直していません'}</summary>
          <ul>{made.lines.map((l, i) => <li key={`${String(i)}-${l}`} style={{ listStyle: 'none' }}>{l}</li>)}</ul>
        </details>
      )}
      {p.part === 'deal' && p.ok && made?.state === 'done' && !made.old && (
        <p><button type="button" className="w8-button" disabled={busy} onClick={note}>練習の取引に商談メモを付ける</button>{' '}<span className="w8-subtle">HubSpot に書きます。同じ商談の日時では 1 回だけです。</span></p>
      )}
    </div>
  );
}

/** 借りたものが残っている取引。スイッチが切でも、一覧から外した後でも消せる */
function Left({ deals, borrowed, busy, wipe }: { deals: FlowPracticeDeal[]; borrowed: string[]; busy: boolean; wipe: (deal: string, all: boolean) => void }) {
  const nameOf = (id: string) => { const name = deals.find((d) => d.id === id)?.name ?? ''; return name === '' ? `番号 ${id}` : name; };
  if (borrowed.length === 0) return null;
  return (
    <div data-testid="borrowed">
      <h3 className="w8-h3">いま残しているもの</h3>
      <p>練習の場が終わったら「全部消す」を押してください。置き換えた文・メモ・議事と、元の顧客の言葉の一覧が消えます。取引を練習の一覧から外しても消えます。</p>
      {borrowed.map((id) => (
        <p key={id}>
          {nameOf(id)}{' '}
          <button type="button" className="w8-button" disabled={busy} onClick={() => { wipe(id, true); }}>全部消す（言葉の一覧も）</button>{' '}
          <button type="button" className="w8-button" disabled={busy} onClick={() => { wipe(id, false); }}>文・メモ・議事だけ消す</button>
        </p>
      ))}
    </div>
  );
}

export function PracticeRecordings({ deals, borrowed, fixture, onWritten }: { deals: FlowPracticeDeal[]; borrowed: string[]; fixture: FlowPracticeRecordings | undefined; onWritten: () => void }) {
  const [deal, setDeal] = useState('');
  const [data, setData] = useState<FlowPracticeRecordings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [done, setDone] = useState('');
  const take = (r: ApiResult<FlowPracticeRecordings>) => {
    setBusy(false);
    if (r.ok) setData(r.data); else setError(messageOf(r.error));
  };
  const load = (id: string) => {
    setError('');
    if (fixture !== undefined) { setData(fixture); return; }
    setBusy(true);
    void apiGet<FlowPracticeRecordings>(`${PATH}?deal_id=${id}`, WAIT).then(take);
  };
  const choose = (id: string) => { setDeal(id); setData(null); setDone(''); if (id !== '') load(id); };
  const stop = () => {
    if (fixture === undefined) return false;
    setError('架空の見本なので、何も保存しません');
    return true;
  };
  const save: Save = (path, body) => {
    if (stop()) return;
    setBusy(true); setError(''); setDone('');
    void apiPost<FlowPracticeRecordings>(`${PATH}${path}`, { deal_id: deal, ...body }, WAIT).then((r) => {
      take(r);
      // 登録したら「いま残しているもの」に出す
      if (r.ok && path === '') onWritten();
    });
  };
  const wipe = (id: string, all: boolean) => {
    if (stop()) return;
    setBusy(true); setError(''); setDone('');
    void apiPost<{ deal_id: string }>(`${PATH}/${all ? 'forget' : 'clear'}`, { deal_id: id }, WAIT).then((r) => {
      setBusy(false);
      if (!r.ok) { setError(messageOf(r.error)); return; }
      if (id === deal) { setDeal(''); setData(null); }
      setDone(all ? '文・メモ・議事と、言葉の一覧を消しました' : '文・メモ・議事を消しました。言葉の一覧は残っています');
      onWritten();
    });
  };
  const note = () => {
    if (stop()) return;
    setBusy(true); setError(''); setDone('');
    void apiPost<FlowActResponse>(`${PATH}/note`, { deal_id: deal }, WAIT).then((r) => {
      setBusy(false);
      if (r.ok) setDone(r.data.action.result); else setError(messageOf(r.error));
      onWritten();
    });
  };
  // 作っている間だけ、15 秒おきに見に行く
  const making = fixture === undefined && data?.parts.some((p) => p.made?.state === 'making') === true;
  useEffect(() => {
    if (!making) return;
    const t = window.setInterval(() => {
      if (document.hidden) return;
      void apiGet<FlowPracticeRecordings>(`${PATH}?deal_id=${deal}`, WAIT).then((r) => { if (r.ok) setData(r.data); });
    }, 15_000);
    return () => { window.clearInterval(t); };
  }, [making, deal]);

  // 一覧から外した取引の中身は出したままにしない
  const chosen = deals.some((d) => d.id === deal && d.blocked === '') ? deal : '';
  const used = data?.parts.filter((p) => p.uuid !== '') ?? [];
  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <h2 className="w8-h2">過去の録画を借りる</h2>
      <p className="w8-subtle">過去の商談・MTG の文字起こしを、名前などを置き換えて練習に使います。人が読んで OK を押した文だけを使います。</p>
      <label>練習の取引{' '}
        <select value={chosen} disabled={busy} onChange={(e) => { choose(e.target.value); }}>
          <option value="">選ぶ</option>
          {deals.filter((d) => d.blocked === '').map((d) => <option key={d.id} value={d.id}>{d.name}</option>)}
        </select>
      </label>{' '}
      {chosen !== '' && <button type="button" className="w8-button" disabled={busy} onClick={() => { load(deal); }}>画面を更新</button>}
      {busy && <p role="status">処理しています…</p>}
      {error !== '' && <p className="w8-alert w8-alert-red" role="alert">{error}</p>}
      {done !== '' && <p className="w8-flash" role="status">{done}</p>}
      {data !== null && chosen !== '' && (
        <>
          <Register key={data.source_deal} data={data} busy={busy} save={save} />
          {data.source_deal !== '' && (
            <>
              <Words data={data} busy={busy} save={save} />
              <h3 className="w8-h3">3. 読んで OK を押し、メモと議事を作る</h3>
              {used.map((p) => <PartRow key={p.part} deal={deal} p={p} busy={busy} save={save} fail={setError} note={note} />)}
            </>
          )}
        </>
      )}
      <Left deals={deals} borrowed={borrowed} busy={busy} wipe={wipe} />
    </div>
  );
}

export const RECORDINGS_FIXTURE: FlowPracticeRecordings = {
  deal_id: '7001', source_deal: '8001', short: ['森（取引の決裁者名）'], notes: ['初回 MTGの録画の参加者を読めませんでした。名前を人が足してください'],
  words: [
    { from: '株式会社ひかり精工', to: '架空運輸', source: '会社', off: false },
    { from: '星野', to: 'お客様A', source: '担当者', off: false },
    { from: '新規', to: '（伏せた言葉）', source: '取引名', off: true },
  ],
  parts: [
    { part: 'deal', label: '商談', uuid: 'rec-1==', starts_at: '2027-01-06T14:00', chars: 21400, read_at: '2027-01-05T01:00:00Z', ok: true, ok_by: 'owner@example.com', ok_at: '2027-01-05T02:00:00Z', made: { state: 'done', at: '2027-01-05T02:10:00Z', error: '', lines: ['商談日時 2027-01-06 14:00／48分／顧客 架空運輸', '募集職種：配送', '人数：3名'], old: false } },
    { part: 'first', label: '初回 MTG', uuid: 'rec-2==', starts_at: '2027-01-08T10:00', chars: 41200, read_at: '2027-01-05T01:05:00Z', ok: false, ok_by: '', ok_at: '', made: null },
    { part: 'regular', label: '定期 MTG', uuid: 'rec-3==', starts_at: '2027-01-12T10:00', chars: 0, read_at: '', ok: false, ok_by: '', ok_at: '', made: null },
    { part: 'renewal', label: '継続 MTG', uuid: '', starts_at: '', chars: 0, read_at: '', ok: false, ok_by: '', ok_at: '', made: null },
  ],
};
