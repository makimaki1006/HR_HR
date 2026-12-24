import { useEffect, useRef, useState } from 'react';
import { apiGet, apiPost, apiPut, ApiHttpError, ApiInvalidResponseError, ApiNetworkError, ApiTimeoutError, AuthRequiredError } from '../../api/client';
import type { ApiResult } from '../../api/client';
import { isHubSpotBusy, HUBSPOT_BUSY_MESSAGE } from './SnapshotErrorNotice';
import { InfoTip } from './InfoTip';
interface Check { label: string; value: string | null; review: boolean; reason: string | null; missing_chunks: string[] }
export interface RikuroziDraft {
  regeneration_count?: number; review_required: boolean; threshold: number; min_sentence_chars: number; csv: string;
  comparisons: { title: string; media: string; publication: string; ratio: number | null; too_similar: boolean; whole_match: boolean; matched_sentences: string[] }[];
  copied: Check[]; generated: Check[]; images?: string[]; generated_values?: Record<string, string>;
}
interface DraftJob { status: 'running' | 'done'; draft?: RikuroziDraft }
interface CreatedListing { status: 'created' | 'existing' | 'skipped'; listing_id: string | null; linked_deals: number; unlinked_deals: number }
interface MadeListing { listing_id: string; name: string | null; reclogi_id: string | null }
function errorCode(error: unknown): string {
  const body = error instanceof ApiHttpError ? error.body : null;
  return typeof body === 'object' && body !== null && 'code' in body && typeof body.code === 'string' ? body.code : '';
}
const ID_ERRORS: Record<string, string> = {
  reclogi_id_invalid: '半角の数字だけで入力してください。',
  reclogi_id_in_use: 'このIDは、ほかの求人にすでに入っています。保存していません。',
  reclogi_id_already_set: 'この求人にはすでにIDが入っています。保存していません。',
  not_a_rikurozi_listing: 'リクロジ向けに作った求人ではないため、保存していません。',
};

/** リクロジ向けに作った求人のうち、リクロジの求人IDがまだ入っていないものに、人がIDを入れる。 */
function ReclogiIdField({ listingId, reload }: { listingId: string; reload: number }) {
  const [rows, setRows] = useState<MadeListing[]>([]);
  const [values, setValues] = useState<Record<string, string>>({});
  const [message, setMessage] = useState<Record<string, string>>({});
  useEffect(() => {
    const request = new AbortController();
    void apiGet<{ listings: MadeListing[] }>(`/api/job-copy/listings/${encodeURIComponent(listingId)}/rikurozi-listing`, { signal: request.signal }).then(result => {
      if (!request.signal.aborted && result.ok) setRows(Array.isArray(result.data.listings) ? result.data.listings : []);
    });
    return () => { request.abort(); };
  }, [listingId, reload]);
  async function save(row: MadeListing) {
    const result = await apiPut<{ reclogi_id: string }>(`/api/job-copy/rikurozi-listings/${encodeURIComponent(row.listing_id)}/reclogi-id`, { reclogi_id: (values[row.listing_id] ?? '').trim() });
    if (result.ok) {
      setRows(current => current.map(item => item.listing_id === row.listing_id ? { ...item, reclogi_id: result.data.reclogi_id } : item));
      setMessage(current => ({ ...current, [row.listing_id]: '' }));
    } else {
      setMessage(current => ({ ...current, [row.listing_id]: ID_ERRORS[errorCode(result.error)] ?? '保存できませんでした。少し待ってからもう一度お試しください。' }));
    }
  }
  if (rows.length === 0) return null;
  return <section aria-label="リクロジ向けに作った求人">
    <h4>リクロジ向けに作った求人</h4>
    {rows.map(row => <div key={row.listing_id}>
      <p>{row.name ?? '求人名なし'}{/^\d+$/.test(row.listing_id) && <> <a href={`/app/job-copy?listing=${encodeURIComponent(row.listing_id)}`} target="_blank" rel="noreferrer">この求人を開く（新しいタブ）</a></>}</p>
      {row.reclogi_id
        ? <p>リクロジに取り込み済み（リクロジの求人ID：{row.reclogi_id}）</p>
        : <form onSubmit={event => { event.preventDefault(); void save(row); }}>
          <label>リクロジの求人ID（リクロジに取り込んだあとで入力します）
            <input inputMode="numeric" value={values[row.listing_id] ?? ''} onChange={event => { setValues(current => ({ ...current, [row.listing_id]: event.target.value })); }} />
          </label>
          <button type="submit" className="jc-button" disabled={!(values[row.listing_id] ?? '').trim()}>IDを保存</button>
          {message[row.listing_id] && <p role="alert">{message[row.listing_id]}</p>}
        </form>}
    </div>)}
  </section>;
}

