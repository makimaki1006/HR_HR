import { CompetitorMonthDetails } from './CompetitorHistory';
import { PhoneHearingContent, usePhoneHearing } from './PhoneHearing';
import { HearingSummary } from './HearingSummary';
import type { PhoneHearing as Hearing } from '../../generated/PhoneHearing';
import { Fragment, useEffect, useMemo, useRef, useState } from 'react';
import { formatDateJst } from './format';
import type { ReactNode } from 'react';
import type { ApplicationRow, JobCopyRecord, RepeatApplicationRow } from './data';
import { RetryApplicants } from './RetryApplicants';
import { applicationsCutoffDate, noApplicationDatesText } from './detailBandModel';
import { buildLifeline } from './lifelineModel';
import { publicationLabel } from './hubspotListings';
import { HEARING_TEXT_SOURCES, reasonSourceLabels } from './applicantReasonsModel';
import { ReasonCategorySummary } from './ReasonCategorySummary';
import { maskPersonalDetails } from './personalText';
import { selectedCategory } from './reasonCategories';
import { eventChecks, eventCostNotes, eventCosts, eventCounts, md, resultText } from './listingEventsModel';
import type { EventCosts, EventCounts, ListingEvent, MarketInput } from './listingEventsModel';
import { chooseMarket, designatedTitle, indeedTitleState } from './marketMatch';
import { marketRows } from './marketChartModel';
import type { MarketRow } from './marketChartModel';
import { useMarketFetch } from './marketSource';
import type { BillingEntry } from './timelineModel';
import { daysBetween, todayJst } from './timelineModel';
import { ListingTaskPanels } from './ListingTasks';
import { ListingTrend } from './ListingTrend';
import { competitorRows } from './competitorHistoryModel';
import { ListingSummary } from './ListingSummary';
import type { ListingTaskOptions } from './ListingTasks';
import { BILLING_EVENT_MIN_PCT, MARKET_CAUTION_PCT } from './listingEventsModel';
import './listing-overview.css';

/** 出来事の「数え方」（見出しの ⓘ に畳む）。 */
function EventRules() {
  return <>
    <p>出来事の日の前の4週と後の4週の応募を、件数で比べます。応募の数はほかの要因でも動くため、比べた差で良し悪しや原因は決めません。</p>
    <ul className="lo-rules">
      <li>課金：前後4週にほかの課金の変更（開始・停止・{BILLING_EVENT_MIN_PCT}%以上の増減）があれば「要注意」、なければ「小さい」。</li>
      <li>市場：職種を指定した求人だけ。前後4週で競合の求人数が{MARKET_CAUTION_PCT}%以上動いていれば「要注意」。</li>
      <li>ほかの変更：前後4週に別の出来事があれば「要注意」。</li>
    </ul>
  </>;
}

/** 出来事の「市場」の確認に使う市場の数字。職種を指定した求人だけ取得する。 */
export function useListingMarket(job: JobCopyRecord, mode: 'api' | 'demo'): MarketInput {
  const fetchMarket = useMarketFetch(mode);
  const state = indeedTitleState(job);
  const title = designatedTitle(job);
  const key = `${job.id}|${title ?? ''}`;
  const [loaded, setLoaded] = useState<{ key: string; rows: readonly MarketRow[] } | null>(null);
  useEffect(() => {
    if (!title) return;
    const run = { cancelled: false };
    const stopped = () => run.cancelled;
    void (async () => {
      try {
        const list = await fetchMarket('', '');
        if (stopped() || !list.ok) return;
        const choice = chooseMarket(job, list.data.prefectures);
        if (!choice.prefecture || !list.data.titles.includes(title)) return;
        const series = await fetchMarket(title, choice.prefecture);
        if (stopped() || !series.ok) return;
        setLoaded({ key, rows: series.data.series ? marketRows(series.data.series) : [] });
      } catch { /* 市場の数字が取れなくても、ほかの表示は続ける */ }
    })();
    return () => { run.cancelled = true; };
  }, [job, title, key, fetchMarket]);
  return state === 'set' ? { state: 'set', rows: loaded?.key === key ? loaded.rows : null } : { state };
}

