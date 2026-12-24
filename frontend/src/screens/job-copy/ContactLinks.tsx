import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { ContactBody } from '../../generated/ContactBody';
import type { ContactLinkRow } from '../../generated/ContactLinkRow';
import type { ContactLinks as ContactLinksResponse } from '../../generated/ContactLinks';
import { sanitizeHtml, splitQuotedHtml, splitQuotedText } from '../crm/activityHtml';
import type { DealInteraction } from './dealInteractions';
import { InfoTip } from './InfoTip';
import './contact-links.css';

/**
 * 案件の「過去の連絡」：電話・メール・MTG・Zoom だけにある電話の一覧。
 * 一覧は全員、本文は担当と管理者だけ。どちらもサーバが決め、画面は返ってきたものだけを出す。
 */
type Kind = 'all' | 'call' | 'email' | 'mtg';
const KINDS: { key: Kind; label: string }[] = [{ key: 'all', label: 'すべて' }, { key: 'call', label: '電話' }, { key: 'email', label: 'メール' }, { key: 'mtg', label: 'MTG' }];
const KIND_LABEL: Record<ContactLinkRow['kind'], string> = { call: '電話', zoom_call: '電話', email: 'メール', mtg: 'MTG' };
const TERM_LABEL = { before: '契約の前', in: '契約中', after: '契約の後' } as const;
const LIST_TIMEOUT_MS = 40_000;

interface Loaded { dealId: string; kind: Kind; data: ContactLinksResponse | null }
export interface ContactLinksState {
  /** unavailable = いまは読めない（設定が無い・つながらない・最初の載せの途中）。 */
  status: 'loading' | 'ready' | 'unavailable';
  data: ContactLinksResponse | null;
  kind: Kind;
  setKind: (kind: Kind) => void;
  reload: () => void;
  more: () => void;
  moreState: 'idle' | 'loading' | 'failed';
  /** ほかの欄（出来事など）にも出すか。一覧にある記録は出さず、一覧に無い記録は消さない。 */
  outside: (item: DealInteraction) => boolean;
}

const pathOf = (dealId: string, kind: Kind, after?: string) =>
  `/api/job-copy/deals/${encodeURIComponent(dealId)}/contacts?${new URLSearchParams({ kind, ...(after === undefined ? {} : { after }) }).toString()}`;

/** 一覧の読み込み。`enabled` になるまで読まない（一覧を使うタブを開いたときだけ）。 */
export function useContactLinks(dealId: string, enabled: boolean): ContactLinksState {
  const [kind, setKind] = useState<Kind>('all');
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [revision, setRevision] = useState(0);
  const [moreState, setMoreState] = useState<ContactLinksState['moreState']>('idle');
  const current = loaded?.dealId === dealId && loaded.kind === kind ? loaded : null;
  const needed = enabled && current === null;
  const moreRequest = useRef<AbortController | null>(null);
  useEffect(() => {
    if (!needed || dealId === '') return undefined;
    const controller = new AbortController();
    void apiGet<ContactLinksResponse>(pathOf(dealId, kind), { signal: controller.signal, timeoutMs: LIST_TIMEOUT_MS }).then(result => {
      if (controller.signal.aborted) return;
      setMoreState('idle');
      // 形の違う応答（古いサーバなど）も「読めない」に入れる。
      setLoaded({ dealId, kind, data: result.ok && Array.isArray((result.data as Partial<ContactLinksResponse> | null)?.rows) ? result.data : null });
    });
    return () => { controller.abort(); };
  }, [dealId, kind, needed, revision]);
  // 別の案件・種類に移ったら、前の「続き」の読み込みは捨てる。
  useEffect(() => () => { moreRequest.current?.abort(); }, [dealId, kind]);
  const reload = useCallback(() => { setLoaded(null); setRevision(value => value + 1); }, []);
  const after = current?.data?.next ?? null;
  const more = useCallback(() => {
    if (after === null) return;
    moreRequest.current?.abort();
    const controller = new AbortController();
    moreRequest.current = controller;
    setMoreState('loading');
    void apiGet<ContactLinksResponse>(pathOf(dealId, kind, after), { signal: controller.signal, timeoutMs: LIST_TIMEOUT_MS }).then(result => {
      if (controller.signal.aborted) return;
      if (!result.ok || result.data.status !== 'ready') { setMoreState('failed'); return; }
      const page = result.data;
      setMoreState('idle');
      setLoaded(prev => prev?.data && prev.dealId === dealId && prev.kind === kind && prev.data.next === after
        ? { ...prev, data: { ...page, subjects_failed: prev.data.subjects_failed || page.subjects_failed, listed_ids: prev.data.listed_ids, rows: [...prev.data.rows, ...page.rows] } } : prev);
    });
  }, [after, dealId, kind]);
  const listed = useMemo(() => new Set(loaded?.dealId === dealId ? loaded.data?.listed_ids : []), [loaded, dealId]);
  const status = current === null ? 'loading' : current.data?.status === 'ready' ? 'ready' : 'unavailable';
  // 読んでいる間は、一覧に入りそうな記録を先に出さない（出してから消えないように）。
  const outside = useCallback((item: DealInteraction) => status === 'unavailable' || item.sourceId === null || (status === 'ready' && !listed.has(item.sourceId)), [listed, status]);
  return { status, data: current?.data ?? null, kind, setKind, reload, more, moreState, outside };
}

