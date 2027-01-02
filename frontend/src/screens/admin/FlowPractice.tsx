// /app/admin?view=flow-practice: 練習の枠。【練習】の取引だけで、自動の実行を見せる。オーナーだけが開ける。
// メニューには出さない (ほかの管理者に見せないため)。&mode=fixture で架空の見本。
import { useState } from 'react';
import { ApiHttpError, apiGet, apiPost, apiPut, type ApiResult } from '../../api/client';
import type { FlowActionState } from '../../generated/FlowActionState';
import type { FlowPractice } from '../../generated/FlowPractice';
import type { FlowPracticeDeal } from '../../generated/FlowPracticeDeal';
import type { FlowPracticeLog } from '../../generated/FlowPracticeLog';
import { jstText } from './CalendarPanel';
import { PracticeHandover } from './PracticeHandover';
import { PracticeTasks } from './FlowPracticeTasks';
import { PracticeRecordings, RECORDINGS_FIXTURE } from './PracticeRecordings';
import { describeApiError, useApiGet } from './useApiGet';

const PATH = '/api/flow/practice';
/** 取引の名前を 1 件ずつ HubSpot から読むので、少し長く待つ */
const WAIT = { timeoutMs: 60_000 };

const STATE_LABEL: Record<FlowActionState, string> = {
  reserved: '実行の途中',
  done: '✓ できた',
  failed: '× できなかった',
  unknown: '？ 分からない',
};

type Send = (run: () => Promise<ApiResult<FlowPractice>>) => void;

function messageOf(e: unknown): string {
  if (e instanceof ApiHttpError) {
    const message = (e.body as { message?: unknown } | undefined)?.message;
    if (typeof message === 'string' && message !== '') return message;
  }
  return '結果を確かめられませんでした。画面を開き直して、いまの状態を見てください';
}

function StopCard({ data, busy, send }: { data: FlowPractice; busy: boolean; send: Send }) {
  const put = (stopped: boolean) => { send(() => apiPut<FlowPractice>(`${PATH}/stop`, { stopped }, WAIT)); };
  const state = data.ready ? '動かせます' : data.stopped ? '止めています' : 'まだ動きません';
  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <p style={{ display: 'flex', gap: 16, alignItems: 'center', flexWrap: 'wrap', margin: 0 }}>
        <strong style={{ fontSize: 20 }} data-testid="practice-state">{data.ready ? '●' : '■'} {state}</strong>
        {data.stopped
          ? <button type="button" className="w8-button" disabled={busy} onClick={() => { put(false); }}>再開する</button>
          : <button type="button" className="w8-button" style={{ fontSize: 18, fontWeight: 700, padding: '10px 28px' }} disabled={busy} onClick={() => { put(true); }}>止める</button>}
        {data.stop_at !== '' && <span className="w8-subtle">最後に{data.stopped ? '止めた' : '再開した'}人: {data.stop_by}（{jstText(data.stop_at)}）</span>}
      </p>
      <p className="w8-note">「止める」を押すと、次の動作から全部止まります。もう送ったメールは戻りません。</p>
      {data.problems.length > 0 && (
        <ul className="w8-alert" role="alert" style={{ paddingLeft: 32 }}>{data.problems.map((p) => <li key={p}>{p}</li>)}</ul>
      )}
    </div>
  );
}

function stageText(d: FlowPracticeDeal): string {
  const hubspot = d.hubspot_stage === '' ? '読めませんでした' : d.hubspot_stage;
  return d.frame_stage === '' ? `HubSpot: ${hubspot}` : `枠の中: ${d.frame_stage}（HubSpot: ${hubspot}）`;
}