export type ListingDrawerKind = 'who' | 'market' | 'billing';

interface Props {
  job: JobCopyRecord;
  events: readonly ListingEvent[];
  billing: readonly BillingEntry[];
  market: MarketInput;
  selectedId: string | null;
  onSelect: (id: string | null) => void;
  onCompare: (left: string | undefined, right: string | undefined) => void;
  onOpenDrawer: (kind: ListingDrawerKind, event: ListingEvent | null) => void;
  /** 手直し・リクロジ向けの案の作業欄（タブの上に開く）。 */
  tasks?: ListingTaskOptions;
  /** 「市場」タブに置くもの（市場の今・競合の推移）。 */
  marketSlot?: ReactNode;
  /** 「求人の内容」タブに置くもの。 */
  contentSlot?: ReactNode;
  /** 開いているタブ。指定が無ければこの部品の中で覚える。 */
  pane?: ListingPane;
  onPaneChange?: (pane: ListingPane) => void;
}

const yen = (value: number | null) => value === null ? '—' : `¥${Math.round(value).toLocaleString('ja-JP')}`;

/** 出来事の前後4週の応募・課金・応募1件あたりの費用。差や判定の言葉は付けず、数字を並べるだけ。「—」の理由は下に1行ずつ出す。 */
export function EventCostTable({ event, counts, costs, asOf }: { event: Pick<ListingEvent, 'date' | 'kind'>; counts: EventCounts; costs: EventCosts; asOf: string | null }) {
  // 見出しは一覧の行（「前は掲載後14日分・後は11日分」）と同じ言い方にする。
  const beforeHead = counts.before !== null && counts.beforeDays < 28 ? `前の4週（掲載後${String(counts.beforeDays)}日分）` : '前の4週';
  const afterHead = counts.after !== null && counts.afterDays < 28 ? `後の4週（${String(counts.afterDays)}日分）` : '後の4週';
  const apps = (value: number | null) => value === null ? '—' : `${value.toLocaleString('ja-JP')}件`;
  // 応募の件数がどちらも無いときは、窓が決まらないので表を出さない（一覧の結果欄に理由が出ている）。
  if (counts.before === null && counts.after === null) return null;
  const notes = eventCostNotes(event, counts, costs, asOf);
  return <div className="lo-costs">
    <table className="lo-cost-table" data-testid="event-costs">
      <thead><tr><th scope="col"><span className="jc-visually-hidden">項目</span></th><th scope="col">{beforeHead}</th><th scope="col">{afterHead}</th></tr></thead>
      <tbody>
        <tr><th scope="row">応募</th><td data-testid="cost-before-applications">{apps(counts.before)}</td><td data-testid="cost-after-applications">{apps(counts.after)}</td></tr>
        <tr><th scope="row">課金</th><td data-testid="cost-before-billing">{yen(costs.before?.billing ?? null)}</td><td data-testid="cost-after-billing">{yen(costs.after?.billing ?? null)}</td></tr>
        <tr><th scope="row">応募1件あたり</th><td data-testid="cost-before-per-application">{yen(costs.before?.perApplication ?? null)}</td><td data-testid="cost-after-per-application">{yen(costs.after?.perApplication ?? null)}</td></tr>
      </tbody>
    </table>
    {notes.length > 0 && <ul className="lo-cost-notes" data-testid="event-cost-notes">{notes.map(note => <li key={note}>{note}</li>)}</ul>}
  </div>;
}

const KIND_LABEL: Record<ListingEvent['kind'], string> = { start: '掲載', end: '掲載', revive: '掲載', content: '求人内容', image: '画像', billing: '課金', application: '応募', competitor: '競合' };

