// 転載先の媒体に、もう公開中の求人があるときの知らせ（D321）。案のいちばん上に出す。
import type { TransferLive } from '../../generated/TransferLive';

/** HubSpot で公開中の求人を見られる媒体（Rust の SEEN_MEDIA と同じ）。 */
const SEEN = ['airwork', 'rikurozi'];

export function LiveNotice({ medium, mediumName, live, unread, companyUnread }: { medium: string; mediumName: string; live: TransferLive | null; unread: boolean; companyUnread: boolean }) {
  if (medium === '') return null;
  if (!SEEN.includes(medium)) return <p className="td-hint">{mediumName}で公開中の求人は、ここでは見られません。媒体の画面で、同じ求人が無いか確かめてください。</p>;
  if (unread) return <p role="alert" className="jc-error">{mediumName}で公開中の求人を読めませんでした。二重に載せないよう、案は作れません。少し待ってから開き直してください。</p>;
  const company = companyUnread && live?.same !== true && <p className="td-hint">同じ会社のほかの取引の求人は見られませんでした（会社が付いていないか、読めませんでした）。{mediumName}の画面でも、同じ求人が無いか確かめてください。</p>;
  if (live === null) return <>{company}</>;
  return <><div className="td-findings" role="note" aria-label="公開中の求人">
    <strong>{live.same ? 'もう公開中です。この媒体の案は作りません。' : 'この媒体に公開中の求人があります。同じ求人でないか確かめてください。'}</strong>
    <ul>{live.jobs.map(job => <li key={job.listing_id}>
      <a href={`/app/job-copy?listing=${encodeURIComponent(job.listing_id)}`} target="_blank" rel="noreferrer">{job.title || '求人名なし'}</a>（{job.place || '勤務地なし'}）
      {job.other_deal && <small>同じ会社の別の取引の求人{job.matched && '。求人名と勤務地が同じです'}</small>}
    </li>)}</ul>
    {live.more > 0 && <p>ほか {String(live.more)}件</p>}
  </div>{company}</>;
}
