import { RecentChangesList, recentChangesRule, useRecentChanges } from './RecentChangesCard';
import { InfoTip } from './InfoTip';
import type { ChangedDeal } from './RecentChangesCard';
import { updateJobCopyQuery, useJobCopySearch } from './navigation';
import { ListingPreparationNotice } from './ListingPreparationNotice';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { useReportPolling } from './useReportPolling';
import { apiGet, AuthRequiredError } from '../../api/client';
import { isHubSpotBusy, HUBSPOT_BUSY_MESSAGE } from './SnapshotErrorNotice';
import { formatDateTimeJst, formatDateJst } from './format';
import { appsChange, customerName, dealCountLabel, filterCustomers, listingCountLabel, mediaName, mediaWeekText, sortCustomers, yen } from './homeModel';
import type { CardKey, CustomerSort, HomeCard, HomeCustomer, HomeResponse } from './homeModel';
import './home.css';
import { useRevealOnMount } from './revealList';
import { CountLine, OwnerFilter, OwnerScopeBanner, OwnerTodo, PendingOwnerFilter, cardToneClass, ownerParams, ownerScope, ownerScopeTitle } from './OwnerTodo';
import { recheckSelfOwner, useSelfOwner } from './selfOwner';
import { CardOpenCue, CloseListButton } from './Pressable';
import { SortArrow } from './SharedTable';
import { UnlinkedMtgLine } from './UnlinkedMtg';

const failure = (error: Error) => error instanceof AuthRequiredError ? 'Googleでログインしてから再取得してください。' : isHubSpotBusy(error) ? HUBSPOT_BUSY_MESSAGE : '案件管理のホームを読み込めませんでした。時間を置いて再取得してください。';
// 色: 橙＝注意、灰＝0件。応募・課金のカードに急ぐもの（赤）は無い。
const cardTone: Record<CardKey, 'warn' | 'plain'> = { zero_stay: 'warn', to_zero: 'warn', less: 'plain', more: 'plain', flat: 'plain', costly: 'warn', stale: 'warn' };
/** ホームのカードに常に出す 2 枚。ほかは件数だけの 1 行に畳む。 */
const mainCardKeys: readonly CardKey[] = ['to_zero', 'costly'];
const customerColumns: [CustomerSort, string, boolean][] = [['name', '顧客名', false], ['deals', '契約中の案件 ／ 全案件', true], ['latest', '今の案件', false], ['live', '掲載中の求人 ／ 全求人', true], ['apps', '応募（前の 4 週 → 直近 4 週）', true], ['cost', '課金（直近 4 週）', true], ['cpa', '応募 1 件あたり', true]];

function CardList({ card, onOpenListing, onClose }: { card: HomeCard; onOpenListing: (id: string) => void; onClose: () => void }) {
  const reveal = useRevealOnMount();
  return <section ref={reveal} className="jh-list" aria-label={`${card.title}の一覧`}>
    <div className="jh-list-head"><h3>{card.title}（{card.count}件）</h3><CloseListButton label={`${card.title}の一覧`} onClick={onClose} /></div>
    {card.count === 0 ? <p>該当する求人はありません。</p> : <div className="jh-scroll"><table><thead><tr><th scope="col">求人</th><th scope="col">顧客</th><th scope="col">媒体</th><th scope="col" className="num">応募（前 → 直近）</th><th scope="col" className="num">課金（直近 4 週）</th><th scope="col">実績の最新の週</th></tr></thead><tbody>
      {card.listings.map(row => <tr key={row.id}><th scope="row"><button type="button" className="jc-go" onClick={() => { onOpenListing(row.id); }}>{row.title ?? '求人名なし'}</button></th><td>{row.company ?? '—'}</td><td className="jh-nowrap">{mediaName(row.media)}</td><td className="num">{appsChange(row.prev_apps, row.recent_apps)}</td><td className="num">{yen(row.recent_cost)}</td><td>{formatDateJst(row.latest_week_end, '実績なし')}</td></tr>)}
    </tbody></table></div>}
    {card.count > card.listings.length && <p className="jh-note">先頭の{card.listings.length}件だけを表示しています。</p>}
  </section>;
}

function saveHomeCache(cacheRef: { current: HomeResponse | null } | undefined, data: HomeResponse | null) {
  if (cacheRef) cacheRef.current = data;
}

