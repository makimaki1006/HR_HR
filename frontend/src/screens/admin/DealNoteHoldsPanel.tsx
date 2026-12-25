// /app/admin?view=deal-note-holds: 商談メモの保留の録画に、人が取引を選ぶ (2026-12-14)。管理者だけ。
// 一覧は GET /api/admin/deal-note/holds、候補は GET /api/admin/deal-note/holds/candidates?uuid=、
// 選ぶのは POST /api/admin/deal-note/holds/pick。&mode=fixture で架空のデータ。
import { useMemo, useState, type ReactNode } from 'react';
import { ApiHttpError, apiPost } from '../../api/client';
import type { DealNoteCand } from '../../generated/DealNoteCand';
import type { DealNoteHold } from '../../generated/DealNoteHold';
import type { DealNoteHoldCandidates } from '../../generated/DealNoteHoldCandidates';
import type { DealNoteHolds } from '../../generated/DealNoteHolds';
import { jstText } from './CalendarPanel';
import { describeApiError, useApiGet, type ApiState } from './useApiGet';

type Tab = 'open' | 'waiting' | 'done';
const TAB_LABEL: Record<Tab, string> = { open: '未選択', waiting: '反映待ち', done: '済み' };
const PAGE = 20;
const NOT_WRITTEN = 'いまは読むだけの設定なので、まだ書いていません。';

/** 「決定」を押す前に出す文 */
function confirmText(chosen: DealNoteCand | 'none', live: boolean): ReactNode {
  if (chosen === 'none') {
    return (
      <span>
        この録画を<strong>どの取引にも付けない</strong>ことにします。
        {live ? '数分後に確定し、そのあとは選び直せません。' : 'いまは読むだけの設定です。書き込みに切り替わったあとに確定し、それまでは選び直せます。'}
      </span>
    );
  }
  return (
    <span>
      この録画を「<strong>{chosen.dealname}</strong>」に付けます。
      {live
        ? '数分後に、この取引の商談メモを作ります。メモができたあとは選び直せません。'
        : 'いまは読むだけの設定なので、HubSpot にはまだ書きません。商談メモは、書き込みに切り替わったあとに作ります。それまでは選び直せます。'}
    </span>
  );
}

/** 反映待ちの録画の「状態」 */
function waitingText(h: DealNoteHold, live: boolean): string {
  if (live) return '数分後に反映します。';
  if (h.pick === 'none') return 'いまは読むだけの設定です。書き込みに切り替わったあとに「付けない」で確定します。';
  const tried = h.dry_at === '' ? '' : `試した結果: ${h.result}（${jstText(h.dry_at)}）`;
  return `${NOT_WRITTEN}書き込みに切り替わったあとに、この取引の商談メモを作ります。${tried}`;
}

function isFixture(): boolean {
  return typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('mode') === 'fixture';
}

function tabOf(h: DealNoteHold, live: boolean): Tab {
  if (h.applied_at !== '') return 'done';
  if (h.pick !== '') return 'waiting';
  // 読むだけの間に、選ぶ前に自動で決まったもの
  return !live && h.dry_at !== '' ? 'done' : 'open';
}

/** "2026-12-11 14:00" / "2026-12-11T14:00" を "2026/12/11 14:00" に */
function recText(s: string): string {
  return s.replace('T', ' ').replace(/-/g, '/').slice(0, 16);
}

function diffText(d: number | null): string {
  if (d === null) return '商談日なし';
  if (d === 0) return '同じ日';
  return d < 0 ? `録画の${String(-d)}日前` : `録画の${String(d)}日後`;
}

function dealUrl(portal: string, id: string): string {
  return `https://app.hubspot.com/contacts/${portal}/record/0-3/${id}`;
}

function pickedText(h: DealNoteHold): string {
  const who = h.picked_by === '' ? '' : `（${h.picked_by}・${jstText(h.picked_at)}）`;
  if (h.pick === 'none') return `取引に付けないを選びました${who}`;
  return `「${h.pick_dealname}」を選びました${who}`;
}

// ---------------------------------------------------------------- 候補

