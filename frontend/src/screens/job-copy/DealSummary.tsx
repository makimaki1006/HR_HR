import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { EChartsCoreOption } from 'echarts/core';
import { EChart } from '../../components/EChart';
import { DealReasonCharts } from './DealReasonCharts';
import { mediaLabel, publicationLabel } from './hubspotListings';
import type { DealSelection, HubSpotListing } from './hubspotListings';
import { companyRollup, dealCutoff, dealEvents, dealTotals, eventSourceOf, cumulativeSeries, listingNumbers, mediaCutoffs, occupationStatus, regionText, ROLLUP_RULES, shareOfDeal, shortYen, weeklySeries } from './dealSummaryModel';
import { dealGroup, loadDealData, readDealCompany } from './dealSummaryLoad';
import { DealNextTodo } from './NextTodo';
import { DealContract } from './DealContract';
import { DealFirstGoals } from './DealFirstGoals';
import { DealDrafts } from './DealDrafts';
import { DealCancel } from './DealCancel';
import { dealRecordsUrl } from '../flow/dealRecordsUrl';
import { OutLink } from './Pressable';
import { useConsultingTester } from '../../shell/consultingTester';
import { clearCompanyDealsCache, loadCompanyDeals } from './companyDeals';
import type { CompanyDeal } from './companyDeals';
import { StatusFilter } from './StatusSwitch';
import { WeeklyApplications } from './DealWeekly';
import { MediaPerformance } from './MediaPerformance';
import { dealViewPairs } from './weeklyBenchmark';
import { day as asDay, INTERACTION_LABEL, loadDealInteractions } from './dealInteractions';
import type { DealInteraction, DealInteractionData } from './dealInteractions';
import type { DealEvent } from './dealSummaryModel';
import { ContactLinks, useContactLinks } from './ContactLinks';
import { InfoTip } from './InfoTip';
import { formatDateJst } from './format';
import { setCompanyScope } from './companyScope';
import { useDealViewChoice } from './dealViewState';
import { countStatuses, matchesStatus, useStatusFilter } from './statusFilter';
import type { DealData } from './dealSummaryLoad';
import type { WorkspaceResponse } from '../../generated/WorkspaceResponse';
import { formatDay, formatYen, jstDate, todayJst } from './timelineModel';
import type { BillingEntry } from './timelineModel';
import './ab-comparison.css';
import './deal-summary.css';
import { TranscriptFold } from './TranscriptFold';

export type SummarySource = { status: 'loading'; /** 読み込み中に出す文（無ければ「○○のまとめを読み込んでいます…」） */ message?: string } | { status: 'error'; message: string } | { status: 'ready'; datas: DealData[]; notes?: string[] };
type Source = SummarySource;
export type Billing = Readonly<Record<string, readonly BillingEntry[]>>;

const PALETTE = ['#1f6f8b', '#c2571a', '#5b8c2a', '#8a4fa0', '#b8860b', '#2e8b7a', '#a33b4e', '#4a5fa8'];
const ENDED_GRAY = '#b4b4b4';
/** 掲載を終えた求人の番号の印（白い数字が読める濃さ）。 */
const ENDED_MARK = '#6b6b6b';
/** 求人ごとの出来事・応募を読む求人の数（案件ごとの先頭。dealSummaryLoad と同じ）。 */
const EVENT_LISTING_LIMIT = 30;
const EVENT_LIMIT = 10;
const PARTS = [{ key: 'weekly', label: '週ごとの応募' }, { key: 'media', label: '媒体ごと' }, { key: 'listings', label: '求人' }, { key: 'reasons', label: '応募理由' }, { key: 'events', label: '出来事' }, { key: 'contacts', label: '過去の連絡' }] as const;
const PART_KEYS = PARTS.map(item => item.key);
const yen = (value: number | null) => value === null ? '—' : formatYen(value);
const count = (value: number | null) => value === null ? '—' : `${String(value)}件`;
const times = (value: number | null) => value === null ? '—' : `${value.toLocaleString('ja-JP')}回`;
const indeedCell = (row: HubSpotListing) => row.indeed_title_state === 'set' && row.indeed_title?.trim() ? row.indeed_title.trim() : row.indeed_title_state === 'none' ? '市場と比べない' : <span className="ds-unset">未指定</span>;