/** 案件管理のホーム。気になる求人の件数と、顧客ごとの表。 */
export function JobCopyHome({ onOpenCompany, onOpenListing, onOpenDeal, cache }: { cache?: { current: HomeResponse | null }; onOpenCompany: (company: { id: string; name: string }) => void; onOpenListing: (id: string) => void; onOpenDeal: (deal: ChangedDeal) => void }) {
  const [data, setData] = useState<HomeResponse | null>(cache?.current ?? null);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);
  const search = useJobCopySearch();
  const ownerQuery = ownerParams(search);
  const [resolvedSelf, setResolvedSelf] = useState<{ from: string; to: string } | null>(null);
  const requestOwnerQuery = resolvedSelf?.to === ownerQuery ? resolvedSelf.from : ownerQuery;
  const open = new URLSearchParams(search).get('card');
  const setOpen = (key: CardKey | 'recent_changes' | null) => { updateJobCopyQuery({ card: key, todo_page: null }, 'push'); };
  const recent = useRecentChanges(0, data?.status === 'ready', data?.status === 'ready' && !!data.work);
  const [query, setQuery] = useState('');
  const [sort, setSort] = useState<CustomerSort>('default');
  const [descending, setDescending] = useState(true);
  const [onlyActive, setOnlyActive] = useState(true);
  const [showAll, setShowAll] = useState(false);
  const [loadedAt, setLoadedAt] = useState<string | null>(null);
  const self = useSelfOwner();
  useReportPolling(useCallback(async signal => {
    if (reload === 0 && cache?.current?.status === 'ready' && !cache.current.work && !requestOwnerQuery) return false;
    const result = await apiGet<HomeResponse>(`/api/job-copy/home${requestOwnerQuery ? `?${requestOwnerQuery}` : ''}`, { signal, timeoutMs: 120_000 });
    if (signal.aborted) return false;
    if (!result.ok || !(result.data.status === 'preparing' || Array.isArray((result.data as { home?: { cards?: unknown } }).home?.cards))) {
      setError(result.ok ? '案件管理のホームの形式を確認できませんでした。時間を置いて再取得してください。' : failure(result.error));
      return false;
    }
    saveHomeCache(cache, result.data);
    setData(result.data); setError(''); setLoadedAt(new Date().toISOString());
    const work = result.data.status === 'ready' ? result.data.work : undefined;
    // 担当者の情報が揃ったら、本人の判定がまだならすぐ確かめ直す（デプロイ直後の作り直しを待っていた分）。
    if (work?.status === 'ready') recheckSelfOwner();
    if (work?.status === 'ready' && !work.notice && [null, 'me'].includes(new URLSearchParams(requestOwnerQuery).get('owner'))) {
      const to = new URLSearchParams({ owner_field: work.owner_field, owner: work.owner }).toString();
      setResolvedSelf({ from: requestOwnerQuery, to });
      updateJobCopyQuery({ owner: work.owner, owner_field: work.owner_field }, 'replace');
    }
    return result.data.status === 'preparing' || work?.status === 'preparing' || (work?.status === 'ready' && (work.todos_status === 'preparing' || (work.todos_status !== 'failed' && !!work.refreshing)));
  }, [reload, cache, requestOwnerQuery]));
  useEffect(() => {
    const refresh = () => { saveHomeCache(cache, null); setReload(n => n + 1); };
    window.addEventListener('job-copy-plan-saved', refresh);
    return () => { window.removeEventListener('job-copy-plan-saved', refresh); };
  }, [cache]);
  const customers = useMemo<HomeCustomer[]>(() => data?.status === 'ready' ? sortCustomers(filterCustomers(data.home.customers, query, onlyActive && query.trim() === ''), sort, descending) : [], [data, query, onlyActive, sort, descending]);
  const activeCount = data?.status === 'ready' ? data.home.customers.filter(customer => customer.active_deals > 0).length : 0;
  const ready = data?.status === 'ready' ? data : null;
  const work = ready?.work?.status === 'ready' ? ready.work : null;
  // 「自分」で開いた応答は本人の担当分。本人の判定（selfOwner）が届く前から見出しを「あなたの担当分」にそろえる。
  const knownSelf = self ?? (work && resolvedSelf && new URLSearchParams(resolvedSelf.to).get('owner') === work.owner ? work.owner : self);
  // 古いキャッシュや応答に残るカード、今の画面が知らないカードは表示しない。
  const cards = ready?.home.cards.filter(item => Object.hasOwn(cardTone, item.key)) ?? [];
  const card = cards.find(item => item.key === open);
  const mainCards = cards.filter(item => mainCardKeys.includes(item.key));
  const otherCards = cards.filter(item => !mainCardKeys.includes(item.key));
  // 前の集計が届いていれば、作り直し中・作り直しの失敗の間もその件数（0 件を含む）を出す。集計の時点は一覧を開くと出る。
  const recentCount = recent.data.status === 'ready'
    ? recent.data.report.count
    : recent.data.status === 'preparing' ? '集計中' : '取得できませんでした';
  const reveal = useRevealOnMount();
  const tableShown = showAll || query.trim() !== '';
  return <main className="jc-detail jh-home" id="job-details" tabIndex={-1}>
    <header className="jh-head"><h1>サマリー{work && <span className="jh-head-owner"> — {ownerScopeTitle(ownerScope(work, knownSelf))}</span>}</h1>
      {/* この画面が取りに行った時刻を小さく出し、押すと読み直す（データ自体の時点は各段の説明に出す） */}
      <button type="button" className="jh-refresh" aria-label={loadedAt ? `${formatDateTimeJst(loadedAt).slice(-5)} に読み込み。読み込み直す` : '読み込み直す'} title="読み込み直す" onClick={() => { setReload(value => value + 1); }}>{loadedAt ? `${formatDateTimeJst(loadedAt).slice(-5)} に読み込み` : '読み込み直す'} <span aria-hidden="true">⟳</span></button></header>
    {work && <OwnerScopeBanner work={work} />}
    {data && !work && <PendingOwnerFilter />}
    {error && <p role="alert">{error}</p>}
    {!data && !error && <p role="status">サマリーを読み込んでいます…</p>}
    {data?.status === 'preparing' && <ListingPreparationNotice progress={data.progress} />}
    {data?.status === 'ready' && data.work?.status === 'preparing' && <section className="jh-todo"><h2>やること</h2><p role="status">担当者とやることを集計しています…</p></section>}
    {data?.status === 'ready' && data.work?.status === 'failed' && <p role="alert">担当者とやることの情報を読み込めませんでした。再読み込みしてください。</p>}
    {ready && <>
      {work && <><OwnerFilter work={work} /><div className="jh-panel jh-todo-panel"><OwnerTodo work={work} onOpenCompany={onOpenCompany} onOpenDeal={onOpenDeal} onShowList={() => { setReload(value => value + 1); }} /><UnlinkedMtgLine /></div></>}
      <section aria-labelledby="jh-look" className="jh-panel"><div className="jh-section-head"><h2 id="jh-look">気になる求人</h2><InfoTip className="jc-infotip-aside" iconFirst label="数え方を見る"><p>応募・課金のカードは掲載中の求人だけを数えています。応募・課金は媒体の週ごとの実績で、実績のない求人は増減に入りません。直近4週とその前の4週を比べ、{ready.rules.trend_min_diff}件以上、または{ready.rules.trend_min_percent}%以上の差を増減として数えます。応募がゼロのまま・ゼロになった求人は分けて表示します。</p><p>求人の一覧を読み込んだ時刻：{formatDateTimeJst(ready.index_built_at, '日時不明')}。媒体の実績はこの時刻ではなく、週ごとに届いた分までです。</p><ul>{cards.map(item => <li key={item.key}>{item.title}：{item.rule}</li>)}<li>直近7日に変更：{recentChangesRule}</li></ul><p>色の意味：橙は注意、灰は0件です。</p></InfoTip></div>
        <p className="jh-note jh-media-note">掲載中の求人の応募・課金を、媒体（HRハッカー（Indeed）・AirWork）の週ごとの実績で数えています。<strong className="jh-media-weeks">媒体の実績：{ready.home.media_weeks?.length ? ready.home.media_weeks.map((week, index) => <span key={week.label} className="jh-media-week">{index > 0 && <span className="jh-media-sep"> ／ </span>}{mediaWeekText(week, day => formatDateJst(day).slice(5))}{index === (ready.home.media_weeks?.length ?? 0) - 1 && '。'}</span>) : '読めていません。'}</strong>増減は並べて見るためのもので、原因とは限りません。</p>
        <div className="jh-cards">{mainCards.map(item => <button type="button" key={item.key} className={`jh-card ${cardToneClass(item.count, cardTone[item.key])}`} aria-pressed={open === item.key} onClick={() => { setOpen(open === item.key ? null : item.key); }}>
          <strong className="jh-count">{item.count}<small>件</small></strong>
          <span className="jh-card-title">{item.title}</span>
          {item.count > 0 && <CardOpenCue open={open === item.key} />}
        </button>)}</div>
        <CountLine label="ほかの見るもの" items={[...otherCards.map(item => ({ key: item.key, label: item.title, count: item.count })), { key: 'recent_changes', label: '直近7日に変更', count: recentCount }]} openKey={open} onToggle={key => { setOpen(open === key ? null : key as CardKey | 'recent_changes'); }} />
        {open === 'recent_changes' && <div key="recent_changes" ref={reveal} className="jh-reveal"><div className="jh-list-head jh-reveal-head"><CloseListButton label="直近7日に変更の一覧" onClick={() => { setOpen(null); }} /></div><RecentChangesList data={recent.data} error={recent.error} onOpenDeal={onOpenDeal} onOpenListing={onOpenListing} /></div>}
        {card && <CardList key={card.key} card={card} onOpenListing={onOpenListing} onClose={() => { setOpen(null); }} />}
      </section>
      <section aria-labelledby="jh-customers" className="jh-customers"><div className="jh-customers-head"><h2 id="jh-customers">顧客</h2>
        <label>顧客名で探す<input type="search" value={query} onChange={event => { setQuery(event.target.value); }} placeholder="顧客名の一部" /></label>
        <button type="button" className="jc-open" aria-expanded={showAll} onClick={() => { setShowAll(value => !value); }}>{showAll ? '顧客の一覧を閉じる ▴' : '顧客の一覧を開く ▾'}</button></div>
        {!ready.companies_ok && <p role="status">顧客の情報を読み込めなかったため、表を出せません。時間を置いて再読み込みしてください。</p>}
        <p className="jh-note">掲載中の求人のHubSpot応募と媒体の課金を、集計基準日 {formatDateJst(ready.today)} までの28日間で数えます。{(ready.home.missing_date ?? 0) > 0 && <>日付不明の応募 {ready.home.missing_date}件は期間集計から除いています。</>}</p>
        {tableShown && <>
        <div className="jh-chips" role="group" aria-label="顧客の絞り込み"><button type="button" className="jh-chip" aria-pressed={onlyActive} onClick={() => { setOnlyActive(true); }}>契約中の案件がある顧客<span>{activeCount}</span></button><button type="button" className="jh-chip" aria-pressed={!onlyActive} onClick={() => { setOnlyActive(false); }}>すべて<span>{ready.home.customers.length}</span></button>
          <InfoTip className="jc-infotip-left" label="数え方"><p>納品管理のパイプラインの案件だけを数えています（計上・商談などのパイプラインは含めません）。「契約中」は、案件のステージが完了（契約終了・失注など）でないものです。求人が結び付いた案件だけを数えています。応募は顧客ごとに同じHubSpot応募を1件として数えます。{ready.home.live_without_company > 0 ? `納品管理の案件に結び付いていない掲載中の求人が ${String(ready.home.live_without_company)} 件あり、この表には入っていません。` : ''}</p></InfoTip></div>
        <div className="jh-scroll"><table className="jh-customer-table"><thead><tr>{customerColumns.map(([key, label, numeric]) => <th key={key} scope="col" className={numeric ? 'num' : ''} aria-sort={sort === key ? descending ? 'descending' : 'ascending' : 'none'}><button type="button" onClick={() => { if (sort === key) setDescending(!descending); else { setSort(key); setDescending(key !== 'name'); } }}>{label}<SortArrow active={sort === key} descending={descending} /></button></th>)}<th scope="col"><span className="jc-visually-hidden">開く</span></th></tr></thead><tbody>
          {customers.map(customer => <tr key={customer.company_id}><th scope="row"><button type="button" className="jc-go" onClick={() => { onOpenCompany({ id: customer.company_id, name: customerName(customer) }); }}>{customerName(customer)}</button></th><td className="num">{dealCountLabel(customer)}</td><td className="jh-latest">{customer.latest_deal ? <><span className="jh-latest-name">{customer.latest_deal.name ?? '案件名なし'}</span><small>{customer.latest_deal.stage_label ?? 'ステージ不明'}{!customer.latest_deal.active && <span className="jh-badge">終了</span>} ・ 作成 {formatDateJst(customer.latest_deal.created_at, '—')}</small></> : '—'}</td><td className="num">{listingCountLabel(customer)}</td><td className="num">{customer.recent_apps === null || customer.prev_apps === null ? '応募実績未取得' : appsChange(customer.prev_apps, customer.recent_apps)}{(customer.missing_date ?? 0) > 0 && <small>日付不明 {customer.missing_date}件を除く</small>}</td><td className="num">{customer.recent_cost === null ? '課金実績未取得' : yen(customer.recent_cost)}</td><td className="num">{customer.cost_per_app !== null ? yen(customer.cost_per_app) : customer.recent_cost === null ? '課金実績未取得' : customer.recent_apps === null ? '応募実績未取得' : '算出不可'}</td><td className="num"><button type="button" className="jc-button" aria-label={`${customerName(customer)}を開く`} onClick={() => { onOpenCompany({ id: customer.company_id, name: customerName(customer) }); }}>顧客を開く ›</button></td></tr>)}
          {!customers.length && <tr><td colSpan={8}>{query ? '条件に合う顧客はありません。' : onlyActive ? '契約中の案件がある顧客はありません。「すべて」に切り替えると終了した案件だけの顧客も表示します。' : '表示できる顧客がありません。'}</td></tr>}
        </tbody></table></div></>}
      </section>
    </>}
  </main>;
}