/** 求人の応募理由（ヒアリング内容）の内訳。記録が無い求人は、無いと言う。 */
export function ListingReasons({ job }: { job: JobCopyRecord }) {
  const collection = job.applicantReasons;
  // 読み込み中は上の帯の 1 か所だけに出す。ここは何も出さない。
  const body = job.applicationDates === 'loading' ? null
    : job.applicationDates === 'failed' ? <p className="lo-note" role="alert">応募理由を読み込めませんでした。<RetryApplicants id={job.hubspotId} /></p>
    : !collection?.available || (!collection.items.some(item => item.text.trim()) && !(collection.selections ?? []).length) ? null
    : <ReasonCategorySummary collection={collection} />;
  // 記録が無いときは見出しと1行だけにする。
  if (body === null && job.applicationDates !== 'loading') return <section className="lo-card lo-collapsed" aria-label="応募理由（ヒアリング内容）" data-testid="listing-reasons"><p className="lo-line"><strong>応募理由（ヒアリング内容）</strong><span role="status">応募理由の記録はまだありません。</span></p></section>;
  return <section className="lo-card" aria-labelledby="lo-reasons-title" data-testid="listing-reasons"><div className="lo-head"><h2 id="lo-reasons-title">応募理由（ヒアリング内容）</h2></div>{body}</section>;
}

export type ListingPane = 'summary' | 'content' | 'trend' | 'applicants' | 'market';
/** 最初はまとめ。求人の文面は確かめたいときに開く（最後）。 */
const PANES: { key: ListingPane; label: string }[] = [{ key: 'summary', label: 'まとめ' }, { key: 'trend', label: '推移' }, { key: 'applicants', label: '応募者' }, { key: 'market', label: '市場' }, { key: 'content', label: '求人の内容' }];

function ApplicationDetails({ job, row, hearing, loading, onShowHearing }: { job: JobCopyRecord; row: ApplicationRow; hearing: Hearing | null; loading: boolean; onShowHearing: (applicant: string) => void }) {
  const collection = job.applicantReasons;
  const items = (collection?.items ?? []).filter(item => item.applicant === row.key && item.text.trim());
  const picked = (collection?.selections ?? []).filter(item => item.applicant === row.key && selectedCategory(item) !== 'unset');
  const card = hearing?.items.find(card => card.applicant === row.key);
  const reasons = items.filter(item => !HEARING_TEXT_SOURCES.includes(item.sourceProperty));
  const reasonFields = new Set<string>(reasons.map(item => item.sourceProperty === 'oubodouki' ? '応募動機' : item.sourceProperty === 'genshokumaeshokukaranotenshokuriyuu' ? '転職理由' : item.sourceProperty === 'kinmujoukennoyuusenjuni' ? '勤務条件の優先順位' : ''));
  const fields = card?.fields.filter(field => !reasonFields.has(field.label)) ?? [];
  const recorded = items.length > 0 || picked.length > 0 || Boolean(card);
  return <div className="lo-reasons-of">
    <p className="lo-summary">応募日：{formatDateJst(row.date, '不明')} / 応募媒体：{card?.media ?? row.media ?? '記録なし'}</p>
    {job.applicationDates === 'failed' ? <p role="alert">応募の記録を読み込めませんでした。<RetryApplicants id={job.hubspotId} /></p> : loading || job.applicationDates === 'loading' ? null : !hearing && job.hubspotId ? <p role="status">電話で聞いた内容を取得できませんでした。時間を置いて、もう一度開いてください。</p> : !recorded && job.applicantReasons?.truncated ? <p>一部だけ表示しているため、この応募の記録を確認できません。</p> : !recorded && <p>この応募には、応募理由や電話で聞いた内容の記録がありません</p>}
    <div className="lo-reasons-of">
    {picked.map(item => <p key={`${item.sourceProperty}-${item.value}`} className="lo-summary"><strong>{reasonSourceLabels[item.sourceProperty] ?? '応募理由の分類'}：</strong>{item.label ?? '分類の名前を確認できません'}</p>)}
    {reasons.map(item => <p key={item.id} className="lo-summary"><strong>{reasonSourceLabels[item.sourceProperty] ?? '応募理由'}：</strong>{maskPersonalDetails(item.text)}</p>)}
    </div>
    {card && <>
      <h3>電話ヒアリング</h3><dl className="lo-application-fields">{fields.map(field => <div key={field.label}><dt>{field.label}</dt><dd>{maskPersonalDetails(field.text)}</dd></div>)}</dl>
      {card.notes.length > 0 && <section aria-label="メモ"><h3>メモ</h3>{card.notes.map((note, index) => <p key={index}>{maskPersonalDetails(note.text)}</p>)}</section>}
      <button type="button" className="jc-button" onClick={() => { onShowHearing(card.applicant); }}>電話ヒアリングのこの応募へ</button>
    </>}
  </div>;
}