const isAborted = (signal: AbortSignal) => signal.aborted;
/** 確認の通信が一時的に失敗したもの（理由のコードが無い）。続けて待つ。 */
function transient(error: unknown): boolean {
  return error instanceof ApiNetworkError || error instanceof ApiInvalidResponseError || error instanceof ApiTimeoutError || (error instanceof ApiHttpError && errorCode(error) === '');
}
const POLL_INTERVAL_MS = 3_000;
const POLL_LIMIT_MS = 1_620_000;
const POLL_TRANSIENT_MAX = 5;
/** 出来上がるまで数秒おきに確かめる。一時的な失敗は続けて5回までは待ち続ける。 */
async function waitDraft(jobId: string, signal: AbortSignal, now: () => number = Date.now): Promise<ApiResult<DraftJob> | 'gave_up'> {
  const deadline = now() + POLL_LIMIT_MS;
  let failures = 0;
  for (;;) {
    const res = await apiGet<DraftJob>(`/api/job-copy/rikurozi-draft-jobs/${encodeURIComponent(jobId)}`, { signal, timeoutMs: 30_000 });
    if (res.ok && res.data.status === 'done') return res;
    if (!res.ok && !transient(res.error)) return res;
    failures = res.ok ? 0 : failures + 1;
    if (failures >= POLL_TRANSIENT_MAX || now() >= deadline || signal.aborted) return 'gave_up';
    await new Promise<void>(resolve => { const timer = window.setTimeout(resolve, POLL_INTERVAL_MS); signal.addEventListener('abort', () => { window.clearTimeout(timer); resolve(); }, { once: true }); });
    if (isAborted(signal)) return 'gave_up';
  }
}