export function DealSummary({ deal, billingByJob, onOpenListing, onOpenCompany, onWide, onContractSaved, onDetail, onCompanyKnown }: { onContractSaved?: (() => void) | undefined; /** 契約・成果の欄が読んだ案件の値（見出しに使う） */ onDetail?: ((detail: WorkspaceResponse) => void) | undefined; /** 案件の顧客が分かったとき（見出しとパンくずに使う） */ onCompanyKnown?: ((company: { id: string; name: string }) => void) | undefined; deal: DealSelection; billingByJob: Billing; onOpenListing: (row: HubSpotListing, opener?: HTMLElement) => void; onOpenCompany?: (company: { id: string; name: string }) => void; /** 顧客の全求人を出しているか（今の案件のとき true）を知らせる */ onWide?: (wide: boolean) => void }) {
  const [source, setSource] = useState<Source>({ status: 'loading' });
  const [revision, setRevision] = useState(0);
  const saved = useCallback(() => { clearCompanyDealsCache(); onContractSaved?.(); setRevision(value => value + 1); }, [onContractSaved]);
  const [wide, setWide] = useState(false);
  const tester = useConsultingTester();
  const [info, setInfo] = useState<CompanyDeal | null>(null);
  const onWideRef = useRef(onWide);
  const onCompanyRef = useRef(onCompanyKnown);
  useEffect(() => { onWideRef.current = onWide; onCompanyRef.current = onCompanyKnown; });
  useEffect(() => {
    const controller = new AbortController();
    void loadDealData(deal.id, deal.name, controller.signal, true).then(async data => {
      if (controller.signal.aborted) return;
      setWide(false);
      setInfo(null);
      // 表を途中で別の表に入れ替えないよう、顧客の全求人を出すかどうかが決まってから表を出す。
      const dealOnly = () => { setSource(data ? { status: 'ready', datas: [data] } : { status: 'error', message: 'この案件の求人を読み込めませんでした。時間を置いて再取得してください。' }); onWideRef.current?.(false); };
      // 案件ページの数字は、この案件の求人だけで数える（契約期間とそろえるため。2026-12-08 ユーザー決定）。
      // 顧客の全案件の合計は「（顧客名）の合計を見る」の画面で見る。ここでは案件の状態（今の案件か）だけ読む。
      const company = data?.company;
      if (!company) { dealOnly(); return; }
      onCompanyRef.current?.(company);
      const deals = await loadCompanyDeals(company.id);
      const mine = deals.ok ? deals.data.deals.find(item => item.id === deal.id) : undefined;
      // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- aborted can change while awaiting
      if (controller.signal.aborted) return;
      if (mine) setInfo(mine);
      if (!deals.ok) data.companyLookupFailed = true;
      dealOnly();
    });
    return () => { controller.abort(); setCompanyScope(null); onWideRef.current?.(false); };
  }, [deal.id, deal.name, revision]);
  const retry = useCallback(() => { setSource({ status: 'loading' }); setRevision(value => value + 1); }, []);
  // 事業所だけを読めなかったとき。求人と応募の表はそのままにして、事業所だけを読み直す。
  const [retryingCompany, setRetryingCompany] = useState(false);
  const companyRetry = useRef<AbortController | null>(null);
  useEffect(() => () => { companyRetry.current?.abort(); companyRetry.current = null; setRetryingCompany(false); }, [deal.id, revision]);
  const single = source.status === 'ready' ? source.datas[0] : undefined;
  const retryCompany = async () => {
    if (!single || companyRetry.current) return;
    const controller = new AbortController();
    companyRetry.current = controller;
    setRetryingCompany(true);
    const read = single.company ? { company: single.company, companyLookupFailed: false } : await readDealCompany(deal.id, controller.signal);
    const deals = read.company ? await loadCompanyDeals(read.company.id) : null;
    if (controller.signal.aborted) return;
    companyRetry.current = null;
    setRetryingCompany(false);
    if (read.company) onCompanyRef.current?.(read.company);
    const mine = deals?.ok ? deals.data.deals.find(item => item.id === deal.id) : undefined;
    if (mine) setInfo(mine);
    setSource({ status: 'ready', datas: [{ ...single, company: read.company, companyLookupFailed: read.companyLookupFailed === true || deals?.ok === false }] });
  };
  // 上段：左に契約・成果、右に次の予定と初回MTGの目標（常に見るものをまとめて上に置く）。
  return <><div className="nt-contract-grid ds-top"><DealContract key={deal.id} dealId={deal.id} onSaved={saved} onQueued={saved} onDetail={onDetail} /><div className="ds-side"><DealNextTodo key={`todo-${deal.id}`} dealId={deal.id} onSaved={saved} /><DealFirstGoals key={`goals-${deal.id}`} dealId={deal.id} />{tester && <DealDrafts key={`drafts-${deal.id}`} dealId={deal.id} />}{tester && <DealCancel key={`cancel-${deal.id}`} dealId={deal.id} />}{tester && <p><OutLink href={dealRecordsUrl(deal.id)} label="初回 MTG の日時などの記録を開く" name="この案件の記録を開く（新しいタブ）" /></p>}</div></div>
    {single?.applicationsFailed ? <div role="alert" className="jc-load-band"><span>応募を読み込めませんでした。表の「—」は応募なしではありません。</span><button type="button" className="jc-button" onClick={retry}>もう一度読み込む</button></div>
      : single?.companyLookupFailed && <div role="status" className="jc-load-band"><span>この案件の事業所を確かめられませんでした。求人と応募は表示しています。</span><button type="button" className="jc-button" disabled={retryingCompany} onClick={() => { void retryCompany(); }}>{retryingCompany ? '事業所を読み込んでいます…' : '事業所を再取得'}</button></div>}
    <SummaryView scope="deal" dealId={deal.id} wide={wide} dealInfo={info} source={source} billingByJob={billingByJob} onOpenListing={onOpenListing} onRetry={retry} {...(onOpenCompany ? { onOpenCompany } : {})} /></>;
}