/** 応募者タブの一覧。応募日・性別と年齢・住まい・応募媒体・応募理由・電話ヒアリングの有無を1行ずつ並べ、行を開くとその人の応募理由とヒアリングの中身が出る。 */
function ApplicantTable({ job, hearing, loading, openKey, onToggle, onShowHearing }: { job: JobCopyRecord; hearing: Hearing | null; loading: boolean; openKey: string | null; onToggle: (key: string | null) => void; onShowHearing: (applicant: string) => void }) {
  const lines = [
    ...(job.applicationRows ?? []).map(row => ({ row, repeat: null as RepeatApplicationRow | null })),
    ...(job.repeatApplicationRows ?? []).map(repeat => ({ row: null as ApplicationRow | null, repeat })),
  ].sort((a, b) => (b.row?.date ?? b.repeat?.date ?? '').localeCompare(a.row?.date ?? a.repeat?.date ?? ''));
  const collection = job.applicantReasons;
  if (job.applicationDates === 'failed') return <p className="lo-note" role="alert">応募の記録を読み込めませんでした。<RetryApplicants id={job.hubspotId} /></p>;
  if (job.applicationDates === 'loading') return <p className="lo-note" role="status">応募を読み込んでいます…</p>;
  if (!lines.length) return <p className="lo-empty" role="status">この求人の応募の記録はまだありません。</p>;
  const reasonOf = (key: string) => {
    const picked = (collection?.selections ?? []).filter(item => item.applicant === key && selectedCategory(item) !== 'unset').map(item => item.label).filter(Boolean);
    const texts = (collection?.items ?? []).filter(item => item.applicant === key && item.text.trim() && !HEARING_TEXT_SOURCES.includes(item.sourceProperty)).map(item => maskPersonalDetails(item.text));
    return [...picked, ...texts].join(' ／ ');
  };
  return <>
    {!hearing && !loading && job.hubspotId && <p className="lo-note" role="status">電話で聞いた内容を取得できませんでした。時間を置いて、もう一度開いてください。</p>}
    <table className="lo-applicants" aria-label="応募の一覧"><thead><tr><th scope="col">応募日</th><th scope="col">性別・年齢</th><th scope="col">住まい</th><th scope="col">応募媒体</th><th scope="col">応募理由</th><th scope="col">電話ヒアリング</th></tr></thead>
      <tbody>{lines.map(({ row, repeat }) => {
        if (!row) return repeat ? <tr key={`repeat-${repeat.key}-${repeat.date ?? ''}`} className="lo-repeat"><td>{repeat.date ? md(repeat.date) : '日付なし'}</td><td colSpan={5}>同じ方の2回目以降の応募（数に入れません）{repeat.firstDate ? `。この方の記録は${md(repeat.firstDate)}の応募にまとめています。` : ''}</td></tr> : null;
        const reason = reasonOf(row.key);
        const card = hearing?.items.find(item => item.applicant === row.key);
        const open = openKey === row.key;
        return <Fragment key={row.key}>
          <tr id={`application-${row.key}`} className={open ? 'lo-open-row' : undefined}>
            <td><button type="button" className="jc-open" aria-expanded={open} onClick={() => { onToggle(open ? null : row.key); }}>{row.date ? md(row.date) : '日付なし'}<span aria-hidden="true">{open ? ' ▲' : ' ▼'}</span></button></td>
            <td>{[row.gender, row.age].filter(Boolean).join('・') || '—'}</td><td>{[row.prefecture, row.municipality].filter(Boolean).join('') || '—'}</td>
            <td>{card?.media ?? row.media ?? '—'}</td>
            <td className={reason ? undefined : 'lo-quiet'}>{reason || '記録なし'}</td><td className={card ? undefined : 'lo-quiet'}>{hearing ? card ? 'あり' : 'なし' : '—'}</td></tr>
          {open && <tr className="lo-detail-row"><td colSpan={6}><ApplicationDetails job={job} row={row} hearing={hearing} loading={loading} onShowHearing={onShowHearing} /></td></tr>}
        </Fragment>;
      })}</tbody></table></>;
}

