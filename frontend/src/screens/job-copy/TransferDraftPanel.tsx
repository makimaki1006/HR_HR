import { useEffect, useRef, useState } from 'react';
import { ApiHttpError, ApiTimeoutError, AuthRequiredError, apiGet, apiPost, apiPut } from '../../api/client';
import type { ApiError } from '../../api/client';
import type { TransferAccount } from '../../generated/TransferAccount';
import type { TransferDraft } from '../../generated/TransferDraft';
import type { TransferEntry } from '../../generated/TransferEntry';
import type { TransferField } from '../../generated/TransferField';
import type { TransferPost } from '../../generated/TransferPost';
import type { TransferSourceChange } from '../../generated/TransferSourceChange';
import type { TransferList } from '../../generated/TransferList';
import { HUBSPOT_BUSY_MESSAGE, isHubSpotBusy } from './SnapshotErrorNotice';
import { PostedWarning, TransferPosts, isConcern, postsOf } from './TransferPosts';
import { TransferEntries } from './TransferEntries';
import { LiveNotice } from './TransferLiveNotice';
import './transfer-draft.css';

const MESSAGES: Record<string, string> = {
  hrh_source_required: 'HRハッカーの求人番号が無いため、案を作れません。',
  hrh_body_missing: '元の求人の本文がまだ取れていないため、案を作れません。',
  hrh_fields_missing: '元の求人の本文を項目に分けられないため、案を作れません。',
  transfer_conflict: 'ほかの人が先に保存しています。画面を開き直して、新しい案を確かめてください。いまの入力は保存されていません。',
  transfer_unavailable: 'いまは案を保存する場所につながりません。少し待ってからもう一度押してください。',
  transfer_value_too_large: '長すぎる項目があるため、保存していません。',
  transfer_shorten_unavailable: 'いまは文章を短くする機能を使えません。手で直してください。',
  transfer_account_missing: '転載先のクライアントコードとログインIDを入れて保存してから、確認してください。',
  transfer_account_invalid: '転載先のアカウントに使えない文字があるか、長すぎます。保存していません。',
  transfer_customer_unknown: '元の求人の会社がHubSpotで1社に決まらないため、宛先の顧客を確かめられません。取引と会社の結び付けを確かめてください。確認は記録していません。',
  transfer_account_mismatch: 'このログインIDは、元の求人の会社のAirWorkの求人に記録がありません。宛先の取り違えがないか確かめてください。確認は記録していません。',
  transfer_confirmation_expired: '確認から7日を過ぎています。元の求人を見て、もう一度確認してください。',
  transfer_must_fix: '直すまで確認できない項目が残っています。「直すまで確認できない」と書かれた項目を直して保存してから、もう一度押してください。',
  transfer_unseen: 'まだ見ていない要確認があります。まとめて確かめる候補と、1件ずつの「見ました」に印を付けてから、もう一度押してください。',
  transfer_source_changed: '案を作ったあとに、元の求人が変わっています。下の違いを見て、「元の求人から作り直す」を押してください。',
  transfer_not_confirmed: 'いまの内容はまだ確認されていません。確認してから、もう一度押してください。',
  transfer_already_live: '同じ求人が、この媒体でもう公開中です。案は作っていません。画面を開き直すと、その求人を見られます。',
  transfer_live_unread: 'この媒体で公開中の求人を読めませんでした。二重に載せないよう、案は作っていません。少し待ってからもう一度押してください。',
  transfer_already_posted: 'この求人は、もう入れた（または、ほかの人が入れ始めた）記録があります。上の記録を見て確かめ、印を付けてから、もう一度押してください。',
  transfer_post_invalid: '記録できませんでした。番号は半角の英数字（数字を含む）か、https:// で始まるURLで入れてください。電話番号やメールアドレスに見えるものは記録できません。',
  transfer_post_missing: '取り消す記録が見つかりません。画面を開き直して、いまの記録を確かめてください。',
  transfer_file_unavailable: 'ファイルに入れられない文字があります。要確認の項目を直してから、もう一度押してください。',
};
function messageOf(error: ApiError): string {
  if (error instanceof AuthRequiredError) return 'Googleでログインしてから、もう一度押してください。';
  if (isHubSpotBusy(error)) return HUBSPOT_BUSY_MESSAGE;
  const body = error instanceof ApiHttpError ? error.body : null;
  const code = typeof body === 'object' && body !== null && 'code' in body && typeof body.code === 'string' ? body.code : '';
  if (MESSAGES[code]) return MESSAGES[code];
  return error instanceof ApiTimeoutError ? '返事がありませんでした。少し待ってからもう一度押してください。' : 'うまくいきませんでした。少し待ってからもう一度押してください。';
}
/** 案を作ったあとの元の求人の違い（確認・ファイルを断られたとき）。 */
function changesOf(body: unknown): TransferSourceChange[] {
  return typeof body === 'object' && body !== null && 'changes' in body && Array.isArray(body.changes) ? body.changes as TransferSourceChange[] : [];
}
function fileName(disposition: string): string {
  const encoded = /filename\*=UTF-8''([^;]+)/.exec(disposition)?.[1];
  return encoded ? decodeURIComponent(encoded) : /filename="([^"]+)"/.exec(disposition)?.[1] ?? 'draft';
}
/** 元の求人についての要確認に付ける印の名前（サーバと同じ）。 */
const SOURCE = 'source_findings';
/** 文を区切り、もう一方の文に無いところに印を付ける。 */
function Marked({ text, other }: { text: string; other: string }) {
  const cut = (value: string) => value.split(/(?<=[。\n])/);
  const known = new Set(cut(other).map(part => part.trim()));
  return <>{cut(text).map((part, index) => part.trim() === '' || known.has(part.trim()) ? part : <mark key={index}>{part}</mark>)}</>;
}
/** 根拠がはっきりした候補だけの項目。一覧でまとめて確かめる。 */
const isBulk = (field: TransferField) => field.basis !== null && !field.basis.weak && field.stops.length === 0 && field.checks.length === 1;
const nameOfOption = (field: TransferField, value: string) => field.options.find(([code]) => code === value)?.[1] ?? value;
const rowId = (key: string) => `td-row-${key}`;
const valuesOf = (draft: TransferDraft) => Object.fromEntries(draft.fields.map(field => [field.key, field.value]));
const time = (iso: string) => new Date(iso).toLocaleString('ja-JP', { timeZone: 'Asia/Tokyo', year: 'numeric', month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });

