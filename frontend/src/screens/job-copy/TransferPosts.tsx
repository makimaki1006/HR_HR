import { useRef, useState } from 'react';
import { ApiHttpError, apiPost } from '../../api/client';
import type { ApiError } from '../../api/client';
import type { TransferPost } from '../../generated/TransferPost';

const time = (iso: string) => new Date(iso).toLocaleString('ja-JP', { timeZone: 'Asia/Tokyo', year: 'numeric', month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
/** 二重に入れないために見ておく記録（サーバと同じ決まり）。取り消していない「入れた」と、ほかの人の「入れ始め」。 */
export const isConcern = (post: TransferPost, me: string) => post.voided === null && (post.posted || post.by !== me);
/** 断られた応答に付いている、いまの記録。 */
export function postsOf(error: unknown): TransferPost[] | null {
  const body = error instanceof ApiHttpError ? error.body : error;
  return typeof body === 'object' && body !== null && 'code' in body && body.code === 'transfer_already_posted' && 'posts' in body && Array.isArray(body.posts) ? body.posts as TransferPost[] : null;
}
const stateOf = (post: TransferPost) => !post.posted ? '入れ始めた' : post.private ? '入れた（非公開）' : '入れた（公開されている）';

/** もう入れた記録があることの知らせ。見たと印を付けるまで、ファイルとコピーを使わせない。 */
export function PostedWarning({ posts, mediumName, acked, onAck }: { posts: TransferPost[]; mediumName: string; acked: boolean; onAck: (on: boolean) => void }) {
  if (posts.length === 0) return null;
  const posted = posts.some(post => post.posted);
  return <div role="alert" className="td-posted">
    <strong>{posted ? `この求人は、もう${mediumName}に入れた記録があります。` : `ほかの人が、${mediumName}に入れ始めています。`}</strong>
    <ul>{posts.map(post => <li key={post.id}>{stateOf(post)}：{post.by}、{time(post.at)}{post.media_ref && `、${post.media_ref}`}</li>)}</ul>
    <p>同じ求人を2つ作らないよう、{mediumName}の求人の一覧と、記録した人に確かめてください。</p>
    <label className="td-seen"><input type="checkbox" checked={acked} onChange={event => { onAck(event.target.checked); }} />記録を見て確かめた。このまま進める</label>
  </div>;
}

/** 媒体に入れた記録。足すだけで、書き換えも消しもしない。 */
export function TransferPosts({ posts, me, mediumName, path, confirmed, blocked, messageOf, onPosts }: {
  posts: TransferPost[]; me: string; mediumName: string; path: string; confirmed: boolean; blocked: boolean;
  messageOf: (error: ApiError) => string; onPosts: (posts: TransferPost[]) => void;
}) {
  const [writing, setWriting] = useState(false);
  const [visibility, setVisibility] = useState<'' | 'private' | 'public'>('');
  const [mediaRef, setMediaRef] = useState('');
  const [noRef, setNoRef] = useState(false);
  const [voiding, setVoiding] = useState('');
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  // 応答が届かずに押し直したときは同じ番号で送り、記録を2つ作らない。中身を変えたら別の番号にする。
  const sent = useRef({ body: '', id: '' });
  const live = posts.filter(post => post.voided === null);
  const mine = live.filter(post => post.by === me);
  const started = mine.at(-1)?.posted === false;
  async function send(body: Record<string, unknown>, done: string) {
    const text = JSON.stringify(body);
    if (sent.current.body !== text) sent.current = { body: text, id: crypto.randomUUID() };
    setBusy(true); setError(''); setNotice('');
    const result = await apiPost<TransferPost[]>(`${path}/posts`, { id: sent.current.id, ...body }, { timeoutMs: 30_000 });
    setBusy(false);
    if (!result.ok) {
      setError(messageOf(result.error));
      const now = postsOf(result.error);
      if (now) onPosts(now);
      return;
    }
    sent.current = { body: '', id: '' };
    onPosts(result.data); setNotice(done);
    setWriting(false); setVisibility(''); setMediaRef(''); setNoRef(false); setVoiding(''); setChecked(false);
  }
  return <section className="td-posts" aria-label="媒体に入れた記録"><h4>{mediumName}に入れた記録</h4>
    {posts.length === 0 ? <p className="td-hint">まだ記録はありません。</p> : <table>
      <thead><tr><th scope="col">状態</th><th scope="col">記録した人</th><th scope="col">日時</th><th scope="col">媒体の番号・URL</th><th scope="col"><span className="td-hidden">操作</span></th></tr></thead>
      <tbody>{posts.map(post => <tr key={post.id} className={post.voided ? 'td-voided' : undefined}>
        <th scope="row">{stateOf(post)}{post.voided && <small>取り消し：{post.voided.by}、{time(post.voided.at)}</small>}</th>
        <td>{post.by}</td><td>{time(post.at)}</td><td>{post.media_ref || (post.posted ? '画面に出なかった' : '')}</td>
        <td>{!post.voided && <button type="button" className="jc-button" disabled={busy} aria-label={`${stateOf(post)}（${time(post.at)}）の記録を取り消す`} onClick={() => { setVoiding(post.id); setChecked(false); setError(''); setNotice(''); }}>取り消す</button>}</td>
      </tr>)}</tbody></table>}
    {voiding && <div role="alertdialog" aria-label="記録を取り消す前の確認" className="td-posts-form">
      <p>取り消しても、記録は「取り消し」として残ります。</p>
      <label className="td-seen"><input type="checkbox" checked={checked} onChange={event => { setChecked(event.target.checked); }} />{mediumName}の求人の一覧を見て、入っていない、または書き間違えた記録だと確かめた</label>
      <div><button type="button" className="jc-button" disabled={busy || !checked} onClick={() => { void send({ kind: 'voided', voids: voiding }, '取り消しを記録しました。'); }}>取り消しを記録する</button>
        <button type="button" className="jc-button" disabled={busy} onClick={() => { setVoiding(''); }}>やめる</button></div>
    </div>}
    {writing ? <div className="td-posts-form" role="group" aria-label="入れたことの記録">
      <fieldset><legend>{mediumName}の画面で見た状態</legend>
        <label className="td-seen"><input type="radio" name="td-visibility" checked={visibility === 'private'} onChange={() => { setVisibility('private'); }} />非公開で入った（非掲載・未掲載・下書きも）</label>
        <label className="td-seen"><input type="radio" name="td-visibility" checked={visibility === 'public'} onChange={() => { setVisibility('public'); }} />公開されている</label></fieldset>
      {visibility === 'public' && <p className="td-public"><strong>公開されています。</strong>記録したあと、公開してよいかをすぐに担当の人へ確かめてください。</p>}
      <label className="td-ref">媒体の求人番号かURL<input value={mediaRef} disabled={noRef} onChange={event => { setMediaRef(event.target.value); }} /></label>
      <p className="td-hint">応募者やお客様の担当者の名前・電話番号・メールアドレスは書かないでください。</p>
      <label className="td-seen"><input type="checkbox" checked={noRef} onChange={event => { setNoRef(event.target.checked); if (event.target.checked) setMediaRef(''); }} />番号もURLも画面に出ていない</label>
      <div><button type="button" className="jc-button jc-primary" disabled={busy || visibility === '' || (!noRef && mediaRef.trim() === '')} onClick={() => { void send({ kind: 'posted', private: visibility === 'private', media_ref: mediaRef.trim() }, '入れたことを記録しました。'); }}>{busy ? '記録しています' : '入れたことを記録する'}</button>
        <button type="button" className="jc-button" disabled={busy} onClick={() => { setWriting(false); }}>やめる</button></div>
    </div> : <div className="td-posts-actions">
      <button type="button" className="jc-button" disabled={busy || !confirmed || blocked || started} onClick={() => { void send({ kind: 'started', seen: live.map(post => post.id) }, '入れ始めたことを記録しました。'); }}>入れ始める</button>
      <button type="button" className="jc-button" disabled={busy} onClick={() => { setWriting(true); setError(''); setNotice(''); }}>入れた</button>
      <span className="td-hint">{started ? `入れ始めています。${mediumName}に入れたら「入れた」を押してください。` : !confirmed ? '「入れ始める」は、案を確認したあとに押せます。' : blocked ? '上の記録を確かめて印を付けると、「入れ始める」を押せます。' : `${mediumName}の画面を開く前に「入れ始める」、入れたあとに「入れた」を押してください。`}</span>
    </div>}
    {error && <p role="alert" className="jc-error">{error}</p>}
    {notice && <p role="status" className="td-hint">{notice}</p>}
  </section>;
}