/** 掲載日数。開始日から終了日（掲載中なら今日）まで、両端を含む。終了日は公開終了に変わった日（12-04 決定）。 */
export function listingDays(start: string | null, end: string | null, today: string, ended = false): { days: number | null; text: string } | null {
  if (!start) return null;
  const md = (date: string) => date.slice(0, 10).replace(/-/g, '/');
  // 掲載終了なのに終了日が分からないときは、日数を出さずに終了だけ伝える。
  if (ended && !end) return { days: null, text: `${md(start)}〜（掲載終了・終了日の記録なし）` };
  // 今日より後の終了日は予定日なので、まだ掲載中として数える。
  if (end && end.slice(0, 10) > today) end = null;
  const last = end ?? today;
  if (last < start) return null;
  return { days: daysBetween(start, last) + 1, text: end ? `${md(start)}〜${md(end)}（掲載終了）` : `${md(start)}〜 掲載中` };
}

/**
 * 見出しの掲載終了日。HubSpot の掲載終了日が空でも、状況の履歴で最後の動きが「掲載を終了」ならその日。
 * 最後の動きが開始・復活なら null（掲載中）。
 */
export function endedOnFromEvents(endedOn: string | null, events: readonly ListingEvent[], today: string = todayJst()): string | null {
  // HubSpot の終了日が今日より後なのは予定日（公開終了日時）で、まだ終わっていない。終了日として使わない。
  if (endedOn && endedOn.slice(0, 10) <= today) return endedOn;
  const lastMove = events.filter(event => event.kind === 'start' || event.kind === 'end' || event.kind === 'revive').reduce<ListingEvent | null>((latest, event) => latest === null || event.date >= latest.date ? event : latest, null);
  return lastMove?.kind === 'end' ? lastMove.date.slice(0, 10) : null;
}

