import { useEffect, useState } from 'react';
import { apiGet } from '../../api/client';
import type { LinkCheckAnswer } from '../../generated/LinkCheckAnswer';
import type { LinkCheckDetail } from '../../generated/LinkCheckDetail';
import type { LinkCheckRow } from '../../generated/LinkCheckRow';
import { backoff, runWhenDue } from '../../shared/preparingRetry';
import { ownerParams } from './OwnerTodo';
import { formatCount, formatDateJst } from './format';
import { useJobCopySearch } from './navigation';
import { OutLink } from './Pressable';
import { demoLinkCheck } from './demoLinkCheck';

const PAGE = 30;
const FAILED = '昨夜の紐付けを読めませんでした';
const count = (n: number) => formatCount(n, '件');

/** 「未連携のMTG」の上に出す「昨夜の紐付け」。1 行だけを出し、押すと残った漏れの一覧が開く。 */
export function LinkCheckLine({ reload }: { reload: number }) {
  const search = useJobCopySearch(); const query = ownerParams(search);
  const demo = new URLSearchParams(search).get('demo') === '1';
  const [loaded, setLoaded] = useState<{ query: string; data: LinkCheckAnswer | null } | null>(demo ? { query, data: demoLinkCheck } : null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (demo) return;
    const ctl = new AbortController(); const wait = backoff(2000);
    const load = async () => {
      const r = await apiGet<LinkCheckAnswer>(`/api/job-copy/link-check?${query}`, { signal: ctl.signal, timeoutMs: 60_000 });
      if (ctl.signal.aborted) return;
      setLoaded({ query, data: r.ok ? r.data : null });
      if (r.ok && r.data.detail?.owner_status === 'preparing') runWhenDue(ctl.signal, wait(), () => { void load(); });
    };
    void load(); return () => { ctl.abort(); };
  }, [query, reload, demo]);
  if (!loaded) return null;
  if (!loaded.data?.detail) return <p className="lc-line" role="status">{loaded.data?.line ?? FAILED}</p>;
  const { line, detail, hubspot_portal_id: portal } = loaded.data;
  // 担当者を切り替えた直後は、前の人の一覧を出したままにしない。
  const waiting = loaded.query !== query || detail.owner_status === 'preparing';
  return <section className="lc" aria-label="昨夜の紐付け">
    <button type="button" className="lc-line lc-toggle" aria-expanded={open} aria-controls="link-check-detail" onClick={() => { setOpen(o => !o); }}><span>{line}</span> <span className="jc-open">{open ? '閉じる ▴' : '一覧を見る ▾'}</span></button>
    {open && <div id="link-check-detail" className="lc-detail">
      {waiting ? <p role="status">担当の分を準備しています…</p>
        : detail.owner_status === 'failed' ? <p role="alert">担当者を読み込めませんでした。再読み込みしてください。</p>
          : <Detail key={query} detail={detail} portal={portal} />}
    </div>}
  </section>;
}

function Detail({ detail, portal }: { detail: LinkCheckDetail; portal: string }) {
  const [shown, setShown] = useState(PAGE);
  const rest = detail.rows.length - shown;
  return <>
    <p className="um-sub">{detail.everyone ? '全員' : '選んだ担当'}の分：直せる漏れ {count(detail.fixable)}・理由つきの残り {count(detail.remaining)}（{formatDateJst(detail.from)}〜{formatDateJst(detail.to)} の連絡）</p>
    <h2>直せる漏れ</h2>
    {detail.rows.length === 0 ? <p className="um-sub">直せる漏れはありません。</p>
      : <div className="lc-scroll"><table className="lc-table" aria-label="直せる漏れ"><thead><tr><th>日付</th><th>担当</th><th>種類</th><th>理由</th><th>候補の取引</th><th className="lc-num">件数</th></tr></thead>
        <tbody>{detail.rows.slice(0, shown).map((row, i) => <tr key={i}><td>{formatDateJst(row.date)}</td><td>{row.owner}</td><td>{row.kind}</td><td>{row.reason}</td><td><Deals row={row} portal={portal} /></td><td className="lc-num">{formatCount(row.count)}</td></tr>)}</tbody></table></div>}
    {rest > 0 && <button type="button" className="jc-button" onClick={() => { setShown(n => n + PAGE); }}>もっと見る（残り{formatCount(rest)}行）</button>}
    <div className="lc-counts">
      {detail.reasons.length > 0 && <div><h2>理由ごとの件数</h2><table className="lc-table" aria-label="理由ごとの件数"><thead><tr><th>区分</th><th>理由</th><th className="lc-num">件数</th></tr></thead>
        <tbody>{detail.reasons.map(r => <tr key={`${r.group}/${r.reason}`}><td>{r.group}</td><td>{r.reason}</td><td className="lc-num">{formatCount(r.count)}</td></tr>)}</tbody></table></div>}
      {detail.owners.length > 0 && <div><h2>担当ごとの件数</h2><table className="lc-table" aria-label="担当ごとの件数"><thead><tr><th>担当</th><th className="lc-num">直せる漏れ</th><th className="lc-num">理由つきの残り</th></tr></thead>
        <tbody>{detail.owners.map((o, i) => <tr key={i}><td>{o.owner}</td><td className="lc-num">{formatCount(o.fixable)}</td><td className="lc-num">{formatCount(o.remaining)}</td></tr>)}</tbody></table></div>}
    </div>
    {!!detail.excluded_in_contract && <p className="um-sub">このほかに、契約の期間内の連絡で、取引が今は稼働中でないものが全員で {count(detail.excluded_in_contract)}あります。</p>}
  </>;
}

function Deals({ row, portal }: { row: LinkCheckRow; portal: string }) {
  if (row.deals.length === 0) return <>候補なし</>;
  return <span className="lc-deals">{row.deals.map(d => <OutLink key={d.id} href={`https://app.hubspot.com/contacts/${portal}/record/0-3/${d.id}`} label={d.name || d.id} name={`${d.name || d.id}をHubSpotで開く`} />)}{row.other_deals > 0 && <span className="um-sub">ほか{count(row.other_deals)}</span>}</span>;
}