const jst = new Intl.DateTimeFormat('ja-JP', { timeZone: 'Asia/Tokyo', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
export const contactTime = (at: number) => jst.format(new Date(at * 1000));
export function contactLength(seconds: number | null): string {
  if (seconds === null || seconds < 0) return '';
  const minutes = Math.floor(seconds / 60);
  return minutes > 0 ? `${String(minutes)}分${String(seconds % 60)}秒` : `${String(seconds)}秒`;
}

type BodyState = { status: 'loading' } | { status: 'error'; message: string } | { status: 'ready'; body: ContactBody };
const CODE_MESSAGE: Record<string, string> = {
  contact_body_denied: '本文を見られるのは、この案件の担当と管理者だけです。',
  contact_not_found: 'この記録は見つかりませんでした。HubSpot で消されたか、まだ取り込まれていません。',
  deal_owner_unavailable: '担当の情報を読み込んでいるところです。1分ほど待ってから、もう一度押してください。',
  hubspot_busy: 'HubSpot が混み合っています。少し待ってから、もう一度押してください。',
};
const errorCode = (error: unknown): string => {
  const body = (error as { body?: unknown } | null)?.body;
  return typeof body === 'object' && body !== null && 'code' in body && typeof body.code === 'string' ? body.code : '';
};

function Body({ dealId, row }: { dealId: string; row: ContactLinkRow }) {
  const [state, setState] = useState<BodyState>({ status: 'loading' });
  const [quote, setQuote] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    void apiGet<ContactBody>(`/api/job-copy/deals/${encodeURIComponent(dealId)}/contacts/body?${new URLSearchParams({ key: row.key }).toString()}`, { signal: controller.signal, timeoutMs: LIST_TIMEOUT_MS }).then(result => {
      if (controller.signal.aborted) return;
      setState(result.ok ? { status: 'ready', body: result.data } : { status: 'error', message: CODE_MESSAGE[errorCode(result.error)] ?? '本文を読み込めませんでした。時間を置いて、もう一度押してください。' });
    });
    return () => { controller.abort(); };
  }, [dealId, row.key]);
  const view = useMemo(() => {
    if (state.status !== 'ready') return null;
    const html = state.body.html?.trim() ? splitQuotedHtml(sanitizeHtml(state.body.html)) : null;
    return { html, text: splitQuotedText(state.body.text ?? '') };
  }, [state]);
  if (state.status === 'loading') return <p className="ds-note" role="status">本文を読み込んでいます…</p>;
  if (state.status === 'error') return <p className="ds-note" role="alert">{state.message}</p>;
  if (view === null) return null;
  const { body } = state;
  const quoted = view.html ? view.html.quoted : view.text.quoted;
  const empty = body.items.length === 0 && !view.html?.main.trim() && !view.text.main.trim();
  return <div className="cl-body">
    {row.kind !== 'email' && body.title !== null && <p className="cl-title">{body.title}</p>}
    {(body.from !== null || body.to !== null) && <p className="ds-note">差出人：{body.from ?? '不明'} ／ 宛先：{body.to ?? '不明'}</p>}
    {body.items.length > 0 && <dl className="ds-contact-details">{body.items.map(item => <div key={item.label}><dt>{item.label}</dt><dd>{item.text}</dd></div>)}<p className="ds-note">録画から抜き出した項目です。誤りを含むことがあります。</p></dl>}
    {view.html ? <div className="cl-html" dangerouslySetInnerHTML={{ __html: view.html.main }} /> : view.text.main.trim() !== '' && <div className="cl-text">{view.text.main}</div>}
    {quoted.trim() !== '' && <><button type="button" className="jc-button" aria-expanded={quote} onClick={() => { setQuote(value => !value); }}>{quote ? '以前のやり取りを隠す' : '以前のやり取りを見る'}</button>
      {quote && (view.html ? <div className="cl-html cl-quote" dangerouslySetInnerHTML={{ __html: quoted }} /> : <div className="cl-text cl-quote">{quoted}</div>)}</>}
    {empty && <p className="ds-note">{row.kind === 'mtg' ? 'この MTG の議事はありません。' : '本文は記録されていません。'}</p>}
  </div>;
}