/** 出来事の 1 件（電話・メール・MTG）の中身。札・1 行・要約の欄（AI の要約には断り書き）。 */
function ContactBody({ contact }: { contact: DealInteraction }) {
  return <>
    <span><b className="ds-kind">{INTERACTION_LABEL[contact.kind]}</b>{contact.text}</span>
    {contact.details.length > 0 && <dl className="ds-contact-details">{contact.details.map(detail => <div key={detail.label}><dt>{detail.label}</dt><dd>{detail.text}</dd></div>)}{contact.ai && <p className="ds-note">{contact.kind === 'call' ? 'AI の要約です。誤りを含むことがあります。' : '録画から抜き出した項目です。誤りを含むことがあります。'}</p>}</dl>}
    {contact.kind === 'call' && contact.details.length === 0 && <small>要約なし</small>}
    <TranscriptFold text={contact.transcript} note={contact.transcriptNote} />
  </>;
}

export function SummaryView({ scope, dealId, wide = false, dealInfo = null, source, billingByJob, onOpenListing, onOpenCompany, onRetry }: { /** 読み込みに失敗したとき「もう一度読み込む」で呼ぶ */ onRetry?: () => void; scope: 'deal' | 'company'; /** 案件の画面のときの案件 ID（職種の一括指定へのリンクに使う） */ dealId?: string; /** 今の案件の画面で、顧客の全求人を出しているとき */ wide?: boolean; /** 案件の画面で、この案件の契約状態（契約中かどうか）。分からなければ null */ dealInfo?: CompanyDeal | null; source: Source; billingByJob: Billing; onOpenListing: (row: HubSpotListing, opener?: HTMLElement) => void; onOpenCompany?: (company: { id: string; name: string }) => void }) {
  // 選んだタブ・見かたは URL に残す（タブの行き来・戻る・再読み込みで同じ状態に戻る）。案件ごとに分ける。
  const viewOwner = scope === 'deal' && dealId ? dealId : `company:${source.status === 'ready' ? source.datas[0]?.company?.id ?? '' : ''}`;
  const [part, setPart] = useDealViewChoice(viewOwner, 'ds_tab', 'weekly', PART_KEYS);
  const [loaded, setLoaded] = useState<{ dealId: string; data: DealInteractionData | null } | null>(null);
  const interactions = loaded && loaded.dealId === dealId ? loaded.data : null;
  // 顧客とのやり取り（電話・メール・MTG）と契約期間は、案件の詳細を開いたときに 1 回だけ読む。
  useEffect(() => {
    if (scope !== 'deal' || !dealId) return undefined;
    const controller = new AbortController();
    void loadDealInteractions(dealId, controller.signal).then(data => { if (!controller.signal.aborted) setLoaded({ dealId, data }); });
    return () => { controller.abort(); };
  }, [scope, dealId]);
  // 別の案件の記録として一覧に入っているものは、この案件には出さない（同じ連絡を 2 つの案件に出さない）。
  const ownContacts = useMemo(() => (interactions?.items ?? []).filter(item => !item.elsewhere), [interactions]);
  const elsewhereCount = (interactions?.items.length ?? 0) - ownContacts.length;
  const elsewhereNote = elsewhereCount > 0 && <p className="ds-note">ほかに、別の案件の記録になっているものが {String(elsewhereCount)}件あります。その案件の「過去の連絡」に出ます。</p>;
  // 過去の連絡の一覧は、それを使うタブ（求人の無い案件ではその欄）を開いたときだけ読む。
  const contactsOn = scope === 'deal' && !!dealId;
  const noListings = source.status === 'ready' && source.datas.every(data => data.rows.length === 0);
  const contactLinks = useContactLinks(dealId ?? '', contactsOn && (part === 'contacts' || part === 'events' || noListings));
  const parts = contactsOn ? PARTS : PARTS.filter(item => item.key !== 'contacts');
  const [showAllEvents, setShowAllEvents] = useState(false);
  const [status, setStatus] = useStatusFilter();
  const noun = scope === 'deal' ? '案件' : '事業所';
  const flat = scope === 'company' || wide;
  const aria = `${noun}のまとめ`;

  const model = useMemo(() => {
    if (source.status !== 'ready') return null;
    const groups = source.datas.map(data => dealGroup(data, billingByJob));
    const rollup = companyRollup(groups);
    const inputs = rollup.inputs.map(input => ({ ...input, inOtherDeals: input.inOtherDeals === true || groups.filter(group => group.inputs.some(item => item.id === input.id)).length > 1 }));
    const asOf = dealCutoff(inputs) ?? todayJst();
    const titleOf = (id: string) => inputs.find(input => input.id === id)?.title ?? '求人';
    const rows = new Map(source.datas.flatMap(data => data.rows.map(row => [row.id, row] as const)));
    const bodyDates: Record<string, string | null> = Object.assign({}, ...source.datas.map(data => data.bodyDates)) as Record<string, string | null>;
    // 出来事は案件ごとに先頭の求人だけに絞る（求人が多い案件で出来事が長くなりすぎないように）。応募と課金は全部の求人で数える。
    const eventIds = new Set(source.datas.flatMap(data => data.rows.slice(0, EVENT_LISTING_LIMIT).map(row => row.id)));
    const changes: NonNullable<DealData['changes']> = Object.assign({}, ...source.datas.map(data => data.changes ?? {})) as NonNullable<DealData['changes']>;
    const totals = dealTotals(inputs, asOf, rollup.overlap);
    return {
      inputs, totals, overlap: rollup.overlap, asOf, series: weeklySeries(inputs, asOf, rollup.overlap), titleOf, cutoffs: mediaCutoffs(inputs),
      numbers: new Map(inputs.map(input => [input.id, listingNumbers(input, asOf)])),
      events: dealEvents(inputs, [...rows.values()].map(row => eventSourceOf(row, jstDate(bodyDates[row.id] ?? row.summary?.body_changed_at), changes[row.id], inputs.find(input => input.id === row.id)?.billing ?? [])), asOf, titleOf, formatYen, rollup.overlap, eventIds),
      eventsCapped: source.datas.some(data => data.rows.length > EVENT_LISTING_LIMIT),
      groupTotals: source.datas.map((data, index) => ({ data, totals: dealTotals(groups[index]?.inputs ?? [], asOf, groups[index]?.overlap ?? {}) })),
      company: source.datas.map(data => data.company).find(company => company !== null) ?? null,
      excluded: inputs.filter(input => input.billingUnavailable).length,
      multiCount: inputs.filter(input => input.inOtherDeals).length,
    };
  }, [source, billingByJob]);

  if (source.status === 'loading') return <section className="ds-root" aria-label={aria}><p role="status">{source.message ?? `${noun}のまとめを読み込んでいます…`}</p></section>;
  if (source.status === 'error') return <section className="ds-root" aria-label={aria}><div role="alert" className="jc-load-band"><span>{source.message}</span>{onRetry && <button type="button" className="jc-button" onClick={onRetry}>もう一度読み込む</button>}</div></section>;
  if (!model?.inputs.length) {
    // 求人が無い案件でも、電話・メール・MTG の出来事は案件に付くので出す。
    const items = scope === 'deal' && dealId ? interactions?.items ?? [] : [];
    const rest = ownContacts.filter(contactLinks.outside);
    const waiting = scope === 'deal' && !!dealId && loaded?.dealId !== dealId;
    return <section className="ds-root" aria-label={aria}><p>この{noun}の求人はありません。応募・閲覧・課金の数字は、求人が結び付くと出ます。</p>
      {scope === 'deal' && !!dealId && <section className="ds-card" aria-label="電話・メール・MTG">
        <h3 className="wb-heading">電話・メール・MTG</h3>
        {/* 一覧が読めるときは一覧に無い記録だけを足し、読めないときは今までの記録を全部出す（同じ連絡を 2 回出さない）。 */}
        <ContactLinks key={dealId} dealId={dealId} state={contactLinks} interactions={items} />
        {contactLinks.status === 'loading' ? null : waiting ? <p className="ds-note" role="status">電話・メール・MTGの記録を読み込んでいます…</p>
          : interactions === null ? <p className="ds-note" role="alert">電話・メール・MTGの記録を読み込めませんでした。</p>
            : rest.length === 0 ? contactLinks.status === 'ready' ? elsewhereNote : <p className="ds-note">記録はありません。</p>
              : <>{contactLinks.status === 'ready' && <p className="ds-note">{interactions.elsewhereKnown ? '上の一覧にまだ入っていない記録です。' : '上の一覧に無い記録です。別の案件の記録も混ざっていることがあります。'}</p>}{elsewhereNote}<ol className="ds-events">{[...rest].sort((a, b) => b.date.localeCompare(a.date)).map((contact, index) => <li key={`${contact.date}-${contact.kind}-${String(index)}`}><time>{formatDay(contact.date)}{contact.time ? ` ${contact.time}` : ''}</time><ContactBody contact={contact} />{contact.outside && <small>契約期間の外の日です。</small>}</li>)}</ol></>}
      </section>}
    </section>;
  }

  const { inputs, totals, series, numbers, events, cutoffs, asOf } = model;
  const colorOf = (id: string) => { const index = inputs.findIndex(input => input.id === id); return inputs[index]?.ended ? ENDED_GRAY : PALETTE[index % PALETTE.length] ?? ENDED_GRAY; };
  /** 番号の印の色。掲載を終えた求人は、白い数字が読める濃い灰色。 */
  const eventColor = (id: string) => inputs.find(input => input.id === id)?.ended ? ENDED_MARK : colorOf(id);
  const labels = series.weeks.map(week => formatDay(week).slice(5));
  const billingOption: EChartsCoreOption | null = series.billing ? {
    animation: false,
    aria: { enabled: true, description: '週ごとの課金の合計' },
    grid: { left: 36, right: 8, top: 18, bottom: 4 },
    tooltip: { trigger: 'axis', confine: true, valueFormatter: (value: unknown) => yen(Number(value)) },
    xAxis: { type: 'category', data: labels, show: false },
    yAxis: { type: 'value', show: false, min: 0 },
    series: [{ type: 'bar', name: '課金', data: series.billing, itemStyle: { color: '#a36816' }, label: { show: true, position: 'top', fontSize: 10, formatter: (item: { value?: unknown }) => shortYen(Number(item.value)) } }],
  } : null;
  const rowsOf = (data: DealData) => data.rows;
  const dealNames = new Map<string, string[]>();
  for (const data of source.datas) for (const row of data.rows) dealNames.set(row.id, [...(dealNames.get(row.id) ?? []), data.name]);
  // 顧客の全求人は 1 か所に、同じ求人は 1 回だけ出す。
  const allRows = flat ? [...new Map(source.datas.flatMap(rowsOf).map(row => [row.id, row] as const)).values()] : source.datas.flatMap(rowsOf);
  const statusCounts = countStatuses(allRows);
  const shown = (rows: HubSpotListing[]) => rows.filter(row => matchesStatus(row.publication_status, status));
  const emptyRow = <tr><td colSpan={8}>この掲載状況の求人はありません。上の切り替えで「すべて」を選ぶと、全部の求人を表示します。</td></tr>;
  const showIndeed = allRows.some(row => row.indeed_title_state !== undefined);
  const capped = source.datas.some(data => data.capped);
  const shared = source.datas.reduce((sum, data) => sum + data.shared, 0);
  const lastBilling = cutoffs.find(cutoff => cutoff.media === 'hrh')?.lastBilling ?? null;
  const rowById = new Map(allRows.map(row => [row.id, row] as const));
  const ownRows = scope === 'deal' && dealId ? source.datas.find(data => data.id === dealId)?.rows ?? allRows : allRows;
  const occupation = occupationStatus(ownRows);
  const region = regionText(ownRows);
  const listingRow = (row: HubSpotListing) => {
    const n = numbers.get(row.id);
    const input = inputs.find(item => item.id === row.id);
    const share = shareOfDeal(n?.recent ?? null, totals.recent);
    const status = publicationLabel(row.publication_status);
    return <tr key={row.id}>
      <td><button type="button" className="jc-button" onClick={event => { onOpenListing(row, event.currentTarget); }}>{row.title ?? '求人名なし'}</button>{flat ? (dealNames.get(row.id)?.length ?? 0) > 0 && <small>案件：{dealNames.get(row.id)?.join('、')}</small> : input?.inOtherDeals && <small>ほかの案件にも結び付いています</small>}</td>
      <td>{mediaLabel(row.media)}</td>
      <td>{status}{row.last_csv_detected_at ? <small>最後に確認 {formatDay(jstDate(row.last_csv_detected_at) ?? '—')}</small> : <small>開始日・終了日は分かりません</small>}</td>
      <td>{count(n?.recent ?? null)}（{count(n?.previous ?? null)}）</td>
      <td>{share === null ? '—' : <><span className="ds-bar" aria-hidden="true"><i style={{ width: `${String(share)}%`, background: colorOf(row.id) }} /></span> {String(share)}%</>}</td>
      <td>{n?.views == null ? <>—<small>{input?.ended ? '掲載終了' : '閲覧の記録なし'}</small></> : times(n.views)}</td>
      <td>{input?.billingUnavailable ? <small>課金データなし</small> : n?.billing == null ? <>—<small>直近4週の課金の記録なし</small></> : yen(n.billing)}</td>
      <td>{input?.billingUnavailable ? <>—<small>課金データなし</small></> : n?.perApplication == null ? <>—<small>{n?.billing == null ? '課金の記録なし' : '応募なし'}</small></> : yen(n.perApplication)}</td>
      {showIndeed && <td>{indeedCell(row)}</td>}
    </tr>;
  };

  const colorsRepeat = inputs.length > PALETTE.length;
  // 契約の開始・満了は、同じページの「契約・成果」と案件一覧が使う値（dealInfo）を先に使い、無いものだけ案件の詳細の値で補う。
  const contract = { start: asDay(dealInfo?.contract_start) ?? interactions?.contract.start ?? null, end: asDay(dealInfo?.contract_end) ?? interactions?.contract.end ?? null };
  const interactionsLoading = scope === 'deal' && !!dealId && loaded?.dealId !== dealId;
  // 出来事：求人の変更と顧客とのやり取りを、日付の新しい順に 1 本にまとめる。
  // 電話・メール・MTG は「過去の連絡」に全部ある。一覧が読めるときは、出来事の並びには一覧に無いものだけを足す。
  const allMerged: { date: string; event?: DealEvent; contact?: DealInteraction }[] = [
    ...events.map(event => ({ date: event.date, event })),
    ...ownContacts.map(contact => ({ date: contact.date, contact })),
  ].sort((a, b) => b.date.localeCompare(a.date));
  const merged = allMerged.filter(item => !item.contact || contactLinks.outside(item.contact));
  const eventLines = allMerged.map(item => ({ date: item.date, text: item.event ? item.event.text : item.contact ? `${INTERACTION_LABEL[item.contact.kind]}${item.contact.line ? ` ${item.contact.line}` : ''}` : '' })).reverse();
  // 今の案件で顧客の全求人を出しているときも、累計と比べる線はこの案件の求人だけで数える（比べる線は案件の契約開始と求人数で作るため）。
  const ownData = wide && dealId ? source.datas.find(data => data.id === dealId) : undefined;
  const ownIds = ownData ? new Set(ownData.rows.map(row => row.id)) : null;
  const cumulativeInputs = ownIds ? inputs.filter(input => ownIds.has(input.id)) : inputs;
  const cumulative = cumulativeSeries(cumulativeInputs, asOf, ownData ? ownData.overlap : model.overlap, contract.start, series.weeks, contract.end);
  // 1 件あたりの分母は、応募を読めた求人の数（読めなかった求人で割らない）。
  const countedListings = cumulativeInputs.filter(input => input.byDate !== null).length;
  const undatedTotal = inputs.reduce((sum, input) => sum + (input.undated ?? 0), 0);
  return <section className="ds-root" aria-label={aria}>
    {scope === 'deal' && (dealInfo !== null || (model.company !== null && onOpenCompany !== undefined)) && <div className="ds-deal-facts">
      {dealInfo && <p className="ds-note ds-contract">案件の状態：<strong>{dealInfo.active ? '契約中' : '契約終了'}</strong>（{dealInfo.stage_label ?? 'ステージ不明'}）{dealInfo.active && dealInfo.contract_end && dealInfo.contract_end < todayJst() ? '（満了日を過ぎています）' : ''}{dealInfo.current ? ' ・ この顧客の今の案件' : ' ・ この顧客には新しい案件があります'} ・ 作成 {formatDateJst(dealInfo.created_at, '—')}</p>}
      {model.company && onOpenCompany && <p className="ds-note ds-company-link">この案件の事業所：<button type="button" className="jc-button" onClick={() => { if (model.company) onOpenCompany(model.company); }}>{model.company.name}の合計を見る</button></p>}
    </div>}
    <div className="ds-band" role="group" aria-label={`${noun}の合計`}>
      <div><span>直近4週の応募（{noun}の合計）</span><strong>{count(totals.recent)}</strong><small>前の4週 {count(totals.previous)}</small>{undatedTotal > 0 && <small>応募日の分からない応募 {String(undatedTotal)}件は含みません</small>}</div>
      <div><span>応募1件あたり</span><strong>{yen(totals.perApplication)}</strong><small>{totals.perApplication !== null && totals.billedApplications !== null && totals.billedApplications !== totals.recent ? `課金の合計 ÷ 課金のある求人の応募 ${String(totals.billedApplications)}件` : '課金の合計 ÷ 応募の合計'}</small></div>
      <div><span>閲覧（媒体の表示回数・求人の合計）/4週</span><strong>{times(totals.views)}</strong>{totals.clicks !== null && <small>クリック {times(totals.clicks)}</small>}{totals.unknownViews > 0 && <small>閲覧の記録が無い掲載中の求人 {String(totals.unknownViews)}件は含みません</small>}</div>
      <div><span>今の課金（求人の合計）/4週</span><strong>{yen(totals.billing)}</strong>{totals.unknownBilling > 0 && <small>課金が分からない求人が {String(totals.unknownBilling)}件あるため、合計は出していません</small>}{totals.excludedBilling > 0 && <small>課金データのない求人 {String(totals.excludedBilling)}件（AirWork の実績が無い求人・実績を集める前に終わった求人）は含みません</small>}</div>
      <div><span>求人 {String(totals.listings)} 件{flat ? ` ・ 案件 ${String(source.datas.length)} 件` : ''}</span><strong>掲載中 {String(totals.live)} ・ 終了 {String(totals.ended)}</strong>{totals.unknownApplications > 0 && <small>応募日が分からない求人 {String(totals.unknownApplications)}件は含みません</small>}</div>
      <div className="ds-dataline" data-testid="ds-dataline">応募の取り込み {formatDay(asOf)} 時点（直近4週はこの日まで）<span aria-hidden="true"> ／ </span>最後の応募：{cutoffs.map((cutoff, index) => <span key={cutoff.media}>{index > 0 && '、'}{mediaLabel(cutoff.media)} {cutoff.lastApplication ? formatDay(cutoff.lastApplication) : cutoff.undated > 0 ? '応募日が分かりません' : cutoff.fetched ? 'なし' : '分かりません'}</span>)}<span aria-hidden="true"> ／ </span>最後の課金：{cutoffs.map((cutoff, index) => <span key={cutoff.media}>{index > 0 && '、'}{mediaLabel(cutoff.media)} {cutoff.lastBilling ? formatDay(cutoff.lastBilling) : cutoff.media === 'airwork' ? 'なし' : '未取り込み'}</span>)}
        <InfoTip className="jc-infotip-left" iconFirst label="数え方">
          <p>直近4週は{formatDay(asOf)}（全部の求人の応募データがそろっている最後の日）までの28日間、前の4週はその前の28日間です。{ROLLUP_RULES.period}。</p>
          {lastBilling !== null && lastBilling < asOf && <p>課金は {formatDay(lastBilling)} までの週の分です。それより後の日は課金に含まれません。</p>}
          <p>{scope === 'deal' ? 'この案件の求人を合計します。' : 'この事業所の全部の案件の求人を、同じ求人は1回だけ数えて合計します。'}掲載を終えた求人も、掲載していた間の応募と課金を含みます。</p>
          <p>複数の案件に結び付いた求人：{ROLLUP_RULES.multiDeal}。{model.multiCount > 0 ? `この${noun}には ${String(model.multiCount)}件あります。` : ''}</p>
          {scope === 'company' && <p>{ROLLUP_RULES.company}。</p>}
          <p>課金は Indeed と AirWork の週ごとの実績です。課金データのない求人（AirWork でまだ取り込めていないもの）は、課金の合計と応募1件あたりから外しています{model.excluded > 0 ? `（${String(model.excluded)}件）` : ''}。</p>
          <p>{noun}の画面では市場の数字を合計しません。求人ごとに職種が違うことがあるためです。</p>
        </InfoTip></div>
    </div>
    {capped && <p className="ds-note">求人が多いため、先頭の3000件までで集計しています。</p>}
    {source.notes?.map(note => <p className="ds-note" key={note}>{note}</p>)}
    <div className="ds-main">
      <div className="ab-tabs" role="tablist" aria-label={`${noun}の詳細の見出し`}>
        {parts.map(item => <button key={item.key} type="button" role="tab" id={`ds-tab-${item.key}`} aria-selected={part === item.key} aria-controls={`ds-panel-${item.key}`} tabIndex={part === item.key ? 0 : -1}
          onKeyDown={event => { if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') { event.preventDefault(); const at = parts.findIndex(entry => entry.key === item.key); const next = parts[(at + (event.key === 'ArrowRight' ? 1 : parts.length - 1)) % parts.length]; if (next) { setPart(next.key); document.getElementById(`ds-tab-${next.key}`)?.focus(); } } }}
          onClick={() => { setPart(item.key); }}>{item.label}</button>)}
      </div>
      {part === 'weekly' && <section className="ds-card" role="tabpanel" id="ds-panel-weekly" aria-labelledby="ds-tab-weekly">
        <WeeklyApplications viewOwner={viewOwner} noun={noun} series={series} cumulative={cumulative} benchTarget={scope === 'deal' && dealId ? { deal: dealId } : null} listingCount={countedListings || cumulativeInputs.length} ownOnly={false} cumulativeFrom={(start: string) => cumulativeSeries(cumulativeInputs, asOf, ownData ? ownData.overlap : model.overlap, start, series.weeks, contract.end)} viewPairs={dealViewPairs(cumulative.weeks, contract.start, cumulativeInputs, new Map(source.datas.flatMap(data => [...data.perf])))} contract={contract} today={todayJst()} titleOf={model.titleOf} colorOf={colorOf} infoOf={(id: string) => { const input = inputs.find(item => item.id === id); return input ? { media: mediaLabel(input.media), ended: input.ended } : undefined; }} eventLines={eventLines} contractLoading={interactionsLoading} shared={shared}
          billing={billingOption ? <><p className="ds-note ds-billing-label">課金（求人の合計、日割り）</p><EChart option={billingOption} testId="ds-billing" height={84} renderer="svg" /></> : <p className="ds-note">課金の合計は出せません（課金が分からない求人があるか、課金のある求人がありません）。</p>} />
      </section>}

      {part === 'media' && <section className="ds-card" role="tabpanel" id="ds-panel-media" aria-labelledby="ds-tab-media">
        <MediaPerformance viewOwner={viewOwner} rows={allRows} perf={new Map(source.datas.flatMap(data => [...data.perf]))} contract={contract} today={todayJst()} />
      </section>}

      {part === 'listings' && <section className="ds-card" role="tabpanel" id="ds-panel-listings" aria-labelledby="ds-tab-listings">
          {scope === 'deal' && <div className="ds-facts" role="group" aria-label="地域と比べる職種">
            <p><span>地域</span>{region ?? '求人の地域を取得できていません。'}</p>
            <p><span>比べる職種</span>{occupation ? <><strong>{wide ? 'この案件の求人 ' : ''}{String(occupation.total)}件中{String(occupation.set + occupation.none)}件が指定済み</strong>{occupation.none > 0 && <small>（うち「市場と比べない」{String(occupation.none)}件）</small>}{occupation.unset > 0 && dealId ? <a className="jc-go ds-occupation-link" href={`/app/job-copy?${new URLSearchParams({ view: 'occupations', deal: dealId }).toString()}`}><span aria-hidden="true">→ </span>未指定の {String(occupation.unset)} 件{occupation.unsetEnded > 0 ? `（うち掲載終了 ${String(occupation.unsetEnded)} 件）` : ''}を指定する</a> : <small>すべての求人で指定済みです。</small>}</> : '職種の指定状況を取得できていません。'}</p>
          </div>}
          {wide && <p className="ds-note">顧客の全求人を出しています（過去の案件に結び付いた求人も含みます）。</p>}
          <div className="ds-filter-line"><StatusFilter status={status} counts={statusCounts} onChange={setStatus} />
            <InfoTip className="jc-infotip-left" iconFirst label="絞り込みの範囲"><p>表の求人だけを掲載状況で絞り込みます。ページ上部の合計と「週ごとの応募」は、掲載を終えた求人の掲載していた間の応募・課金も含みます（絞り込みの影響を受けません）。</p>{wide && <p>今の案件（契約中で最新の案件）なので、この顧客の納品管理のどの案件に結び付いた求人も出します。過去の案件にだけ結び付いた求人も含みます。</p>}</InfoTip></div>
          <div className="jc-deal-table-scroll"><table className="jc-deal-table ds-table"><thead><tr><th>求人</th><th>媒体</th><th>掲載の状態</th><th>直近4週の応募（前の4週）</th><th>{noun}の応募に占める割合</th><th>閲覧/4週</th><th>課金/4週</th><th className="ds-nowrap">応募1件あたり</th>{showIndeed && <th>市場の職種</th>}</tr></thead>
            <tbody>{shown(allRows).length ? shown(allRows).map(listingRow) : emptyRow}</tbody>
          </table></div>
        </section>}

      {part === 'reasons' && <section className="ds-card" role="tabpanel" id="ds-panel-reasons" aria-labelledby="ds-tab-reasons">
        <DealReasonCharts listingIds={allRows.map(row => row.id)} noun={noun} />
      </section>}

      {part === 'contacts' && dealId && <section className="ds-card" role="tabpanel" id="ds-panel-contacts" aria-labelledby="ds-tab-contacts">
        <ContactLinks key={dealId} dealId={dealId} state={contactLinks} interactions={interactions?.items ?? []} fallback="今までの電話・メール・MTGの記録は「出来事」に出しています。" />
      </section>}

      {part === 'events' && <section className="ds-card" role="tabpanel" id="ds-panel-events" aria-labelledby="ds-tab-events">
        {contactLinks.status === 'ready' && <p className="ds-note">電話・メール・MTGは「過去の連絡」にまとめています。ここには{interactions?.elsewhereKnown === false ? '、この案件の一覧に無い記録だけを出します（別の案件の記録も混ざっていることがあります）。' : 'まだ一覧に入っていない記録だけを出します。'}<button type="button" className="jc-button" onClick={() => { setPart('contacts'); }}>過去の連絡を見る</button></p>}
        {elsewhereNote}
        {contactsOn && contactLinks.status === 'loading' && !interactionsLoading && <p className="ds-note" role="status">電話・メール・MTGの記録を確かめています…</p>}
        {merged.length ? <ol className="ds-events">{merged.slice(0, showAllEvents ? merged.length : EVENT_LIMIT).map((item, index) => item.event
          ? <li key={`${item.date}-${item.event.kind}-${item.event.listingId}-${String(index)}`}>
            <time>{formatDay(item.date)}</time><span><b className="ds-kind">{item.event.kind === 'billing_start' || item.event.kind === 'billing_end' ? '課金' : item.event.kind === 'start' || item.event.kind === 'end' || item.event.kind === 'revive' ? '掲載' : '求人の変更'}</b>{(() => { const event = item.event; const row = rowById.get(event.listingId); const mark = <b className="ds-event-n" style={{ background: eventColor(event.listingId) }} aria-hidden="true">{String(event.n)}</b>; return row ? <button type="button" className="ds-event-open" aria-label={`${String(event.n)}. ${event.text}（この求人の内容を開く）`} onClick={click => { onOpenListing(row, click.currentTarget); }}>{mark}{event.text}</button> : <>{mark}{event.text}</>; })()}</span>
            {!(item.event.before === 0 && item.event.after === 0 && !item.event.beforeIncomplete) && <small>{noun}の応募：前の4週 {item.event.beforeIncomplete ? '（前の期間がそろっていません）' : count(item.event.before)} → 後の4週 {item.event.after === null ? '（まだ4週たっていません）' : count(item.event.after)}</small>}
          </li>
          : <li key={`${item.date}-${item.contact?.kind ?? ''}-${String(index)}`}>
            <time>{formatDay(item.date)}{item.contact?.time ? ` ${item.contact.time}` : ''}</time>{item.contact && <ContactBody contact={item.contact} />}
            {item.contact?.outside && <small>契約期間の外の日です。</small>}
          </li>)}</ol> : <p className="ds-note">記録できる出来事はまだありません。</p>}
        {merged.length > EVENT_LIMIT && <button type="button" className="jc-button" onClick={() => { setShowAllEvents(value => !value); }}>{showAllEvents ? '新しい10件だけにする' : `すべて表示（${String(merged.length)}件）`}</button>}
        {model.eventsCapped && <p className="ds-note">求人の変更は先頭{String(EVENT_LISTING_LIMIT)}件の求人の分です。</p>}
        {interactionsLoading && <p className="ds-note" role="status">電話・メール・MTGの記録を読み込んでいます…</p>}{scope === 'deal' && !!dealId && !interactionsLoading && interactions === null && <p className="ds-note" role="alert">電話・メール・MTGの記録を読み込めませんでした。表示している出来事は求人の変更だけです。</p>}
        {merged.length > 0 && <InfoTip className="jc-infotip-left" iconFirst label="見方"><p>{contactLinks.status === 'unavailable' ? '求人の変更・電話・メール・MTGを、新しい順に並べています。' : '求人の変更を新しい順に並べています。「過去の連絡」に入っていない電話・メール・MTG（メールから推定したMTG・録画の無いMTGなど）もここに出します。'}求人の変更の番号は古い順で、色は求人の色です。{colorsRepeat ? '9件以上は色が重なります。' : ''}掲載を終えた求人は灰色です。押すとその求人の内容を開きます。内容の右上の「求人の画面を開く」で、求人の画面へ進めます。</p>
        <p>本文と画像の変更は、HubSpot に残っている求人ごとの新しい20回分までです。空白だけの違いは変更に数えません。給与だけを変えたときも「本文を変えました」と出します（求人の画面では「給与を変更」と分けています）。掲載の開始・終了は HubSpot に履歴が残っている分だけです。</p>
        {contactLinks.status === 'unavailable' && <p>電話・メール・MTGは、コンサルKPIの案件の詳細と同じ記録です。MTGは「約束」があれば1行添えています。</p>}</InfoTip>}
      </section>}
    </div>
  </section>;
}