export function RikuroziDraftPanel({ listingId }: { listingId: string }) {
  const [draft, setDraft] = useState<RikuroziDraft | null>(null);
  const [busy, setBusy] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportMessage, setExportMessage] = useState('');
  const [reload, setReload] = useState(0);
  const [error, setError] = useState('');
  // 要確認が残っているときに「このまま作りますか」を一度だけたずねる（たずねている間は true）。
  const [confirming, setConfirming] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const controller = useRef<AbortController | null>(null);
  const draftTop = useRef<HTMLHeadingElement | null>(null);
  useEffect(() => () => { controller.current?.abort(); }, []);
  // 案ができたら、案の先頭までスクロールする。
  useEffect(() => { if (draft) draftTop.current?.scrollIntoView({ block: 'start', behavior: 'smooth' }); }, [draft]);
  const reviewCount = draft ? [...draft.copied, ...draft.generated].filter(item => item.review).length : 0;
  async function generate() {
    controller.current?.abort(); const request = new AbortController(); controller.current = request;
    setBusy(true); setError(''); setDraft(null); setExportMessage(''); setConfirming(false); setConfirmed(false);
    const stale = () => request.signal.aborted;
    // 受け付けたら裏で作る。画面は数秒おきに出来上がりを確かめる（数分かかる）。
    const accepted = await apiPost<{ job_id: string }>(`/api/job-copy/listings/${encodeURIComponent(listingId)}/rikurozi-draft`, {}, { signal: request.signal, timeoutMs: 60_000 });
    if (stale()) return;
    const result = accepted.ok ? await waitDraft(accepted.data.job_id, request.signal) : accepted;
    if (stale()) return;
    if (result === 'gave_up') setError('出来上がりを確かめられないまま時間が過ぎたため、待つのをやめました。もう一度押すと、作っている途中ならその続きを待ちます。');
    else if (result.ok && result.data.draft) setDraft(result.data.draft);
    else {
      const code = result.ok ? '' : errorCode(result.error);
      setError(code === 'draft_copy_mismatch' ? '原本から写した条件が一致しないため、出力を止めました（要確認）。担当者が原本の内容を確認してください。'
        : !result.ok && result.error instanceof AuthRequiredError ? 'Googleでログインしてから作り直してください。'
        : !result.ok && isHubSpotBusy(result.error) ? HUBSPOT_BUSY_MESSAGE
        : code === 'draft_busy' ? 'ほかの案を作っている最中のため受け付けられませんでした。少し待ってからもう一度押してください。'
        : code === 'draft_job_not_found' ? '作っていた案が見つかりません（サーバーが再起動した可能性があります）。もう一度押してください。'
        : !result.ok && result.error instanceof ApiTimeoutError ? '受け付けの返事が来ませんでした。少し待ってからもう一度押してください。'
        : '案を作成できませんでした（要確認）。顧客との関連、求人の本文・事業所の情報を確認してから作り直してください。');
    }
    setBusy(false);
  }
  function download() {
    if (!draft) return;
    const url = URL.createObjectURL(new Blob([draft.csv], { type: 'text/csv;charset=utf-8' }));
    const link = document.createElement('a'); link.href = url; link.download = 'リクロジメディア_確認用の案.csv'; link.click();
    window.setTimeout(() => { URL.revokeObjectURL(url); }, 1000);
  }
  // 押したときに、HubSpotへ新しい求人を1件だけ作ってからCSVを出す。作れなければCSVは出さない。
  async function exportCsv(force = false) {
    if (!draft || exporting) return;
    if (reviewCount > 0 && !confirmed && !force) { setConfirming(true); return; }
    setConfirming(false);
    setExporting(true); setExportMessage('');
    const result = await apiPost<CreatedListing>(`/api/job-copy/listings/${encodeURIComponent(listingId)}/rikurozi-listing`, { generated: draft.generated_values ?? {} }, { timeoutMs: 60_000 });
    setExporting(false);
    if (!result.ok) {
      const code = errorCode(result.error);
      setExportMessage(result.error instanceof AuthRequiredError ? 'Googleでログインしてから、もう一度押してください。'
        : isHubSpotBusy(result.error) ? HUBSPOT_BUSY_MESSAGE
        : code === 'deal_relation_missing' ? '元の求人に関連する案件がないため、求人を作っていません。案件との関連を確認してください。'
        : code === 'listing_title_missing' ? '求人情報タイトルの案が空欄のため、求人を作っていません。案を作り直してください。'
        : 'HubSpotに求人を作れなかったため、CSVは出していません。少し待ってからもう一度押してください。');
      return;
    }
    const made = result.data;
    if (made.status === 'skipped') setExportMessage('いまはHubSpotへの登録を止めているため、求人は作らずにCSVだけを出しました。');
    else {
      const linked = `${String(made.linked_deals)}件の案件に関連付けました。`;
      setExportMessage(`${made.status === 'created' ? 'HubSpotに新しい求人（公開前）を作りました。' : 'すでに作ってある求人を使いました（新しくは作っていません）。'}${linked}${made.unlinked_deals > 0 ? `関連付けできなかった案件が${String(made.unlinked_deals)}件あります。もう一度押すと付け直します。` : ''}`);
      setReload(count => count + 1);
    }
    download();
  }
  return <section className="jc-rikurozi" aria-label="リクロジメディア向けの案">
    <button type="button" className="jc-button" disabled={busy} onClick={() => { void generate(); }}>リクロジメディア向けの案を作る</button>
    {busy && <div className="jc-rikurozi-busy" role="status"><span className="jc-spinner" aria-hidden="true" />作っています（数分かかります）。この画面を開いたままお待ちください。</div>}
    <p>選んだHRハッカーの求人を基準に、同じ顧客のAirWork求人と文章を比べます。</p>
    <p>新しい求人として取り込むCSVを作成します。画像は元の求人の画像1を、アイキャッチ画像に使います。</p>
    <p>公開は「いいえ」で出力します。媒体で公開するときは、担当者が媒体の画面で公開してください。</p>
    <p>元の求人から取得できない連絡先・フォーム設定などの項目は空欄で出力します。</p>
    {error && <p role="alert">{error}</p>}
    <ReclogiIdField listingId={listingId} reload={reload} />
    {draft && <>
      <h3 ref={draftTop} tabIndex={-1}>{draft.review_required ? '要確認の案' : '確認用の案'}</h3>
      <InfoTip className="jc-infotip-left" iconFirst label="確かめていること"><p>CSVを出す前に内容を確認してください。先方への送信・掲載は行いません。</p><p>数字は原文に同じ表記があるかだけを確かめます。通常と研修の取り違えなど、正しい数字を違う文脈で使った誤りは検知できません。給与や時間の意味は担当者が確認してください。</p><p>自動で作り直した回数：{String(draft.regeneration_count ?? 0)}回（最大2回）</p></InfoTip>
      <h4>比べた求人と文の一致率</h4>
      <InfoTip className="jc-infotip-left" iconFirst label="一致率の決まり"><p>文の一致率が{(draft.threshold * 100).toLocaleString('ja-JP', { maximumSignificantDigits: 6 })}％以上の場合、または生成した全文が相手の本文に含まれると「似すぎ・不合格」です。既知の項目見出しを除いて文を比べます。{draft.min_sentence_chars === 0 ? '短い文もすべて数えます。' : `${draft.min_sentence_chars.toLocaleString('ja-JP')}文字未満の文は一致率に数えません。`}</p></InfoTip>
      <ul>{draft.comparisons.map((item, index) => <li key={index}><strong>{item.media} · {item.title}</strong><span>{item.publication} ／ 文の一致率：{item.ratio === null ? '不明（要確認）' : `${(item.ratio * 100).toFixed(1)}％`}{item.too_similar && ' ／ 似すぎ・不合格（要確認）'}</span>
        {item.whole_match && <p>生成した全文が相手の本文に含まれています。</p>}
        {item.matched_sentences.length > 0 && <><span>一致した文</span><ul>{item.matched_sentences.map((sentence, sentenceIndex) => <li key={sentenceIndex}>{sentence}</li>)}</ul></>}
      </li>)}</ul>
      <h4>原本の条件</h4>
      <InfoTip className="jc-infotip-left" iconFirst label="勤務地について"><p>勤務地は基準の事業所を引き継ぎます。詳しい住所は事業所の情報で確認してください。</p></InfoTip>
      <dl>{draft.copied.map(item => <div key={item.label}><dt>{item.label}{item.review && '（要確認）'}</dt><dd>{item.value ?? '不明'}{item.reason && <p>{item.reason}</p>}</dd></div>)}</dl>
      {draft.images && <>
        <h4>使用する画像</h4>
        <ol>{draft.images.slice(0, 3).map((url, index) => <li key={index}>画像{index + 1}：{url || '空欄'}</li>)}</ol>
      </>}
      <h4>作成した文章と確認結果</h4>
      <dl>{draft.generated.map(item => <div key={item.label}><dt>{item.label}{item.review && '（要確認）'}</dt><dd>{item.value ?? '不明'}{item.reason && <p>{item.reason}</p>}{item.missing_chunks.length > 0 && <><p>原文にない数字の表記</p><ul>{item.missing_chunks.map(chunk => <li key={chunk}>{chunk}</li>)}</ul></>}</dd></div>)}</dl>
      {draft.review_required && <p role="status">要確認の項目があります。<InfoTip className="jc-infotip-left" label="くわしく"><p>原文にない数字の表記がある文章は空欄です。似すぎの文章は作り直すか、担当者が確認してください。</p></InfoTip></p>}
      <div className="jc-rikurozi-create">
        <p>押すと HubSpot に新しい求人（公開前）を1件作り、元の求人と同じ案件に付けてから CSV を出します。何度押しても作るのは1件です。</p>
        <button type="button" className="jc-button jc-button-create" disabled={exporting || confirming} onClick={() => { void exportCsv(); }}>HubSpotに求人を作ってCSVを出す</button>
        {confirming && <div className="jc-rikurozi-confirm" role="alertdialog" aria-label="作る前の確認">
          <p>要確認の項目が {String(reviewCount)} 件残っています。このまま作りますか</p>
          <button type="button" className="jc-button jc-button-create" onClick={() => { setConfirmed(true); void exportCsv(true); }}>このまま作る</button>
          <button type="button" className="jc-button" onClick={() => { setConfirming(false); }}>やめる</button>
        </div>}
      </div>
      {exportMessage && <p role="status">{exportMessage}</p>}
    </>}
  </section>;
}