function Row({ dealId, row, access, details }: { dealId: string; row: ContactLinkRow; access: ContactLinksResponse['access']; details: DealInteraction | undefined }) {
  const [open, setOpen] = useState(false);
  const summary = details && details.details.length > 0 ? details : null;
  // MTG の本文は、要約と同じ元（録画から抜き出した項目）なので、本文を見られる人には 1 回だけ出す。
  const showSummary = summary !== null && !(row.can_open && row.kind === 'mtg');
  const label = row.can_open ? '本文' : '要約';
  const full = access === 'full';
  const note = (text: string) => <span className="ds-note">{text}</span>;
  // 件名の欄: メールは件名、MTG は会議名、電話は要約の 1 文目（要約を開かなくても、何の連絡か分かるように）。
  const callHead = details?.details.find(item => item.label === 'AI 要約')?.text.split(/\n|。/)[0]?.trim() ?? '';
  const subject = row.kind === 'email' ? row.subject_hidden ? note('非表示') : row.subject ?? note('件名なし')
    : row.kind === 'zoom_call' ? note('Zoom の記録だけ（本文なし）')
      : row.kind === 'mtg' ? <>{details?.text}{full && !row.can_open && <> {note('議事はありません')}</>}</>
        : details === undefined ? '—' : summary === null ? note('要約なし') : full && callHead !== '' ? callHead : note('要約あり');
  return <>
    <tr>
      <td className="cl-time">{contactTime(row.at)}</td>
      <td><b className="ds-kind">{KIND_LABEL[row.kind]}</b></td>
      <td className="cl-nowrap">{row.direction === 'out' ? 'こちらから' : row.direction === 'in' ? '相手から' : '—'}</td>
      <td className="cl-who">{row.kind === 'zoom_call' || row.kind === 'mtg' ? '—' : full ? row.counterpart ?? '—' : note('非表示')}</td>
      <td>{row.person ?? '—'}</td>
      <td className="cl-nowrap">{contactLength(row.seconds) || '—'}</td>
      <td className="cl-nowrap">{row.term ? TERM_LABEL[row.term] : '—'}</td>
      <td className="cl-subject">{subject}</td>
      <td className="cl-nowrap">{(row.can_open || summary !== null) && <button type="button" className="jc-button" aria-expanded={open} aria-label={`${contactTime(row.at)}の${KIND_LABEL[row.kind]}の${label}を${open ? '閉じる' : '開く'}`} onClick={() => { setOpen(value => !value); }}>{open ? '閉じる' : `${label}を開く`}</button>}</td>
    </tr>
    {open && <tr className="cl-open"><td colSpan={9}>
      {showSummary && <dl className="ds-contact-details">{summary.details.map(item => <div key={item.label}><dt>{item.label}</dt><dd>{item.text}</dd></div>)}<p className="ds-note">{row.kind === 'mtg' ? '録画から抜き出した項目です。' : 'AI の要約です。'}誤りを含むことがあります。</p></dl>}
      {row.can_open && <Body dealId={dealId} row={row} />}
    </td></tr>}
  </>;
}