function CandidateList({
  hold, live, portal, cands, onPicked, pick,
}: {
  hold: DealNoteHold;
  live: boolean;
  portal: string;
  cands: DealNoteCand[];
  onPicked: () => void;
  pick: (dealId: string | null) => Promise<string | null>;
}) {
  const [q, setQ] = useState('');
  const [limit, setLimit] = useState(PAGE);
  const [chosen, setChosen] = useState<DealNoteCand | 'none' | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const shown = useMemo(() => {
    const k = q.trim();
    if (k === '') return cands;
    return cands.filter((c) => c.dealname.includes(k) || c.mail_persons.some((p) => p.includes(k)));
  }, [cands, q]);

  const decide = async () => {
    if (chosen === null) return;
    setBusy(true);
    setMessage('');
    const err = await pick(chosen === 'none' ? null : chosen.deal_id);
    setBusy(false);
    if (err !== null) {
      setMessage(err);
      return;
    }
    onPicked();
  };

  return (
    <div style={{ marginTop: 8 }} data-testid={`cands-${hold.uuid}`}>
      {chosen !== null && (
        <div className="w8-alert" role="status" style={{ marginBottom: 8 }}>
          {confirmText(chosen, live)}{' '}
          <button type="button" className="w8-button" disabled={busy} onClick={() => { void decide(); }}>決定</button>{' '}
          <button type="button" className="w8-button" disabled={busy} onClick={() => { setChosen(null); }}>やめる</button>
        </div>
      )}
      {message !== '' && <p className="w8-alert w8-alert-red" role="alert">{message}</p>}
      <p style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
        <input
          type="search"
          value={q}
          placeholder="取引名・宛名で絞る"
          onChange={(e) => { setQ(e.target.value); setLimit(PAGE); }}
          style={{ minWidth: 240 }}
          aria-label="候補を絞る"
        />
        <span className="w8-subtle">
          会議IDの候補 {cands.length} 件{q.trim() !== '' && `のうち ${String(shown.length)} 件`}。録画の日に近い順。
        </span>
        <button type="button" className="w8-button" onClick={() => { setChosen('none'); }}>取引に付けない</button>
      </p>
      {cands.length === 0 ? (
        <p className="w8-empty">候補の取引がありません（取引の表が変わった可能性があります）。</p>
      ) : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense">
            <thead>
              <tr><th>商談日</th><th>録画の日との差</th><th>予定時刻</th><th>取引名</th><th>案内メールの宛名</th><th /></tr>
            </thead>
            <tbody>
              {shown.slice(0, limit).map((c) => (
                <tr key={c.deal_id} style={c.day_diff === 0 ? { fontWeight: 600 } : undefined}>
                  <td>{c.meeting_date}</td>
                  <td>{diffText(c.day_diff)}</td>
                  <td>{c.jikan}</td>
                  <td>
                    <a className="w8-link" href={dealUrl(portal, c.deal_id)} target="_blank" rel="noreferrer">{c.dealname}</a>
                  </td>
                  <td>{c.mail_persons.join('、')}</td>
                  <td>
                    <button type="button" className="w8-button" onClick={() => { setChosen(c); }}>この取引にする</button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {shown.length > limit && (
        <p><button type="button" className="w8-button" onClick={() => { setLimit((n) => n + PAGE); }}>さらに {Math.min(PAGE, shown.length - limit)} 件表示</button></p>
      )}
    </div>
  );
}

function CandidatesLoader({ hold, live, portal, onPicked }: { hold: DealNoteHold; live: boolean; portal: string; onPicked: () => void }) {
  const state = useApiGet<DealNoteHoldCandidates>(`/api/admin/deal-note/holds/candidates?uuid=${encodeURIComponent(hold.uuid)}`);
  if (state.status === 'loading') return <p>候補を読み込み中…</p>;
  if (state.status === 'error') {
    const t = describeApiError(state.error);
    return <p className="w8-alert" role="alert"><strong>{t.title}</strong> {t.detail}</p>;
  }
  const pick = async (dealId: string | null): Promise<string | null> => {
    const r = await apiPost<unknown>('/api/admin/deal-note/holds/pick', { uuid: hold.uuid, deal_id: dealId });
    if (r.ok) return null;
    // 処理中・送信の確認中・反映済みなど、断った理由をそのまま出す
    const body = r.error instanceof ApiHttpError ? (r.error.body as { message?: unknown } | null | undefined) : null;
    if (typeof body?.message === 'string') return `${body.message}（何も保存していません）`;
    return '選んだ取引を保存できませんでした。一覧を開き直して、もう一度お試しください。';
  };
  return <CandidateList hold={hold} live={live} portal={portal} cands={state.data.cands} onPicked={onPicked} pick={pick} />;
}

// ---------------------------------------------------------------- 一覧

function HoldCard({
  hold, live, portal, renderCands,
}: {
  hold: DealNoteHold;
  live: boolean;
  portal: string;
  renderCands: (hold: DealNoteHold) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const tab = tabOf(hold, live);
  return (
    <div className="w8-card" style={{ marginBottom: 12 }} data-testid={`hold-${hold.uuid}`}>
      <table className="w8-table w8-table-dense">
        <tbody>
          <tr><th style={{ width: 140 }}>録画</th><td><strong style={{ marginRight: 12 }}>{recText(hold.start_jst)}</strong>{hold.topic}</td></tr>
          <tr><th>社外の参加者</th><td>{hold.guests === '' ? '（なし。名前は30日で消します）' : hold.guests}</td></tr>
          <tr><th>録画した人</th><td>{hold.host_email}</td></tr>
          <tr><th>保留にした理由</th><td>{hold.reason}</td></tr>
          {tab !== 'open' && (
            <tr>
              <th>選んだもの</th>
              <td>
                {hold.pick === '' ? '（選ぶ前に済み）' : pickedText(hold)}
                {hold.pick !== '' && hold.pick !== 'none' && (
                  <> <a className="w8-link" href={dealUrl(portal, hold.pick)} target="_blank" rel="noreferrer">HubSpot で開く</a></>
                )}
              </td>
            </tr>
          )}
          {tab === 'open' && !hold.dry_at && hold.result !== '' && <tr><th>お知らせ</th><td><strong>{hold.result}</strong></td></tr>}
          {tab === 'waiting' && <tr><th>状態</th><td>{waitingText(hold, live)}</td></tr>}
          {tab === 'done' && <tr><th>結果</th><td>{hold.result}（{jstText(hold.applied_at === '' ? hold.dry_at : hold.applied_at)}）</td></tr>}
        </tbody>
      </table>
      {tab !== 'done' && (
        <p style={{ marginTop: 8 }}>
          <button type="button" className="w8-button" onClick={() => { setOpen((v) => !v); }}>
            {open ? '閉じる' : tab === 'open' ? '取引を選ぶ' : '選び直す'}
          </button>
        </p>
      )}
      {open && tab !== 'done' && renderCands(hold)}
    </div>
  );
}

export function DealNoteHoldsView({
  data, renderCands,
}: {
  data: DealNoteHolds;
  renderCands: (hold: DealNoteHold) => ReactNode;
}) {
  const [tab, setTab] = useState<Tab>('open');
  const counts: Record<Tab, number> = { open: 0, waiting: 0, done: 0 };
  for (const h of data.rows) counts[tabOf(h, data.live)] += 1;
  const rows = data.rows.filter((h) => tabOf(h, data.live) === tab);
  return (
    <>
      <h1 className="w8-h1" style={{ marginBottom: 4 }}>商談メモの保留</h1>
      <p className="w8-subtle">
        商談の録画を取引に結び付けられず、保留にしたものです。候補の取引から正しいものを選ぶと、数分後にその取引の商談メモを作ります。
        どれにも当たらなければ「取引に付けない」を選んでください。会議IDが取引の表に無い録画は、候補が無いのでここには出ません。
        選んだ録画は選んだとおりに 1 回だけ処理し、文字起こしが無かったときなども自動ではやり直しません。
      </p>
      {!data.configured && (
        <p className="w8-alert" data-testid="holds-not-configured">
          <strong>商談メモの自動作成が動いていません。</strong> 動いているときだけ、保留の一覧が出ます。
        </p>
      )}
      {data.configured && !data.live && (
        <p className="w8-alert" data-testid="holds-dryrun">
          <strong>{NOT_WRITTEN}</strong>{' '}
          選んだ内容は残り、書き込みに切り替わったあとに商談メモを作ります。それまでは、試しに作ったメモを状態シートのタブ hrhr_dryrun に出します。
        </p>
      )}
      <div className="w8-pills" role="tablist">
        {(['open', 'waiting', 'done'] as Tab[]).map((t) => (
          <button
            key={t}
            type="button"
            role="tab"
            aria-selected={tab === t}
            className={`w8-pill${tab === t ? ' w8-pill-active' : ''}`}
            style={{ border: 'none', cursor: 'pointer' }}
            onClick={() => { setTab(t); }}
          >
            {TAB_LABEL[t]} {counts[t]}
          </button>
        ))}
      </div>
      {rows.length === 0 ? (
        <p className="w8-empty">{tab === 'open' ? '取引を選ぶ録画はありません。' : `${TAB_LABEL[tab]}の録画はありません。`}</p>
      ) : (
        rows.map((h) => <HoldCard key={h.uuid} hold={h} live={data.live} portal={data.portal_id} renderCands={renderCands} />)
      )}
      {tab === 'done' && <p className="w8-note">済みは直近 30 日に保留にした分だけを出します。</p>}
    </>
  );
}

// ---------------------------------------------------------------- 架空のデータ (&mode=fixture)

const FIXTURE: DealNoteHolds = {
  configured: true,
  live: false,
  portal_id: '123',
  rows: [
    {
      uuid: 'fx-1', start_jst: '2026-12-11 14:00', host_email: 'sales_a@example.com', topic: 'サンプル物流様 ご商談',
      guests: 'サンプル物流 山田', reason: '件名・参加者の社名「サンプルブツリュウ」が会議IDの候補 3件のどれとも合わない',
      held_at: '2026-12-11T05:40:00Z', pick: '', pick_dealname: '', picked_by: '', picked_at: '', applied_at: '', dry_at: '', result: '',
    },
    {
      uuid: 'fx-2', start_jst: '2026-12-10 10:30', host_email: 'sales_b@example.com', topic: 'Zoom ミーティング',
      guests: 'iPhone', reason: '会議IDの候補 3件に、社名・予定時刻・宛名で決まる取引が無い',
      held_at: '2026-12-10T02:10:00Z', pick: '9002', pick_dealname: 'テスト工業_新規', picked_by: 'admin@example.com', picked_at: '2026-12-14T01:00:00Z', applied_at: '', dry_at: '2026-12-14T01:05:00Z', result: '読むだけ: メモを hrhr_dryrun に出した',
    },
    {
      uuid: 'fx-3', start_jst: '2026-12-09 16:00', host_email: 'sales_a@example.com', topic: '見本商事様 打ち合わせ',
      guests: '見本商事 佐藤', reason: '同じ日に同じ取引へ付いた別の録画がすでにある',
      held_at: '2026-12-09T07:30:00Z', pick: '', pick_dealname: '', picked_by: '', picked_at: '', applied_at: '', dry_at: '2026-12-13T02:05:00Z', result: '選ぶ前に自動で処理した: 読むだけ: メモを hrhr_dryrun に出した',
    },
  ],
};

const FIXTURE_CANDS: DealNoteCand[] = [
  { deal_id: '9001', dealname: 'サンプル物流_新規', meeting_date: '2026/12/11', jikan: '14:00', mail_persons: ['山田'], day_diff: 0 },
  { deal_id: '9002', dealname: 'テスト工業_新規', meeting_date: '2026/12/12', jikan: '10時', mail_persons: ['鈴木'], day_diff: 1 },
  { deal_id: '9004', dealname: '例示運輸_新規', meeting_date: '2026/11/20', jikan: '', mail_persons: ['田中', '高橋'], day_diff: -21 },
];

// ---------------------------------------------------------------- パネル

function FixturePanel() {
  return (
    <DealNoteHoldsView
      data={FIXTURE}
      renderCands={(hold) => (
        <CandidateList hold={hold} live={FIXTURE.live} portal={FIXTURE.portal_id} cands={FIXTURE_CANDS} onPicked={() => undefined} pick={() => Promise.resolve(null)} />
      )}
    />
  );
}

function LivePanel() {
  const [round, setRound] = useState(0);
  const state: ApiState<DealNoteHolds> = useApiGet<DealNoteHolds>(`/api/admin/deal-note/holds${round === 0 ? '' : `?r=${String(round)}`}`);
  if (state.status === 'loading') return <p>読み込み中…</p>;
  if (state.status === 'error') {
    const t = describeApiError(state.error);
    return <p className="w8-alert" role="alert"><strong>{t.title}</strong> {t.detail}</p>;
  }
  const portal = state.data.portal_id;
  return (
    <DealNoteHoldsView
      data={state.data}
      renderCands={(hold) => <CandidatesLoader hold={hold} live={state.data.live} portal={portal} onPicked={() => { setRound((n) => n + 1); }} />}
    />
  );
}

export function DealNoteHoldsPanel() {
  return isFixture() ? <FixturePanel /> : <LivePanel />;
}