export function ListingOverview({ job, events, billing, market, selectedId, onSelect, onCompare, onOpenDrawer, tasks, marketSlot, contentSlot, pane: paneProp, onPaneChange }: Props) {
  const [ownPane, setOwnPane] = useState<ListingPane>('summary');
  const pane = paneProp ?? ownPane;
  const hearing = usePhoneHearing(job);
  const asOf = applicationsCutoffDate(job);
  const listingStart = events.find(event => event.kind === 'start')?.date ?? null;
  const selected = events.find(event => event.id === selectedId && event.kind !== 'application') ?? null;
  const lifeline = useMemo(() => buildLifeline(job, events, billing), [job, events, billing]);
  // 比べる線は、HubSpot の求人だけ（操作デモの求人は読まない）。推移タブの中で読む。
  const benchTarget = job.dataSource === 'hubspot' && job.hubspotId ? { listing: job.hubspotId } : null;
  // 同じ方の2回目以降の応募は件数に入れない。
  const applicantTotal = job.applicationRows?.length ?? 0;
  const card = useRef<HTMLElement | null>(null);
  useEffect(() => { card.current?.scrollIntoView({ block: 'nearest' }); }, [selectedId, pane]);
  const [openKey, setOpenKey] = useState<string | null>(null);
  const [hearingOpen, setHearingOpen] = useState(false);
  // ヒアリングの記録から一覧のその応募へ戻る。
  const toApplication = (key: string) => {
    setOpenKey(key);
    requestAnimationFrame(() => { document.getElementById(`application-${key}`)?.scrollIntoView({ block: 'center' }); });
  };
  // 一覧の応募からヒアリングの記録のその人へ移る。
  const showHearing = (applicant: string) => {
    setHearingOpen(true);
    requestAnimationFrame(() => { const target = document.getElementById(`hearing-${applicant}`); target?.scrollIntoView({ block: 'center' }); target?.focus(); });
  };
  const phonePanel = <PhoneHearingContent bare applicationRows={job.applicationRows ?? []} onApplication={toApplication} {...hearing} />;
  const hearingSummary = hearing.data ? `記録あり ${String(hearing.data.items.length)}件 ／ 応募 ${String(hearing.data.total_applicants)}件` : '聞き取った内容と通話の記録';
  const isCompetitor = selected?.kind === 'competitor';
  const competitorEntry = selected && isCompetitor ? job.competitorMonthly?.find(entry => entry.month === selected.competitorMonth) : undefined;
  let detail: ReactNode = null;
  if (selected) {
    const event = selected;
    const counts = eventCounts(job, event, asOf, listingStart);
    const checks = isCompetitor ? [] : eventChecks(event, events, billing, market, asOf);
    // 前と後の日数が違うと、件数の差は短い方が少なく出るので出さない。
    const unequal = counts.before !== null && counts.after !== null && counts.beforeDays !== counts.afterDays;
    const diff = counts.before !== null && counts.after !== null && !unequal ? counts.after - counts.before : null;
    const shortSide = unequal ? counts.afterDays < counts.beforeDays ? '後' : '前' : '';
    const partial = [counts.before !== null && counts.beforeDays < 28 ? `前は掲載後${String(counts.beforeDays)}日分` : '', counts.after !== null && counts.afterDays < 28 ? `後は${String(counts.afterDays)}日分` : ''].filter(Boolean).join('・');
    detail = <article ref={card} className={`lo-event lo-open lo-kind-${event.kind}`} aria-label="出来事の詳細">
      <div className="lo-event-head">
        <span className="lo-num">{event.n}</span>
        <span className="lo-date">{md(event.date)}</span>
        <span className="lo-title"><small className="lo-kind">{KIND_LABEL[event.kind]}</small>{event.title}{isCompetitor && <small className="lo-attrs">{event.summary}</small>}</span>
        {isCompetitor ? <span /> : <span className="lo-result"><strong>{resultText(event, counts, job.overallApplications ? undefined : noApplicationDatesText(job))}</strong>{diff !== null && <small>差 {diff > 0 ? '+' : diff < 0 ? '−' : '±'}{Math.abs(diff)} 件{partial ? `（${partial}）` : ''}</small>}{unequal && <small data-testid="event-no-diff">{shortSide === '後' ? '後の期間がまだ短い' : '前の期間が短い'}ため差は出していません（前 {String(counts.beforeDays)} 日・後 {String(counts.afterDays)} 日）</small>}{diff === null && !unequal && partial && <small>{partial}</small>}</span>}
        <button type="button" className="jc-open lo-caret" onClick={() => { onSelect(null); }}>閉じる ▲</button>
      </div>
      {isCompetitor ? <div className="lo-event-body">{competitorEntry ? <CompetitorMonthDetails entry={competitorEntry} /> : <p className="lo-summary">この月の記録を読めませんでした。</p>}</div> : <div className="lo-event-body">
        <p className="lo-summary lo-changed"><strong>変えた中身：</strong>{event.summary}</p>
        <EventCostTable event={event} counts={counts} costs={eventCosts(event, counts, billing)} asOf={asOf} />
        <ul className="lo-checks" aria-label="ほかに応募を動かしそうなこと">
          {checks.map(check => <li key={check.key}><span className={`lo-mark lo-mark-${check.mark}`}>{check.markLabel}</span><strong>{check.label}</strong><span>{check.text}</span></li>)}
        </ul>
        <div className="lo-actions">
          {event.versionId && <button type="button" className="jc-button" onClick={() => { onCompare(event.previousVersionId ?? undefined, event.versionId ?? undefined); }}>この出来事の前と後の全文を比べる</button>}
          <button type="button" className="jc-button" onClick={() => { onOpenDrawer('who', event); }}>応募者・応募理由の前後を見る</button>
          <button type="button" className="jc-button" onClick={() => { onOpenDrawer('billing', event); }}>課金・クリックの実績を見る</button>
          <button type="button" className="jc-button" onClick={() => { onOpenDrawer('market', event); }}>市場の推移を見る</button>
        </div>
      </div>}
    </article>;
  }
  const move = (next: ListingPane) => { setOwnPane(next); onPaneChange?.(next); };
  const days = listingDays(job.listingStartedOn ?? listingStart, endedOnFromEvents(job.listingEndedOn ?? null, events), todayJst(), publicationLabel(job.listingPublicationStatus ?? null) === '掲載終了');
  return <div className="lo-main">
    {tasks && <ListingTaskPanels options={tasks} />}
    {days && <p className="lo-days"><strong>{days.days === null ? '掲載日数 不明' : `掲載日数 ${String(days.days)}日`}</strong><span>{days.text}</span></p>}
    <div className="lo-tabs" role="tablist" aria-label="求人のページの見出し">
      {PANES.map(item => <button key={item.key} type="button" role="tab" id={`lo-tab-${item.key}`} aria-selected={pane === item.key} aria-controls={`lo-panel-${item.key}`} tabIndex={pane === item.key ? 0 : -1}
        onKeyDown={event => { if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') { event.preventDefault(); const at = PANES.findIndex(entry => entry.key === item.key); const next = PANES[(at + (event.key === 'ArrowRight' ? 1 : PANES.length - 1)) % PANES.length]; if (next) { move(next.key); document.getElementById(`lo-tab-${next.key}`)?.focus(); } } }}
        onClick={() => { move(item.key); }}>{item.label}{item.key === 'applicants' && applicantTotal > 0 && <small>{applicantTotal}</small>}</button>)}
    </div>
    <section className="lo-panel" role="tabpanel" id={`lo-panel-${pane}`} aria-labelledby={`lo-tab-${pane}`}>
      {pane === 'summary' && <ListingSummary job={job} events={events} lifeline={lifeline} benchTarget={benchTarget} onOpenTrend={eventId => { if (eventId) onSelect(eventId); move('trend'); }} />}
      {pane === 'content' && contentSlot}
      {pane === 'trend' && (events.length > 0 ? <ListingTrend lifeline={lifeline} events={events} noApplications={job.overallApplications ? null : noApplicationDatesText(job)} selectedId={selected?.id ?? null} onSelect={onSelect} detail={detail} ruleNote={<EventRules />} benchTarget={benchTarget} competitor={competitorRows(job)} /> : <><h2>出来事</h2><p className="lo-note" role="status">掲載の開始や変更の記録がないため、出来事は出せません。</p></>)}
      {pane === 'applicants' && <>
        <h2>応募者<small>{applicantTotal}件（同じ方の2回目以降は数えない）</small></h2>
        <HearingSummary data={hearing.data} loading={hearing.loading} />
        <ApplicantTable job={job} hearing={hearing.data} loading={hearing.loading} openKey={openKey} onToggle={setOpenKey} onShowHearing={showHearing} />
        <ListingReasons job={job} />
        <details className="lo-hearing" open={hearingOpen} onToggle={event => { setHearingOpen(event.currentTarget.open); }}><summary>電話ヒアリングの記録<span>{hearingSummary}</span></summary>{phonePanel}</details>
      </>}
      {pane === 'market' && marketSlot}
    </section>
  </div>;
}