/** `interactions` は、いまの画面が読んでいる電話・MTG の要約（同じ記録の行に添える）。 */
export function ContactLinks({ dealId, state, interactions, fallback }: { dealId: string; state: ContactLinksState; interactions: readonly DealInteraction[]; /** 読めないときに添える、今までの記録のある場所。 */ fallback?: string }) {
  const { status, data, kind, setKind, reload, more, moreState } = state;
  const summaries = useMemo(() => new Map(interactions.flatMap(item => item.sourceId === null ? [] : [[item.sourceId, item] as const])), [interactions]);
  const filter = <div className="cl-kinds" role="group" aria-label="種類で絞る">{KINDS.map(item => <button key={item.key} type="button" className="jc-button" aria-pressed={kind === item.key} onClick={() => { setKind(item.key); }}>{item.label}</button>)}</div>;
  if (status === 'loading') return <>{filter}<p className="ds-note" role="status">過去の連絡を読み込んでいます…</p></>;
  if (status === 'unavailable' || data === null) return <p className="ds-note" role="alert">過去の連絡は、いまは読めません。{fallback}<button type="button" className="jc-button" onClick={reload}>もう一度読み込む</button></p>;
  return <>
    <div className="cl-head">{filter}
      <p className="ds-note">{data.as_of ? `${data.as_of.slice(0, 16).replace('T', ' ').replaceAll('-', '/')} 時点` : ''}</p>
      <InfoTip className="jc-infotip-left" iconFirst label="見方"><p>この案件の電話・メール・MTGを新しい順に並べています。毎晩まとめて更新するので、今日の連絡はまだ出ません。</p>
        <p>「契約」は、その日がこの案件の契約期間の前・中・後のどれかです。Zoom の記録だけの電話は、HubSpot に記録が無いため本文がありません。</p>
        <p>一覧は社内の全員が見られます。本文・メールの件名・相手の名前は、この案件の担当と管理者だけに出します。本文を開くと、開いた人と日時を記録します（記録の保存先が使えない間は残りません）。</p></InfoTip></div>
    {data.access === 'limited' && <p className="ds-note">本文・メールの件名・相手の名前を見られるのは、この案件の担当と管理者だけです。</p>}
    {data.access === 'unknown' && <p className="ds-note" role="status">担当の情報を読み込んでいるところなので、本文・メールの件名・相手の名前はまだ出していません。<button type="button" className="jc-button" onClick={reload}>もう一度読み込む</button></p>}
    {data.subjects_failed && <p className="ds-note" role="alert">メールの件名か相手の名前を HubSpot から読み込めませんでした。<button type="button" className="jc-button" onClick={reload}>もう一度読み込む</button></p>}
    {data.rows.length === 0 ? <p className="ds-note">{kind === 'all' ? '連絡の記録はありません。' : 'この種類の連絡の記録はありません。'}</p>
      : <div className="cl-scroll"><table className="cl-table" aria-label="過去の連絡"><thead><tr><th>日時</th><th>種類</th><th>向き</th><th>相手</th><th>社内の人</th><th>電話の長さ</th><th>契約</th><th>件名・内容</th><th><span className="cl-sr">開く</span></th></tr></thead>
        <tbody>{data.rows.map(row => <Row key={row.key} dealId={dealId} row={row} access={data.access} details={summaries.get(`${row.kind === 'call' ? '1' : row.kind === 'email' ? '2' : '3'}.${row.item_id}`)} />)}</tbody></table></div>}
    {data.next !== null && <button type="button" className="jc-button" disabled={moreState === 'loading'} onClick={more}>{moreState === 'loading' ? '読み込んでいます…' : '続きを見る（次の50件）'}</button>}
    {moreState === 'failed' && <p className="ds-note" role="alert">続きを読み込めませんでした。もう一度押してください。</p>}
  </>;
}
