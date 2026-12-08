import { ownerParams } from './OwnerTodo';
import { usePreparingRetry } from '../../shared/preparingRetry';
import { useJobCopySearch } from './navigation';
import { ListingPreparationNotice } from './ListingPreparationNotice';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { apiGet, AuthRequiredError } from '../../api/client';
import { loadApplicationDates, RETRY_APPLICANTS_EVENT } from './listingApplicationDates';
import type { LoadedApplications } from './listingApplicationDates';
import { loadCompanies, loadVersions, prefetchNeighbors } from './listingDetailCache';
import type { JobCopyRecord } from './data';
import { emptyListingPage, isDealWithoutListings, listingRecord, mediaLabel, publicationLabel, draftStateLabel } from './hubspotListings';
import type { HubSpotListingPage, HubSpotListing, DealSelection } from './hubspotListings';
import { formatDateTimeJst } from './format';
import { isHubSpotBusy, HUBSPOT_BUSY_MESSAGE } from './SnapshotErrorNotice';
import { AREA_MASTER } from './areaMaster';
import { StatusFilter } from './StatusSwitch';
import { STATUS_LABEL, STATUS_PUBLICATION, countsFromServer, useStatusFilter } from './statusFilter';
import { useCompanyScope } from './companyScope';

export function HubSpotListingsPanel({ onOpen, onVisibleRows, active = true, onLoading, onFailure, initialListingId, resolvedListingId, onShowDeal, onApplicationsLoaded, onApplicationDates, revision = 0, scopeDeal, autoLoad = true }: { onOpen: (job: JobCopyRecord) => void; onVisibleRows?: (rows: HubSpotListing[]) => void; active?: boolean; onLoading?: () => void; onFailure?: (message: string) => void; initialListingId?: string | undefined; resolvedListingId?: string | undefined; onShowDeal?: (deal: DealSelection) => void; onApplicationsLoaded?: (id: string, count: number) => void; /** 応募日ごとの件数が読めたとき（null は読めなかった）。 */ onApplicationDates?: (id: string, loaded: LoadedApplications | null) => void; revision?: number; /** 案件の求人だけを出す。指定すると案件の選択は出さない。 */ scopeDeal?: { id: string; name: string } | undefined; /** false の間は一覧を読まず、隠しておく（求人を探すを押すまで） */ autoLoad?: boolean }) {
  const ownerQuery = ownerParams(useJobCopySearch()) || 'owner=me';
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [prefecture, setPrefecture] = useState('');
  const [title, setTitle] = useState('');
  const [media, setMedia] = useState('');
  const [dealPick, setDeal] = useState('');
  const [dealPickName, setDealName] = useState('');
  const companyScope = useCompanyScope();
  // 今の案件を開いているときは、本文と同じく顧客の全部の案件の求人にそろえる。
  const wide = scopeDeal && companyScope?.dealId === scopeDeal.id && companyScope.dealIds.length > 0 ? companyScope : null;
  const deal = wide ? wide.dealIds.join(',') : scopeDeal?.id ?? dealPick;
  const dealName = scopeDeal ? scopeDeal.name || '案件' : dealPickName;
  const [dealSearch, setDealSearch] = useState('');
  const [nameSearch, setNameSearch] = useState('');
  const [status, setStatusKey] = useStatusFilter();
  const publication = STATUS_PUBLICATION[status];
  const [draftStatus, setDraftStatus] = useState('');
  const [sort, setSort] = useState('title');
  const [titles, setTitles] = useState<string[]>([]);
  const [page, setPage] = useState<HubSpotListingPage | null>(null);
  const pageRef = useRef(page);
  const loadedRecord = useRef<JobCopyRecord | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [selected, setSelected] = useState('');
  const listRequest = useRef<AbortController | null>(null);
  const detailRequest = useRef<AbortController | null>(null);
  const countRequest = useRef<{ key: string; controller: AbortController } | null>(null);
  const datesRequest = useRef<AbortController | null>(null);
  useEffect(() => () => { countRequest.current?.controller.abort(); datesRequest.current?.abort(); }, []);
  const message = (error: Error) => error instanceof AuthRequiredError ? 'Googleでログインしてから再取得してください。' : isHubSpotBusy(error) ? HUBSPOT_BUSY_MESSAGE : '求人を読み込めませんでした。時間を置いて再取得してください。';
  const load = useCallback(async (offset = 0) => {
    listRequest.current?.abort(); const controller = new AbortController(); listRequest.current = controller;
    setBusy(true); setError('');
    const query = new URLSearchParams({ ...Object.fromEntries(new URLSearchParams(ownerQuery)), offset: String(offset), sort: sort === 'applications' ? 'title' : sort });
    if (prefecture) query.set('prefecture', prefecture);
    if (title) query.set('title', title);
    if (media) query.set('media', media);
    if (deal) query.set('deal', deal);
    if (dealSearch) query.set('deal_search', dealSearch);
    if (nameSearch.trim()) query.set('q', nameSearch.trim().slice(0, 100));
    if (publication) query.set('publication', publication);
    if (draftStatus) query.set('draft_status', draftStatus);
    const result = await apiGet<HubSpotListingPage>(`/api/job-copy/listings?${query.toString()}`, { signal: controller.signal, timeoutMs: 120_000 });
    if (controller.signal.aborted) return;
    if (result.ok) { pageRef.current = result.data; setPage(result.data); if (result.data.titles.length) setTitles(result.data.titles); } else if (deal && deal !== 'none' && isDealWithoutListings(result.error)) { const empty = emptyListingPage(); pageRef.current = empty; setPage(empty); } else setError(message(result.error));
    setBusy(false);
  }, [prefecture, title, media, sort, deal, dealSearch, nameSearch, publication, draftStatus, ownerQuery]);
  useEffect(() => {
    if (!active) { listRequest.current?.abort(); detailRequest.current?.abort(); countRequest.current?.controller.abort(); return; }
    if (!autoLoad) { listRequest.current?.abort(); return; }
    const timer = window.setTimeout(() => { void load(); }, dealSearch || nameSearch ? 250 : 0);
    return () => { window.clearTimeout(timer); listRequest.current?.abort(); };
  }, [active, autoLoad, load, dealSearch, nameSearch, revision]);
  usePreparingRetry(active && autoLoad && (page?.status === 'preparing' || !!page?.refreshing) && !error, 5_000, page, () => { if (page && !busy) void load(page.offset); }, load);
  const orderRef = useRef<string[]>([]);
  const opened = useRef('');
  const restored = useRef('');
  // 「もう一度読み込む」: 開いている求人の応募だけを読み直す（本文は読み直さない）。
  useEffect(() => {
    const retry = (event: Event) => {
      const id = (event as CustomEvent<string>).detail;
      if (id !== opened.current) return;
      datesRequest.current?.abort(); const dates = new AbortController(); datesRequest.current = dates;
      void loadApplicationDates(id, dates.signal).then(loaded => { if (!dates.signal.aborted) onApplicationDates?.(id, loaded); });
    };
    window.addEventListener(RETRY_APPLICANTS_EVENT, retry);
    return () => { window.removeEventListener(RETRY_APPLICANTS_EVENT, retry); };
  }, [onApplicationDates]);
  const openId = useCallback(async (id: string, listedRow?: HubSpotListing) => {
    opened.current = id; loadedRecord.current = null;
    countRequest.current?.controller.abort(); countRequest.current = null;
    detailRequest.current?.abort(); const controller = new AbortController(); detailRequest.current = controller;
    setSelected(id); setError(''); onLoading?.();
    const result = await loadVersions(id, { signal: controller.signal });
    if (controller.signal.aborted) return;
    if (result.ok) {
      const record = listingRecord(result.data, listedRow ?? pageRef.current?.listings.find(row => row.id === id));
      loadedRecord.current = record; onOpen(record);
      // 応募日ごとの件数は別に読む（本文を待たせない）。0件の求人も、0件として届く。
      datesRequest.current?.abort(); const dates = new AbortController(); datesRequest.current = dates;
      void loadApplicationDates(id, dates.signal).then(loaded => { if (!dates.signal.aborted) onApplicationDates?.(id, loaded); });
      // 表示が済んだあとで、前後の求人を裏で読んでおく。
      prefetchNeighbors(orderRef.current, id);
    }
    else { const text = message(result.error); setError(text); onFailure?.(text); }
  }, [onOpen, onLoading, onFailure, onApplicationDates]);
  useEffect(() => {
    const record = loadedRecord.current;
    if (!active || page?.status !== 'ready' || !record?.hubspotId || record.hubspotId !== opened.current || record.listingApplicationCount != null) return;
    const id = record.hubspotId;
    const row = page.listings.find(item => item.id === id);
    if (row?.application_count != null) {
      loadedRecord.current = { ...record, listingApplicationCount: row.application_count };
      onApplicationsLoaded?.(id, row.application_count);
      return;
    }
    // The opened job may be outside the current page or filters. Only re-read
    // the acquired count, once per job/index; retain the selected body and popup.
    const key = JSON.stringify([id, page.index_built_at]);
    if (countRequest.current?.key === key && !countRequest.current.controller.signal.aborted) return;
    countRequest.current?.controller.abort();
    const controller = new AbortController(); countRequest.current = { key, controller };
    void apiGet<{ listing_id: string; application_count: number | null }>(`/api/job-copy/listings/${encodeURIComponent(id)}/applications`, { signal: controller.signal, timeoutMs: 30_000 }).then(result => {
      const current = loadedRecord.current;
      if (controller.signal.aborted || opened.current !== id || current?.hubspotId !== id || current.listingApplicationCount != null) return;
      if (result.ok && result.data.listing_id === id && result.data.application_count != null) {
        loadedRecord.current = { ...current, listingApplicationCount: result.data.application_count };
        onApplicationsLoaded?.(id, result.data.application_count);
      }
    });
  }, [active, page, onApplicationsLoaded]);
  useEffect(() => {
    if (!active) return;
    if (!initialListingId) { restored.current = ''; return; }
    if (!/^\d{1,20}$/.test(initialListingId) || restored.current === initialListingId) return;
    restored.current = initialListingId;
    if (resolvedListingId !== initialListingId && opened.current !== initialListingId) void openId(initialListingId);
  }, [active, initialListingId, resolvedListingId, openId]);
  useEffect(() => {
    const cancel = () => { detailRequest.current?.abort(); if (!loadedRecord.current) { opened.current = ''; restored.current = ''; } };
    window.addEventListener('popstate', cancel);
    return () => { window.removeEventListener('popstate', cancel); };
  }, []);
  const conditions = [deal ? dealName : '', prefecture, title === 'unknown' ? '職種不明' : title, media === 'hrh' ? 'HRハッカー' : media === 'airwork' ? 'AirWork' : media === 'reclogi' ? 'リクロジ' : '', draftStatus ? draftStatus === 'none' ? '案なし・確認状態は不明' : ({ pending: '確認待ち', adopted: '採用', rejected: '見送り' } as Record<string, string>)[draftStatus] ?? '不明' : ''].filter(Boolean).join(' ／ ') || 'すべての求人';
  const rows = useMemo(() => sort === 'applications' ? [...(page?.listings ?? [])].sort((a, b) => (b.application_count ?? -1) - (a.application_count ?? -1)) : page?.listings ?? [], [page, sort]);
  useEffect(() => { orderRef.current = rows.map(item => item.id); }, [rows]);
  // 一覧に出ている求人の会社名をまとめて読んでおく。求人を開いたとき会社名がすぐ出る。
  useEffect(() => { if (active && page?.status === 'ready' && rows.length) void loadCompanies(rows.map(item => item.id)); }, [active, page?.status, rows]);
  useEffect(() => { if (active) onVisibleRows?.(rows); }, [active, rows, onVisibleRows]);
  return <section className="jc-listings-panel" aria-labelledby="hubspot-listings-heading" hidden={!active || !autoLoad}>
    <div className="jc-hubspot-list-heading"><h2 id="hubspot-listings-heading">{wide ? 'この顧客の求人' : scopeDeal ? 'この案件の求人' : 'HubSpot の求人'}</h2><span>{page?.status === 'ready' ? `${page.total.toLocaleString('ja-JP')}件` : page?.status === 'preparing' ? '準備中' : '不明'}</span><button type="button" className="jc-button jc-reload" disabled={busy} onClick={() => { void load(); }}>求人を読み込む</button></div>
    <label className="jc-listing-q">求人名で探す<input id="jc-listing-q" type="search" value={nameSearch} maxLength={100} onChange={event => { setNameSearch(event.target.value); }} placeholder="求人名の一部" /></label>
    {scopeDeal
      ? <p className="jc-status-counts" aria-label="掲載状況の件数">{(() => { const c = countsFromServer(page?.publication_counts); return c ? `表示中：${STATUS_LABEL[status]} ／ 掲載中 ${String(c.live)} ・ 掲載終了 ${String(c.ended)} ・ すべて ${String(c.all)}（絞り込みは本文の表で切り替え）` : `表示中：${STATUS_LABEL[status]}`; })()}</p>
      : <StatusFilter status={status} counts={countsFromServer(page?.publication_counts)} onChange={next => { setStatusKey(next); }} />}
    <details className="jc-hubspot-filter-details" open={filtersOpen} onToggle={event => { setFiltersOpen(event.currentTarget.open); }}><summary>絞り込み・並び順</summary><div className="jc-hubspot-filters">
      {!scopeDeal && <>
      <label>案件名を検索<input value={dealSearch} onChange={event => { setDealSearch(event.target.value); }} placeholder="案件名の一部" /></label>
      <label>案件<select aria-label="案件" value={deal} onChange={event => { const id = event.target.value; setDeal(id); setDealName(id === 'none' ? '案件なし' : page?.deals?.find(row => row.id === id)?.name ?? '案件名なし'); }}><option value="">すべての案件</option><option value="none">案件なし{page?.no_deal_count === undefined ? '' : `（${String(page.no_deal_count)}件）`}</option>{deal && deal !== 'none' && !page?.deals?.some(row => row.id === deal) && <option value={deal}>{dealName}</option>}{page?.deals?.map(row => <option key={row.id} value={row.id}>{row.name ?? '案件名なし'}（{row.count}件）</option>)}</select></label>
      {dealSearch && <p>候補は案件名順で最大30件です。見つからない場合は案件名を長く入力してください。</p>}
      </>}
      <label>都道府県<select aria-label="都道府県" value={prefecture} onChange={event => { setPrefecture(event.target.value); }}><option value="">すべて</option>{AREA_MASTER.map(([pref]) => <option key={pref} value={pref}>{pref}</option>)}</select></label>
      <label>職種の分類<select aria-label="職種の分類" value={title} onChange={event => { setTitle(event.target.value); }}><option value="">すべて</option><option value="unknown">不明</option>{titles.map(item => <option key={item} value={item}>{item}</option>)}</select></label>
      <label>媒体<select aria-label="媒体" value={media} onChange={event => { setMedia(event.target.value); }}><option value="">すべて</option><option value="hrh">HRハッカー</option><option value="airwork">AirWork</option><option value="reclogi">リクロジ</option></select></label>
      <label>案の確認状態<select aria-label="案の確認状態で絞り込む" value={draftStatus} onChange={event => { setDraftStatus(event.target.value); }}><option value="">すべて</option><option value="pending">確認待ち</option><option value="adopted">採用</option><option value="rejected">見送り</option><option value="none">案なし・確認状態は不明</option></select></label>
      <label>並び順<select aria-label="並び順" value={sort} onChange={event => { setSort(event.target.value); }}><option value="title">求人名順</option><option value="media">媒体順</option><option value="applications">表示中の応募が多い順</option></select></label>
    </div><button type="button" className="jc-button" onClick={() => { setFiltersOpen(false); }}>条件を畳む</button></details>
    {conditions !== 'すべての求人' && <p className="jc-filter-summary" title={conditions} aria-label="選択中の条件">{conditions}</p>}
    {deal && !scopeDeal && onShowDeal && <div className="jc-list-actions"><button type="button" className="jc-button" onClick={() => { onShowDeal({ id: deal, name: dealName, prefecture, title, media, ...(draftStatus ? { draftStatus } : {}) }); }}>この案件の求人</button></div>}
    {busy && !page && <p role="status">求人の一覧を読み込んでいます…</p>}{error && <p role="alert">{error}</p>}
    {page?.status === 'preparing' && <ListingPreparationNotice progress={page.progress} />}
    {page?.status === 'ready' && <>
      {page.refreshing && <p role="status">{formatDateTimeJst(page.index_built_at, '日時不明')}時点の一覧を表示しています。最新の一覧を読み込み中です</p>}
      {page.refresh_failed && <p role="status">一覧を更新できませんでした。表示している時点の一覧を利用しています。</p>}
      <div className="jc-list-scroll" aria-label="HubSpotの求人一覧">{rows.map(row => <button type="button" className="jc-job jc-hubspot-job" key={row.id} aria-pressed={row.id === selected} aria-label={`${row.title ?? '求人'}の本文を見る`} onClick={() => { void openId(row.id, row); }}>
        <strong>{row.title ?? '求人名なし'}</strong><span className="jc-job-company"><span className="jc-publication">{publicationLabel(row.publication_status)}</span>{row.draft_status && <span>案：{draftStateLabel(row.draft_status)}</span>}</span>
        <span className="jc-job-location" title={`${row.prefecture ?? '不明'}${row.municipality ?? ''} · ${mediaLabel(row.media)} · ${row.category ?? '職種不明'}`}>{row.prefecture ?? '不明'}{row.municipality ?? ''} · {mediaLabel(row.media)} · {row.category ?? '職種不明'}</span>
        <span className="jc-job-bottom"><small title="同じ人がもう一度応募した分も含む件数です。求人を開くと、同じ人の2件目以降を除いた件数を出します。">応募の記録 {row.application_count === null ? '不明' : `${String(row.application_count)}件`}</small></span>
        <span className="jc-visually-hidden">媒体の一覧で最後に確認した日：{formatDateTimeJst(row.last_csv_detected_at, '不明')}</span>
      </button>)}{!rows.length && <p>条件に合う求人はありません。</p>}</div>
      <div className="jc-list-pagination"><span>{page.total ? `${(page.offset + 1).toLocaleString('ja-JP')}〜${(page.offset + rows.length).toLocaleString('ja-JP')}件を表示` : '条件に合う求人はありません'}<span className="jc-index-date"> ・ {formatDateTimeJst(page.index_built_at, '日時不明')}時点の求人・応募数</span></span>{page.offset > 0 && <button className="jc-button" disabled={busy} onClick={() => { void load(Math.max(0, page.offset - 50)); }}>前の求人</button>}{page.next_offset !== null && <button type="button" className="jc-button" disabled={busy} onClick={() => { void load(page.next_offset ?? 0); }}>次の求人</button>}</div>
    </>}
  </section>;
}