function Deals({ data, busy, send }: { data: FlowPractice; busy: boolean; send: Send }) {
  const [id, setId] = useState('');
  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <h2 className="w8-h2">練習の取引</h2>
      <form
        style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}
        onSubmit={(e) => {
          e.preventDefault();
          send(() => apiPost<FlowPractice>(`${PATH}/deals`, { deal_id: id.trim() }, WAIT));
        }}
      >
        <label>HubSpot の取引の番号 <input value={id} inputMode="numeric" onChange={(e) => { setId(e.target.value); }} /></label>
        <button type="submit" className="w8-button" disabled={busy || id.trim() === ''}>足す</button>
        <span className="w8-subtle">取引名に【練習】が入っているものだけ足せます。</span>
      </form>
      {data.deals.length === 0 ? <p className="w8-empty">練習の取引はまだありません。</p> : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense">
            <thead><tr><th>取引</th><th>ステージ</th><th>足した人</th><th /></tr></thead>
            <tbody>
              {data.deals.map((d) => (
                <tr key={d.id}>
                  <td>
                    <a className="w8-link" href={d.hubspot_url} target="_blank" rel="noreferrer">{d.name === '' ? `番号 ${d.id}` : d.name}</a>
                    {d.blocked !== '' && <div><strong>× 動かせません: {d.blocked}</strong></div>}
                    {d.made !== '' && <div className="w8-subtle">HR_HR が作った{d.made}</div>}
                  </td>
                  <td>
                    {stageText(d)}
                    {d.can_make.map((m) => (
                      <div key={m.kind} style={{ marginTop: 6 }}>
                        <button
                          type="button"
                          className="w8-button"
                          disabled={busy || !data.ready}
                          onClick={() => { send(() => apiPost<FlowPractice>(`${PATH}/make`, { deal_id: d.id, kind: m.kind }, WAIT)); }}
                        >
                          {m.label}を作る
                        </button>
                      </div>
                    ))}
                  </td>
                  <td>{d.added_by}（{jstText(d.added_at)}）</td>
                  <td><button type="button" className="w8-button" disabled={busy} onClick={() => { send(() => apiPost<FlowPractice>(`${PATH}/deals/remove`, { deal_id: d.id }, WAIT)); }}>外す</button></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <p>
        <strong>HubSpot の画面でステージを移すと、社内に本物の知らせが出ます。HubSpot は見るだけにしてください。</strong>
        社内に知らせが出るステージは、この枠の中だけで進めます。外すと、枠の中で進めた分は消えます。
        一覧にある間は、アポ数・成績・KPI・朝の知らせに数えません。外すのは、HubSpot の取引を消した後にしてください。
        外すと、借りた録画の文・メモ・議事と、元の顧客の言葉の一覧も消えます。
      </p>
      <p className="w8-note">
        「取引を作る」は、1 回押すごとに HubSpot へ 1 件だけ作り、会社・担当者・元の取引と結び付けます。名前には必ず【練習】が付きます。
      </p>
    </div>
  );
}

/** 「分からない」に、相手の画面で確かめた結果を入れる */
function Settle({ row, busy, send }: { row: FlowPracticeLog; busy: boolean; send: Send }) {
  const [result, setResult] = useState('');
  const [made, setMade] = useState('');
  const put = (done: boolean) => {
    send(() => apiPost<FlowPractice>(`${PATH}/settle`, { deal_id: row.deal_id, drafter: row.drafter, draft_id: row.draft_id, done, result: result.trim(), made: made.trim() }, WAIT));
  };
  return (
    <div style={{ marginTop: 6 }}>
      <p className="w8-subtle" style={{ margin: '0 0 4px' }}>自動ではやり直しません。相手の画面で確かめて、結果を入れてください。</p>
      <label>確かめたこと <input value={result} onChange={(e) => { setResult(e.target.value); }} /></label>{' '}
      <label>できた物の番号（会議は参加の URL） <input value={made} onChange={(e) => { setMade(e.target.value); }} /></label>{' '}
      <button type="button" className="w8-button" disabled={busy} onClick={() => { put(true); }}>できていた</button>{' '}
      <button type="button" className="w8-button" disabled={busy} onClick={() => { put(false); }}>できていなかった</button>
    </div>
  );
}

/** 「できなかった」文を、直した後でもう一度送る */
function Resend({ row, busy, send }: { row: FlowPracticeLog; busy: boolean; send: Send }) {
  return (
    <div style={{ marginTop: 6 }}>
      <p className="w8-subtle" style={{ margin: '0 0 4px' }}>自動では 3 回まで試します。原因を直したら押してください。今の内容で文を作り直して、すぐ送ります。</p>
      <button type="button" className="w8-button" disabled={busy} onClick={() => { send(() => apiPost<FlowPractice>(`${PATH}/resend`, { deal_id: row.deal_id, draft_id: row.draft_id }, WAIT)); }}>もう一度送る</button>
    </div>
  );
}

function Log({ data, busy, send }: { data: FlowPractice; busy: boolean; send: Send }) {
  const names = new Map(data.deals.map((d) => [d.id, d.name]));
  return (
    <div className="w8-card">
      <h2 className="w8-h2">実行の記録</h2>
      {data.log.length === 0 ? <p className="w8-empty">まだ何も動かしていません。</p> : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense">
            <thead><tr><th>時刻</th><th>取引</th><th>動作</th><th>相手</th><th>内容</th><th>結果</th><th>できた物の番号</th></tr></thead>
            <tbody>
              {data.log.map((r, i) => (
                <tr key={`${r.at}-${String(data.log.length - i)}`}>
                  <td>{jstText(r.at)}<div className="w8-subtle">{r.by}</div></td>
                  <td>{(names.get(r.deal_id) ?? '') === '' ? `番号 ${r.deal_id}` : names.get(r.deal_id)}</td>
                  <td>{r.act}</td>
                  <td>{r.to}</td>
                  <td style={{ whiteSpace: 'pre-wrap', maxWidth: 360 }}>{r.summary}</td>
                  <td><strong>{STATE_LABEL[r.state]}</strong><div>{r.result}</div>{r.can_settle && <Settle row={r} busy={busy} send={send} />}{r.can_resend && <Resend row={r} busy={busy} send={send} />}</td>
                  <td>{r.made}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

/** HRハッカーの練習の店舗に入れる CSV (1 行・非公開)。原稿に OK が出ると作られる。ここでは作り直しと受け取りだけ */
function Csvs({ data, busy, send, fixture }: { data: FlowPractice; busy: boolean; send: Send; fixture: boolean }) {
  const [deal, setDeal] = useState('');
  const [listing, setListing] = useState('');
  const [note, setNote] = useState('');
  const names = new Map(data.deals.map((d) => [d.id, d.name]));
  const take = (dealId: string, listingId: string) => {
    if (fixture) { setNote('架空の見本なので、受け取れません'); return; }
    setNote('');
    const q = new URLSearchParams({ deal: dealId, listing: listingId });
    void fetch(`${PATH}/hrhacker-csv?${q.toString()}`, { credentials: 'same-origin' }).then(async (r) => {
      if (!r.ok) {
        const body = (await r.json().catch(() => ({}))) as { message?: unknown };
        setNote(typeof body.message === 'string' ? body.message : '受け取れませんでした');
        return;
      }
      const url = URL.createObjectURL(await r.blob());
      const a = document.createElement('a');
      a.href = url;
      a.download = `practice_hrhacker_${listingId}.csv`;
      a.click();
      URL.revokeObjectURL(url);
    }, () => { setNote('受け取れませんでした'); });
  };
  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <h2 className="w8-h2">HRハッカーに入れる CSV</h2>
      <p className="w8-subtle">
        練習の取引の求人で「掲載前の確認」に OK を入れると、HRハッカーの練習の店舗に入れる CSV が 1 行できます。
        求人id は空・店舗は練習の店舗・公開は「非公開」の 4 つがそろわなければ、作らず、渡しません。HRハッカーにはまだ入れません。
      </p>
      <form
        style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}
        onSubmit={(e) => {
          e.preventDefault();
          send(() => apiPost<FlowPractice>(`${PATH}/hrhacker`, { deal_id: deal.trim(), listing_id: listing.trim() }, WAIT));
        }}
      >
        <label>作り直す取引 <input value={deal} inputMode="numeric" onChange={(e) => { setDeal(e.target.value); }} /></label>
        <label>作り直す求人票 <input value={listing} inputMode="numeric" onChange={(e) => { setListing(e.target.value); }} /></label>
        <button type="submit" className="w8-button" disabled={busy || deal.trim() === '' || listing.trim() === ''}>原稿から作り直す</button>
      </form>
      {note !== '' && <p className="w8-alert w8-alert-red" role="alert">{note}</p>}
      {data.csvs.length === 0 ? <p className="w8-empty">まだ作っていません。</p> : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense">
            <thead><tr><th>取引</th><th>求人票</th><th>作った人</th><th /></tr></thead>
            <tbody>
              {data.csvs.map((c) => (
                <tr key={`${c.deal_id}-${c.listing_id}`}>
                  <td>{(names.get(c.deal_id) ?? '') === '' ? `番号 ${c.deal_id}` : names.get(c.deal_id)}</td>
                  <td>番号 {c.listing_id}</td>
                  <td>{c.by}（{jstText(c.at)}）</td>
                  <td><button type="button" className="w8-button" disabled={busy} onClick={() => { take(c.deal_id, c.listing_id); }}>CSV を受け取る</button></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

function View({ initial, fixture }: { initial: FlowPractice; fixture: boolean }) {
  const [data, setData] = useState(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const send: Send = (run) => {
    if (fixture) { setError('架空の見本なので、何も保存しません'); return; }
    setBusy(true);
    setError('');
    void run().then((r) => {
      setBusy(false);
      if (r.ok) setData(r.data);
      else setError(messageOf(r.error));
    });
  };
  return (
    <>
      <h1 className="w8-h1" style={{ marginBottom: 4 }}>練習の枠</h1>
      <p className="w8-subtle">
        名前に【練習】の入った取引だけで、送信・会議の発行・担当替えなどを自動で動かして見せるための画面です。
        許した送り先と担当のほかには、何も送らず、何も変えません。この画面はオーナーだけが開けます。
      </p>
      {error !== '' && <p className="w8-alert w8-alert-red" role="alert">{error}</p>}
      <StopCard data={data} busy={busy} send={send} />
      <Deals data={data} busy={busy} send={send} />
      <CalendarCard state={data.calendar} fixture={fixture} />
      {data.deals.filter((d) => d.blocked === '' && d.frame_stage !== '').map((d) => (
        <PracticeHandover
          key={d.id}
          dealId={d.id}
          dealName={d.name}
          refreshKey={data.log}
          fixture={fixture}
          onDone={() => { send(() => apiGet<FlowPractice>(PATH, WAIT)); }}
        />
      ))}
      {data.deals.filter((d) => d.blocked === '').map((d) => (
        <PracticeHandover
          flow="first-mtg"
          key={d.id}
          dealId={d.id}
          dealName={d.name}
          refreshKey={data.log}
          fixture={fixture}
          onDone={() => { send(() => apiGet<FlowPractice>(PATH, WAIT)); }}
        />
      ))}
      {data.on && data.deals.length > 0 && <PracticeTasks fixture={fixture} />}
      <Csvs data={data} busy={busy} send={send} fixture={fixture} />
      <PracticeRecordings deals={data.deals} borrowed={data.borrowed} fixture={fixture ? RECORDINGS_FIXTURE : undefined} onWritten={() => { send(() => apiGet<FlowPractice>(PATH, WAIT)); }} />
      <Log data={data} busy={busy} send={send} />
    </>
  );
}

const CALENDAR: Record<string, string> = {
  granted: '✓ 許可済み', none: '× まだ許可していません', expired: '× 許可が切れています', unset: '× 許可の設定がそろっていません', unknown: '？ 読めませんでした',
};

/** アポの引き渡しで、自分のカレンダーに予定を入れるための許可 */
function CalendarCard({ state, fixture }: { state: string; fixture: boolean }) {
  return (
    <div className="w8-card" style={{ marginBottom: 16 }}>
      <p style={{ display: 'flex', gap: 12, alignItems: 'center', flexWrap: 'wrap', margin: 0 }}>
        <span>自分のカレンダーに予定を入れる許可: <strong>{CALENDAR[state] ?? state}</strong></span>
        {(state === 'none' || state === 'expired') && !fixture && <a className="w8-button" href={`${PATH}/calendar/authorize`}>許可する</a>}
        <span className="w8-subtle">顧客は予定に招待しません。取り消すときは、Google アカウントの画面で行います。</span>
      </p>
    </div>
  );
}

export const PRACTICE_FIXTURE: FlowPractice = {
  ready: true, on: true, stopped: false, stop_by: '', stop_at: '', problems: [], calendar: 'none', borrowed: ['7001'],
  csvs: [{ deal_id: '7001', listing_id: '8001', by: 'owner@example.com', at: '2027-01-05T02:20:00Z' }],
  deals: [
    { id: '7001', made: '', can_make: [], name: '【練習】架空運輸', blocked: '', frame_stage: 'アポ日確定', hubspot_stage: '未済', added_by: 'owner@example.com', added_at: '2027-01-05T01:00:00Z', hubspot_url: 'https://app.hubspot.com/' },
    { id: '7002', made: '', can_make: [], name: '', blocked: '取引名に【練習】が入っていません', frame_stage: '', hubspot_stage: '', added_by: 'owner@example.com', added_at: '2027-01-05T01:05:00Z', hubspot_url: 'https://app.hubspot.com/' },
  ],
  log: [
    { at: '2027-01-05T02:10:00Z', deal_id: '7001', act: 'Zoom の会議を作る', to: 'owner@example.com', summary: '架空運輸様 ご商談（2027-01-06T14:00）', by: 'owner@example.com', state: 'unknown', result: '返事がありませんでした', made: '', drafter: 'practice_meeting', draft_id: '会議@2027-01-06T14:00', can_settle: true, can_resend: false },
    { at: '2027-01-05T02:05:00Z', deal_id: '7001', act: 'メールを送る', to: 'owner+kokyaku@example.com', summary: '【担当のご挨拶と初回お打ち合わせのご案内】架空株式会社 見本 太郎', by: 'auto', state: 'failed', result: 'Gmail に署名がありません', made: '', drafter: 'practice_mail', draft_id: '初回MTGの案内@2027-01-13T14:00', can_settle: false, can_resend: true },
    { at: '2027-01-05T02:00:00Z', deal_id: '7001', act: '取引を進める（練習の枠の中だけ）', to: '練習の枠', summary: 'ステージ: アポ日確定', by: 'owner@example.com', state: 'done', result: '練習の枠の中だけで進めました（HubSpot は変えていません）', made: '', drafter: 'practice_frame', draft_id: 'op-1', can_settle: false, can_resend: false },
  ],
};

function LivePanel() {
  const state = useApiGet<FlowPractice>(PATH);
  if (state.status === 'loading') return <p>読み込み中…</p>;
  if (state.status === 'error') {
    const t = describeApiError(state.error);
    return <p className="w8-alert" role="alert"><strong>{t.title}</strong> {t.detail}</p>;
  }
  return <View initial={state.data} fixture={false} />;
}

export function FlowPracticePanel() {
  const fixture = new URLSearchParams(window.location.search).get('mode') === 'fixture';
  return fixture ? <View initial={PRACTICE_FIXTURE} fixture /> : <LivePanel />;
}
