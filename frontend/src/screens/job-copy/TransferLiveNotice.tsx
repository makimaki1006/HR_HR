// 転載先の媒体に、もう公開中の求人があるときの知らせ（D321）。案のいちばん上に出す。
import type { TransferLive } from '../../generated/TransferLive';

/** HubSpot で公開中の求人を見られる媒体（Rust の SEEN_MEDIA と同じ）。 */
const SEEN = ['airwork', 'rikurozi'];

export function LiveNotice({ medium, mediumName, live, unread }: { medium: string; mediumName: string; live: TransferLive | null; unread: boolean }) {
  if (medium === '') return null;
  if (!SEEN.includes(medium)) return <p className="td-hint">{mediumName}で公開中の求人は、ここでは見られません。媒体の画面で、同じ求人が無いか確かめてください。</p>;
  if (unread) return <p role="alert" className="jc-error">{mediumName}で公開中の求人を読めませんでした。二重に載せないよう、案は作れません。少し待ってから開き直してください。</p>;
  if (live === null) return null;
  return <div className="td-findings" role="note" aria-label="公開中の求人">
    <strong>{live.same ? 'もう公開中です。この媒体の案は作りません。' : 'この媒体に公開中の求人があります。同じ求人でないか確かめてください。'}</strong>
    <ul>{live.jobs.map(job => <li key={job.listing_id}>
      <a href={`/app/job-copy?listing=${encodeURIComponent(job.listing_id)}`} target="_blank" rel="noreferrer">{job.title || '求人名なし'}</a>（{job.place || '勤務地なし'}）
    </li>)}</ul>
  </div>;
}