/** 選択肢が多いとき（AirWork の職種など）は、文字で探して選ぶ。 */
function OptionInput({ field, value, onChange }: { field: TransferField; value: string; onChange: (value: string) => void }) {
  const label = field.options.find(([code]) => code === value)?.[1] ?? '';
  const [text, setText] = useState(label);
  if (field.options.length <= 20) {
    return <select aria-label={field.label} value={value} onChange={event => { onChange(event.target.value); }}>
      <option value="">（空欄）</option>
      {field.options.map(([code, name]) => <option key={code} value={code}>{name}</option>)}
    </select>;
  }
  const found = field.options.find(([, name]) => name === text);
  return <>
    <input aria-label={field.label} list={`td-${field.key}`} value={text} placeholder="言葉を入れて探す" onChange={event => {
      const next = event.target.value;
      setText(next); onChange(field.options.find(([, name]) => name === next)?.[0] ?? '');
    }} />
    <datalist id={`td-${field.key}`}>{field.options.map(([code, name]) => <option key={code} value={name} />)}</datalist>
    {text && !found && <p className="td-hint">一覧から選ぶと入ります。</p>}
  </>;
}

function FieldRow({ field, value, path, copyable, copyReady, seenPosts, seen, onSeen, onChange, onRefused }: { field: TransferField; value: string; path: string; copyable: boolean; copyReady: boolean; seenPosts: string; seen: boolean; onSeen: ((seen: boolean) => void) | null; onChange: (value: string) => void; onRefused: (error: ApiError) => void }) {
  const [target, setTarget] = useState(String(field.max_chars ?? ''));
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const length = Array.from(value).length;
  const goal = Number(target);
  const review = field.checks.length > 0;
  const stopped = field.stops.length > 0;
  async function shorten() {
    setBusy(true); setMessage('');
    const result = await apiPost<{ text: string | null; issues: string[] }>(`${path}/shorten`, { key: field.key, text: value, max_chars: goal }, { timeoutMs: 260_000 });
    setBusy(false);
    if (!result.ok) { setMessage(messageOf(result.error)); return; }
    if (result.data.text === null) { setMessage(`短くした文が確認を通らなかったため、入れていません：${result.data.issues.join('、')}`); return; }
    onChange(result.data.text);
    setMessage(['短くした文を入れました。元の文と見比べてから保存してください。', ...result.data.issues].join(' '));
  }
  async function copy() {
    // ファイルと同じく、確認済みで元の求人も変わっていないときだけ、サーバの文を写す。
    setBusy(true); setMessage('');
    const result = await apiGet<{ values: Record<string, string> }>(`${path}/files/copy${seenPosts}`, { timeoutMs: 60_000 });
    setBusy(false);
    if (!result.ok) { setMessage(messageOf(result.error)); onRefused(result.error); return; }
    try { await navigator.clipboard.writeText(result.data.values[field.key] ?? ''); setMessage('コピーしました。'); } catch { setMessage('コピーできませんでした。欄の文字を選んでコピーしてください。'); }
  }
  const bulk = isBulk(field);
  return <div id={rowId(field.key)} tabIndex={-1} className={review ? 'td-row td-review' : 'td-row'}>
    <div className="td-name">
      <strong>{field.label}</strong>
      {field.need === 'yes' && <span className="td-need">必須</span>}
      {review && <span className="td-mark">{stopped ? '直すまで確認できない' : seen ? '見ました' : bulk ? 'まとめて確認' : field.basis ? '候補を確認' : '要確認'}</span>}
      {field.from && <small>元：{field.from}</small>}
    </div>
    <div className="td-value">
      {field.options.length > 0 ? <OptionInput field={field} value={value} onChange={onChange} />
        : value.length > 60 || value.includes('\n') || field.kind === 'text'
          ? <textarea aria-label={field.label} rows={Math.min(12, Math.max(2, value.split('\n').length + Math.floor(length / 60)))} value={value} onChange={event => { onChange(event.target.value); }} />
          : <input aria-label={field.label} value={value} onChange={event => { onChange(event.target.value); }} />}
      {review && <ul className="td-checks">{field.checks.map(check => <li key={check}>{field.stops.includes(check) && <strong>直す：</strong>}{check}</li>)}</ul>}
      {field.advice && <p className="td-advice"><strong>直し方：</strong>{field.advice}</p>}
      {field.original !== '' && value !== field.original && (field.options.length > 0 || !field.original.includes('\n') && field.original.length <= 60
        ? <p className="td-hint">元の求人から写した値：{nameOfOption(field, field.original)}</p>
        : <div className="td-compare">
          <div><strong>元の文</strong><p><Marked text={field.original} other={value} /></p></div>
          <div><strong>いまの文</strong><p><Marked text={value} other={field.original} /></p></div>
        </div>)}
      {onSeen && review && !stopped && !bulk && <label className="td-seen"><input type="checkbox" aria-label={`${field.label}の要確認を見ました`} checked={seen} onChange={event => { onSeen(event.target.checked); }} />見ました（このままでよい）</label>}
      {(field.kind === 'text' || copyable) && value !== '' && <div className="td-tools">
        <span>{length.toLocaleString('ja-JP')}字{field.max_chars !== null && ` ／ ${field.max_chars.toLocaleString('ja-JP')}字まで`}</span>
        {field.kind === 'text' && <>
          <label>短くする長さ<input inputMode="numeric" aria-label={`${field.label}を短くする長さ`} value={target} onChange={event => { setTarget(event.target.value); }} />字</label>
          <button type="button" className="jc-button" disabled={busy || !(goal >= 10 && goal < length)} onClick={() => { void shorten(); }}>{busy ? '短くしています' : 'AIで短くする'}</button>
        </>}
        {copyable && <button type="button" className="jc-button" disabled={busy || !copyReady} onClick={() => { void copy(); }}>コピー</button>}
      </div>}
      {message && <p role="status" className="td-hint">{message}</p>}
    </div>
  </div>;
}

/** HRハッカーの求人から、ほかの媒体の入力の形に合わせた案を作り、直して、ファイルで出す。 */
export function TransferDraftPanel({ listingId }: { listingId: string }) {
  const base = `/api/job-copy/listings/${encodeURIComponent(listingId)}/transfer-drafts`;
  const [list, setList] = useState<TransferList | null>(null);
  const [selected, setSelected] = useState('');
  const [edits, setEdits] = useState<Record<string, Record<string, string>>>({});
  const [accountEdit, setAccountEdit] = useState<TransferAccount | null>(null);
  const [onlyReview, setOnlyReview] = useState(false);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [changes, setChanges] = useState<TransferSourceChange[]>([]);
  // 見た印は、そのときの値と要確認の文に付ける。どちらかが変わると外れる。
  const [seenMarks, setSeenMarks] = useState<ReadonlySet<string>>(new Set());
  const [notice, setNotice] = useState('');
  const [remaking, setRemaking] = useState(false);
  // 入れた記録を見た印。記録が増えると外れる。
  const [ackedPosts, setAckedPosts] = useState('');
  const [entries, setEntries] = useState<TransferEntry[] | null>(null);
  // 入力欄の中の状態（探している文字など）を、保存・作り直しのあとに作り直すための番号。
  const [version, setVersion] = useState(0);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    const request = new AbortController();
    void apiGet<TransferList>(base, { signal: request.signal }).then(result => {
      if (request.signal.aborted) return;
      if (!result.ok) { setError(messageOf(result.error)); return; }
      setList(result.data); setSelected(result.data.media[0]?.[0] ?? '');
    });
    return () => { alive.current = false; request.abort(); };
  }, [base]);
  if (!list) return error ? <p role="alert">{error}</p> : <p role="status">読み込んでいます。</p>;

  const draft = list.drafts.find(item => item.medium === selected) ?? null;
  const mediumName = list.media.find(([id]) => id === selected)?.[1] ?? '';
  const live = list.live.find(item => item.medium === selected) ?? null;
  const path = `${base}/${encodeURIComponent(selected)}`;
  const edited = edits[selected] ?? {};
  const changed = draft ? draft.fields.filter(field => edited[field.key] !== undefined && edited[field.key] !== field.value) : [];
  const account = accountEdit ?? draft?.account ?? null;
  const accountChanged = draft?.account != null && account !== null && (account.client_code !== draft.account.client_code || account.login_id !== draft.account.login_id);
  const unsaved = changed.length + (accountChanged ? 1 : 0);
  const confirmed = draft?.confirmation != null && !draft.confirmation_expired;
  const posts = list.posts.filter(post => post.medium === selected);
  const concerns = posts.filter(post => isConcern(post, list.me));
  const concernIds = concerns.map(post => post.id).join(',');
  const blocked = concernIds !== '' && ackedPosts !== concernIds;
  const seenPosts = concernIds !== '' && !blocked ? `?seen=${encodeURIComponent(concernIds)}` : '';
  const setPosts = (next: TransferPost[]) => { if (alive.current) setList(current => current && { ...current, posts: next }); };
  const refused = (error: unknown) => { const next = postsOf(error); if (next) setPosts(next); };
  const markOf = (key: string, value: string, checks: string[]) => JSON.stringify([listingId, selected, key, value, checks]);
  const isSeen = (field: TransferField) => seenMarks.has(markOf(field.key, field.value, field.checks));
  const findings = draft?.source_findings ?? [];
  const findingMark = (finding: string) => markOf(SOURCE, '', [finding]);
  const unseenFindings = findings.filter(finding => !seenMarks.has(findingMark(finding))).length;
  const markAll = (fields: TransferField[], on: boolean) => { setSeenMarks(current => { const next = new Set(current); for (const field of fields) { const name = markOf(field.key, field.value, field.checks); if (on) next.add(name); else next.delete(name); } return next; }); };
  const goTo = (key: string) => {
    setOnlyReview(false);
    window.setTimeout(() => { const row = document.getElementById(rowId(key)); row?.scrollIntoView({ block: 'center' }); row?.querySelector<HTMLElement>('select, input, textarea')?.focus({ preventScroll: true }); }, 0);
  };
  const mark = (name: string, on: boolean) => { setSeenMarks(current => { const next = new Set(current); if (on) next.add(name); else next.delete(name); return next; }); };
  const review = draft ? draft.fields.filter(field => field.checks.length > 0) : [];
  const mustFix = review.filter(field => field.stops.length > 0);
  const unseen = review.filter(field => field.stops.length === 0 && !isSeen(field)).length + unseenFindings;
  const bulk = review.filter(isBulk);
  const bulkSeen = bulk.every(isSeen);
  const single = review.filter(field => field.stops.length === 0 && !isBulk(field));
  const shown = draft ? (onlyReview ? review.filter(field => !isBulk(field)) : draft.fields) : [];
  const groups = [...new Set(shown.map(field => field.group))];
  function store(next: TransferDraft) {
    setList(current => current && { ...current, drafts: [...current.drafts.filter(item => item.medium !== next.medium), next] });
    setEdits(current => ({ ...current, [next.medium]: {} }));
    setAccountEdit(null); setEntries(null);
    setVersion(current => current + 1);
  }
  async function act(name: string, work: () => Promise<{ ok: true; data: TransferDraft } | { ok: false; error: ApiError }>, done: string) {
    setBusy(name); setError(''); setNotice(''); setChanges([]);
    const result = await work();
    if (!alive.current) return;
    setBusy('');
    if (result.ok) { store(result.data); setNotice(done); return; }
    setError(messageOf(result.error));
    if (result.error instanceof ApiHttpError) setChanges(changesOf(result.error.body));
  }
  const create = () => act('create', () => apiPost<TransferDraft>(path, { replaces: draft?.updated_at ?? null }, { timeoutMs: 60_000 }), '案を作りました。要確認の項目から確かめてください。');
  const save = () => { if (draft) void act('save', () => apiPut<TransferDraft>(path, { values: { ...valuesOf(draft), ...edited }, account, base: draft.updated_at }), draft.confirmation ? '保存しました。内容が変わったので、もう一度確認してください。' : '保存しました。'); };
  const confirm = () => { if (draft) void act('confirm', () => apiPost<TransferDraft>(`${path}/confirm`, {
    base: draft.updated_at,
    seen: Object.fromEntries([...(findings.length > 0 && unseenFindings === 0 ? [[SOURCE, findings] as const] : []), ...review.filter(isSeen).map(field => [field.key, field.checks] as const)]),
  }, { timeoutMs: 60_000 }), '確認を記録しました。'); };
  /** 媒体の画面に 1 件ずつ入れるときの一覧。ファイルと同じく、確認済みで元の求人も変わっていないときだけサーバが返す。 */
  async function openEntries() {
    setBusy('copy'); setError(''); setNotice(''); setChanges([]);
    const result = await apiGet<{ entries: TransferEntry[] }>(`${path}/files/copy${seenPosts}`, { timeoutMs: 60_000 });
    if (!alive.current) return;
    setBusy('');
    if (result.ok) { setEntries(result.data.entries); return; }
    setError(messageOf(result.error)); refused(result.error);
    if (result.error instanceof ApiHttpError) setChanges(changesOf(result.error.body));
  }
  async function download(format: string) {
    setBusy(format); setError(''); setNotice(''); setChanges([]);
    try {
      const response = await fetch(`${path}/files/${encodeURIComponent(format)}${seenPosts}`, { credentials: 'same-origin', headers: { Accept: 'application/json' } });
      if (!response.ok) {
        const body: unknown = await response.json().catch(() => null);
        setError(response.status === 401 ? messageOf(new AuthRequiredError()) : messageOf(new ApiHttpError(response.status, body)));
        setChanges(changesOf(body));
        refused(body);
      } else {
        const url = URL.createObjectURL(await response.blob());
        const link = document.createElement('a');
        link.href = url; link.download = fileName(response.headers.get('Content-Disposition') ?? ''); link.click();
        window.setTimeout(() => { URL.revokeObjectURL(url); }, 1000);
      }
    } catch { setError('ファイルを受け取れませんでした。少し待ってからもう一度押してください。'); }
    setBusy('');
  }
  return <div className="td-panel">
    <div className="td-media" role="group" aria-label="媒体">
      {list.media.map(([id, name]) => <button key={id} type="button" className="jc-button" aria-pressed={selected === id} disabled={busy !== ''} onClick={() => { setSelected(id); setAccountEdit(null); setError(''); setNotice(''); setChanges([]); setRemaking(false); setOnlyReview(false); setEntries(null); }}>
        {name}<small>{list.drafts.some(item => item.medium === id) ? '案あり' : '案なし'}{list.posts.some(post => post.medium === id && post.posted && post.voided === null) && '・入れた記録あり'}</small>
      </button>)}
    </div>
    {selected === 'airwork' && <p className="td-posting"><strong>お客様の直接の募集として載せます。</strong>元の求人が職業紹介でも、職業紹介の印・紹介会社の名前・許可番号は入れません。</p>}
    <LiveNotice medium={selected} mediumName={mediumName} live={live} unread={list.live_unread} companyUnread={list.live_company_unread} />
    <PostedWarning posts={concerns} mediumName={mediumName} acked={!blocked} onAck={on => { setAckedPosts(on ? concernIds : ''); }} />
    {!draft && live?.same !== true && <div>
      <p>この求人の内容を、{mediumName}の入力項目に写した案を作ります。媒体への登録と公開は行いません。</p>
      <button type="button" className="jc-button jc-primary" disabled={busy !== ''} onClick={() => { void create(); }}>{busy === 'create' ? '作っています' : `${mediumName}向けの案を作る`}</button>
    </div>}
    {error && <p role="alert" className="jc-error">{error}</p>}
    {changes.length > 0 && <table className="td-changes"><caption>元の求人の違い</caption>
      <thead><tr><th scope="col">項目</th><th scope="col">案を作ったとき</th><th scope="col">いま</th></tr></thead>
      <tbody>{changes.map(change => <tr key={change.label}><th scope="row">{change.label}</th><td>{change.before === '' ? '（空欄）' : change.before}</td><td>{change.after === '' ? '（空欄）' : change.after}</td></tr>)}</tbody>
    </table>}
    {notice && <p role="status" className="td-hint">{notice}</p>}
    {draft && <>
      <p>元の求人：{draft.source_name || '求人名なし'}（HRハッカーの求人番号 {draft.source_hrh_id}）<br />
        <small>作った日時：{time(draft.created_at)}／最後に保存：{draft.updated_by}、{time(draft.updated_at)}</small></p>
      <TransferPosts key={`posts-${selected}`} posts={posts} me={list.me} mediumName={mediumName} path={path} confirmed={confirmed && unsaved === 0} blocked={blocked} messageOf={messageOf} onPosts={setPosts} />
      <ul className="td-notes">{draft.notes.map(note => <li key={note}>{note}</li>)}</ul>
      {findings.length > 0 && <div className="td-findings"><strong>元の求人で確かめること</strong>
        <ul>{findings.map(finding => <li key={finding}><p>{finding}</p>
          <label className="td-seen"><input type="checkbox" aria-label={`見ました：${finding}`} checked={seenMarks.has(findingMark(finding))} onChange={event => { mark(findingMark(finding), event.target.checked); }} />見ました（このままでよい）</label></li>)}</ul></div>}
      {account && <section className={draft.account_checks.length > 0 ? 'td-account td-review' : 'td-account'} aria-label="転載先のアカウント"><h4>転載先のアカウント</h4>
        <label>クライアントコード<input value={account.client_code} onChange={event => { setNotice(''); setAccountEdit({ ...account, client_code: event.target.value }); }} /></label>
        <label>ログインID<input value={account.login_id} onChange={event => { setNotice(''); setAccountEdit({ ...account, login_id: event.target.value, login_note: '' }); }} /></label>
        {account.login_note && account.login_id && <p className="td-hint">{account.login_note}</p>}
        {draft.account_checks.length > 0 && <ul className="td-checks">{draft.account_checks.map(check => <li key={check}>要確認：{check}</li>)}</ul>}
      </section>}
      {entries && confirmed && unsaved === 0 && !blocked && <TransferEntries key={draft.updated_at} medium={mediumName} entries={entries} onClose={() => { setEntries(null); }} />}
      {bulk.length > 0 && <section className="td-bulk" aria-label="まとめて確かめる候補"><h4>まとめて確かめる候補 {String(bulk.length)}件</h4>
        <table><thead><tr><th scope="col">項目</th><th scope="col">入れた値</th><th scope="col">どこから</th><th scope="col">根拠の文</th><th scope="col"><span className="td-hidden">操作</span></th></tr></thead>
          <tbody>{bulk.map(field => { const now = edited[field.key] ?? field.value; return <tr key={field.key}>
            <th scope="row">{field.label}</th>
            <td>{now === '' ? '（空欄）' : nameOfOption(field, now)}{now !== field.value && <small>直しました（保存前）</small>}</td>
            <td>{field.basis?.origin}</td><td>{[field.basis?.text, field.basis?.ask].filter(Boolean).map(line => <p key={line}>{line}</p>)}</td>
            <td><button type="button" className="jc-button" aria-label={`${field.label}を直す`} onClick={() => { goTo(field.key); }}>直す</button></td></tr>; })}</tbody></table>
        <div className="td-bulk-action">{bulkSeen
          ? <><span>{String(bulk.length)}件を確認しました。</span><button type="button" className="jc-button" onClick={() => { markAll(bulk, false); }}>取り消す</button></>
          : <button type="button" className="jc-button" disabled={bulk.some(field => edited[field.key] !== undefined && edited[field.key] !== field.value)} onClick={() => { markAll(bulk, true); }}>{String(bulk.length)}件をまとめて確認した</button>}</div>
      </section>}
      <div className="td-summary">
        <strong>要確認 {String(review.length + findings.length)}件</strong>
        <span>直すまで確認できない項目 {String(mustFix.length)}件・まとめて確かめる候補 {String(bulk.length)}件・1つずつ見る項目 {String(single.length + findings.length)}件（まだ見ていない要確認 {String(unseen)}件）</span>
        <label><input type="checkbox" checked={onlyReview} onChange={event => { setOnlyReview(event.target.checked); }} />要確認だけを見る</label>
      </div>
      {groups.map(group => <section key={group} aria-label={group}><h4>{group}</h4>
        {shown.filter(field => field.group === group).map(field => <FieldRow key={`${selected}-${field.key}-${String(version)}`} field={field} path={path} copyable={selected === 'jmty'} copyReady={confirmed && unsaved === 0 && !blocked} seenPosts={seenPosts} onRefused={refused}
          seen={isSeen(field)} onSeen={edited[field.key] === undefined ? on => { mark(markOf(field.key, field.value, field.checks), on); } : null}
          value={edited[field.key] ?? field.value} onChange={value => { setNotice(''); setEdits(current => ({ ...current, [selected]: { ...current[selected], [field.key]: value } })); }} />)}
      </section>)}
      <div className="td-actions">
        <button type="button" className="jc-button jc-primary" disabled={busy !== '' || unsaved === 0} onClick={save}>{busy === 'save' ? '保存しています' : '保存して確かめ直す'}</button>
        {draft.files.map(([format, label]) => <button key={format} type="button" className="jc-button" disabled={busy !== '' || unsaved > 0 || !confirmed || blocked} onClick={() => { void (format === 'copy' ? openEntries() : download(format)); }}>{label}</button>)}
        <button type="button" className="jc-button" disabled={busy !== '' || unsaved > 0 || confirmed || draft.account_checks.length > 0 || mustFix.length > 0 || unseen > 0} onClick={confirm}>{busy === 'confirm' ? '記録しています' : 'この内容で確認した'}</button>
        {account && <button type="button" className="jc-button" disabled={busy !== '' || unsaved > 0 || !confirmed || blocked} onClick={() => { void download('handoff'); }}>転載作業へ渡すファイルを出す</button>}
        {!confirmed && <button type="button" className="jc-button" disabled={busy !== '' || unsaved > 0} onClick={() => { void download('preview'); }}>途中の案を見る表を出す（未確認）</button>}
        <button type="button" className="jc-button" disabled={busy !== '' || live?.same === true} onClick={() => { setRemaking(true); }}>元の求人から作り直す</button>
        <span>{unsaved > 0 ? `保存していない変更が${String(unsaved)}件あります。ファイルは保存してから出せます。` : ''}
          {draft.confirmation && draft.confirmation_expired ? ` ${time(draft.confirmation.at)}の確認から7日を過ぎました。元の求人を見て、もう一度確認してください。` : draft.confirmation ? ` 確認済み：${draft.confirmation.by}、${time(draft.confirmation.at)}（7日間有効。直して保存すると、確認は取り消されます）` : ' まだ確認されていません。項目を直し、候補をまとめて確かめ、残りの要確認を1件ずつ見てから確認してください。媒体に入れるファイルとコピーは、確認のあとに使えます。'}{confirmed && blocked ? ' 入れた記録があります。上の記録を確かめて印を付けると、ファイルとコピーを使えます。' : ''}</span>
        {remaking && <div role="alertdialog" aria-label="作り直す前の確認">
          <p>いまの元の求人の内容から作り直します。手で直した文章は消えます。選んだ値は、元の求人の書き方が前と同じ項目だけ、候補として残ります。作り直しますか。</p>
          <button type="button" className="jc-button" onClick={() => { setRemaking(false); void create(); }}>作り直す</button>
          <button type="button" className="jc-button" onClick={() => { setRemaking(false); }}>やめる</button>
        </div>}
      </div>
    </>}
  </div>;
}
