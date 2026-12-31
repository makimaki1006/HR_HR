import { HoujinView } from './HoujinView';
import { ApplyReasonCrosstab } from './ApplyReasonCrosstab';
import { ConsultantMenu, ConsultantMenuHeader } from './ConsultantMenu';
import { ConsultantRisk } from './ConsultantRisk';
import { WeeklyReview } from './WeeklyReview';
import { UnlinkedMtg } from './UnlinkedMtg';
import { ApplicantReports } from './ApplicantReports';
import { useConsultingTester, useNavAdmin } from '../../shell/consultingTester';
import { DealBoard } from './DealBoard';
import { ListingBoard, ListingTabs } from './ListingBoard';
import { ReportSlides } from './ReportSlides';
import { BackLink } from './Pressable';
import { crumbAction, dealBackTarget, originLabel, originOf, originView } from './origin';
import { parseReportTarget } from './reportSlidesLoad';
import { detailQueryKeys, knownDealName, navigateJobCopy, rememberDealName, reportUrl, updateJobCopyQuery, useJobCopySearch } from './navigation';
import type { ListingNavigation } from './ListingPopup';
import { listingRecord, publicationLabel } from './hubspotListings';
import type { HubSpotListing } from './hubspotListings';
import { ListingGist, ListingPopup } from './ListingPopup';
import { FullTextCompareDialog } from './FullTextCompareDialog';
import { DealComparison } from './DealComparison';
import type { DealSelection } from './hubspotListings';
import { ManualDraftEditor } from "./ManualDraftEditor";
import { downloadHrhackerCsv } from "../jobgen/csv";
import { DraftReview } from './DraftComparison';
import { ColumnComparison, compareColumns } from './ColumnComparison';
import { draftVersion } from './hubspotListings';
import type { DraftSnapshot } from '../../generated/DraftSnapshot';
import { JobCopySidebar, useJobCopySidebar } from './JobCopySidebar';
import { clearPendingMoreAction, peekPendingMoreAction, useRegisterMoreActions } from './MoreMenu';
import { JobCopyHome } from './JobCopyHome';
import { CompanyView } from './CompanyView';
import { SidebarDeals, sidebarMode } from './SidebarContext';
import { loadCompanyDeals } from './companyDeals';
import { Breadcrumbs } from './Breadcrumbs';
import { buildCrumbs, readTrail, trailAt, writeTrail } from './trail';
import type { Level, Trail, TrailNames } from './trail';
import { JobCopyBody } from './JobCopyBody';
import { loadApplicationDates, RETRY_APPLICANTS_EVENT } from './listingApplicationDates';
import type { LoadedApplications } from './listingApplicationDates';
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties } from 'react';
import type { ChangeEvent } from 'react';
import { jobs } from './data';
import type { CopyVersion, JobCopyRecord } from './data';
import { compareCopy, markInlineChanges } from './diff';
import { compareImages, compareImageBytes, referenceImages, imagesByVersion } from './images';
import { airworkEmptyMessage, airworkImageReason } from './images';
import { ImageGallery } from './ImageGallery';
import { MediaCaptureImport } from './MediaCaptureImport';
import { ApplicantComposition } from './ApplicantComposition';
import { HrhPerformance } from './HrhPerformance';
import { MarketContext } from './MarketContext';
import type { IndeedTitleChange } from './MarketOccupationSlot';
import type { CompetitorMonth } from '../../generated/CompetitorMonth';
import { ApplicationTrend } from './ApplicationTrend';
import { MarketFactors } from './MarketFactors';
import { ApplicantReasonReview } from './ApplicantReasonReview';
import { JobFeatureTabs, JobFeaturePanel, featureFocusId, jobFeatureGroups, jobFeatureMenu } from './JobFeatureTabs';
import type { JobFeature } from './JobFeatureTabs';
import { ReverseSearch } from './ReverseSearch';
import { BillingImportPanel } from './BillingImportPanel';
import { JobCopyDataImport } from './JobCopyDataImport';
import type { BillingPeriod } from './billingTypes';
import { AbComparison } from './AbComparison';
import { ConsultantReview } from './ConsultantReview';
import { ReceivedTextSaver } from './ReceivedTextSaver';
import { HubSpotReadPanel } from './HubSpotReadPanel';
import { RikuroziDraftPanel } from './RikuroziDraftPanel';
import { TransferDraftPanel } from './TransferDraftPanel';
import { HubSpotListingsPanel } from './HubSpotListingsPanel';
import { loadCompany, loadVersions, peekCompany, prefetchNeighbors } from './listingDetailCache';
import { HUBSPOT_BODY_SOURCE } from './liveApplications';
import { JobTimeline } from './JobTimeline';
import { parseListingStatus, withPublicationFor } from './mediaPublication';
import { JobOverview } from './JobOverview';
import { OccupationBulk } from './OccupationBulk';
import { MarketCacheContext } from './marketSource';
import type { MarketCache } from './marketSource';
import { billingEntries, billingEntriesByJob, realBilling } from './timelineModel';
import { DetailBand, MarketNowBar } from './DetailBand';
import { ListingParents } from './ListingParents';
import { CompetitorHistory } from './CompetitorHistory';
import { ListingAnalysisLink, ListingTaskButtons } from './ListingTasks';
import type { ListingTask, ListingTaskOptions } from './ListingTasks';
import { ListingOverview, endedOnFromEvents, useListingMarket } from './ListingOverview';
import type { ListingDrawerKind, ListingPane } from './ListingOverview';
import { ListingDrawer } from './ListingDrawer';
import { buildListingEvents, eventCounts, listingPeriodOf, md } from './listingEventsModel';
import type { ListingEvent } from './listingEventsModel';
import { applicationsCutoffDate } from './detailBandModel';
import type { BillingEntry } from './timelineModel';
import type { ConsultantDraft } from './ConsultantReview';
import { apiGet } from '../../api/client';
import { parseRealMoc } from './realMoc';
import { applicationCountLabel, orderJobs } from './jobList';
import type { JobListOrder } from './jobList';
import { snapshotErrorGuidance, SnapshotErrorNotice } from './SnapshotErrorNotice';
import type { SnapshotErrorGuidance } from './SnapshotErrorNotice';
import { applicationsOutsideTimeline, jobApplicationTotal, linkedApplicationCount, noLinkedApplicationsMessage, unmatchedApplicationCount } from './applicationCountsModel';
import { InfoTip } from './InfoTip';
import { formatDateJst, formatDateTimeJst, joinPresent, plainWording } from './format';

/** 掲載開始日の1文。上の帯と同じ日（出来事の「掲載を開始」の日）を使い、分からないときだけ「不明」。 */
const listingStartSentence = (listingStart: string | null) => listingStart ? `掲載開始日は${formatDateJst(listingStart, '不明')}です。` : '掲載開始日は不明です。';
import { AssumptionsNote } from './AssumptionsNote';
import { DUMMY_BILLING_ENABLED } from './dummyBilling';
import './job-copy.css';

const statusLabels = { initial: '過去の本文がないため比較できません', unchanged: '前の本文と同じ', changed: '前の本文から内容が変わっています', unavailable: '本文を読めていないため比較できません' };
const certaintyLabels = { confirmed: '確定', estimated: '推定', unknown: '不明' };
const date = (value: string) => formatDateTimeJst(value, '日時不明');
const published = (job: JobCopyRecord) => job.versions.filter(version => version.kind === 'published');
const latest = (job: JobCopyRecord) => published(job).at(-1);
const versionImages = (version: CopyVersion | undefined) => version ? version.images ?? imagesByVersion[version.id] : undefined;
const changeStatus = (job: JobCopyRecord) => {
  const versions = published(job);
  // 求人票の本文（全文）を初めて記録した版は、比べる前の全文が無い。
  if (versions.at(-1)?.fullBodyStart) return 'initial';
  return compareCopy(versions.at(-2)?.body ?? null, versions.at(-1)?.body ?? null).status;
};

/** 横から出る詳細の先頭に出す、どの出来事の前後かの説明。 */
function drawerContext(job: JobCopyRecord, event: ListingEvent, events: readonly ListingEvent[], kind: string): string {
  const counts = eventCounts(job, event, applicationsCutoffDate(job), events.find(item => item.kind === 'start')?.date ?? null);
  const numbers = counts.after === null ? '' : event.kind === 'start' || counts.before === null ? `最初の4週の応募は ${String(counts.after)} 件。` : `前の4週 ${String(counts.before)} 件 → 後の4週 ${String(counts.after)} 件。`;
  return `${String(event.n)}. ${md(event.date)} ${event.title}。${numbers}${kind === 'billing' ? '下は期間ごとの課金・クリックです。この出来事の日付の前後で見比べてください。' : kind === 'who' && event.versionId && event.previousVersionId ? '下の構成は、この出来事の前の本文と後の本文で比べています。' : ''}`;
}

function ApplicationSummary({ job, version, live = false, listingStart = null }: { job: JobCopyRecord; version: CopyVersion; live?: boolean; listingStart?: string | null }) {
  if (version.kind === 'ai_draft') return <div className="jc-notice">{version.draft?.manual_edit ? '未掲載の手直し案です。' : '未掲載のAI案です。'}応募実績には対応させていません。</div>;
  if (version.applications === null) return <p className="jc-notice">この本文に対応する応募の数を読めませんでした（0件ではありません）。{listingStartSentence(listingStart)}</p>;
  const unmatched = unmatchedApplicationCount(job);
  return <section className="jc-applications" aria-label="本文ごとの応募状況">
    <div className="jc-period"><strong>この文面に対応する応募</strong><span>{version.publishedFrom ? date(version.publishedFrom) : '開始不明'} → {version.publishedUntil ? date(version.publishedUntil) : '終了未確認'} · 期間{certaintyLabels[version.certainty]}</span></div>
    {linkedApplicationCount(version) === 0 && <p className="jc-no-linked" role="status">{noLinkedApplicationsMessage(jobApplicationTotal(job))}</p>}
    <div className="jc-counts"><div><span>応募日で結びついた応募</span><strong>{version.applications.confirmed}<small>件</small></strong></div><div><span>気づいた日の本文で数えた応募</span><strong>{version.applications.estimated}<small>件</small></strong></div><div><span>どの本文への応募か不明（求人全体）</span><strong>{unmatched ?? '—'}<small>件</small></strong><InfoTip className="jc-infotip-left" label="どんな応募か"><p>応募日が無い、または取得した本文の期間に入らない応募です。求人全体で数えた値で、応募者構成と同じ件数です。</p></InfoTip></div></div>
    {live
      ? <AssumptionsNote summary="HubSpotに記録された応募を、応募日とその日に取得した本文で突き合わせた件数です。" items={['「気づいた日の本文で数えた応募」は、掲載が変わった日が分からないため、文面の変化を確認した日の本文を基準に数えた件数です。', 'どの本文への応募か不明な件数の合計は「応募者構成」で確認できます。']} />
      : <AssumptionsNote summary="架空の件数です。" items={['「どの本文への応募か不明」は求人全体で数えた件数で、応募者構成と同じ値です。「応募日で結びついた応募」には含めません。']} />}
  </section>;
}

/** 画面の外（データ取込など）から、この求人の機能を開くための依頼。nonce が変わるたびに 1 回だけ開く。 */
export interface FeatureRequest { feature: JobFeature; nonce: number }

function CopyDetail({ job, records, comparisonSource, popupNavigation, onAdd, onDraftSaved, onIndeedTitleChanged, onCompetitorRecorded, billing, demo = false, request = null, showDummyBilling = DUMMY_BILLING_ENABLED }: { job: JobCopyRecord; records: JobCopyRecord[]; comparisonSource: 'fixed' | 'hubspot'; popupNavigation: ListingNavigation; onAdd: (version: CopyVersion) => void; onDraftSaved: (draft: DraftSnapshot, revision: string) => void; onIndeedTitleChanged: (change: IndeedTitleChange) => void; onCompetitorRecorded?: (months: CompetitorMonth[]) => void; billing?: readonly BillingEntry[] | undefined; demo?: boolean; request?: FeatureRequest | null; showDummyBilling?: boolean }) {
  const detailElement = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const scroll = detailElement.current?.closest('.jc-main');
    if (scroll) scroll.scrollTop = 0;
  }, [job.id]);
  const current = latest(job);
  const draft = job.latestDraftId ? job.versions.find(item => item.draft?.draft_id === job.latestDraftId) : undefined;
  const detailQuery = new URLSearchParams(useJobCopySearch());
  const requestedTab = detailQuery.get('feature');
  const tab: JobFeature = jobFeatureGroups.flatMap(group => group.features).find(feature => feature.id === requestedTab)?.id ?? (draft ? 'diff' : 'body');
  const [remembered, setRemembered] = useState<Partial<Record<string, JobFeature>>>({});
  // 案3-2: 主役は「週ごとの応募」と「出来事」。くわしい分析は横から出る詳細に置く。
  const [selectedEventId, setSelectedEventId] = useState<string | null>(null);
  function setDrawer(next: { kind: ListingDrawerKind; event: ListingEvent | null } | null) { updateJobCopyQuery({ drawer: next?.kind ?? null, drawerEvent: next?.event?.id ?? null, ...(next ? { analysis: null } : {}) }); }
  const otherOpen = detailQuery.get('analysis') === '1';
  const setOtherOpen = (open: boolean) => { updateJobCopyQuery({ analysis: open ? '1' : null }); };
  const eventCompare = detailQuery.get('dialog') === 'event' ? { left: detailQuery.get('compareLeft') ?? undefined, right: detailQuery.get('compareRight') ?? undefined } : null;
  const setEventCompare = (next: { left: string | undefined; right: string | undefined } | null) => { updateJobCopyQuery({ dialog: next ? 'event' : null, compareLeft: next?.left ?? null, compareRight: next?.right ?? null }); };
  const [whoSelection, setWhoSelection] = useState<[string, string] | undefined>(undefined);
  const [visited, setVisited] = useState<JobFeature[]>([]);
  const tabPrefix = useId();
  function setTab(next: JobFeature) {
    updateJobCopyQuery({ feature: next });
    const group = jobFeatureGroups.find(item => item.features.some(feature => feature.id === next));
    if (group) setRemembered(previous => ({ ...previous, [group.id]: next }));
    setVisited(previous => previous.includes(next) ? previous : [...previous, next]);
  }
  /** quiet: 横からの詳細は開かず、選んだ機能だけを覚える（求人を開いたときの「本文を見せる」依頼）。 */
  function openFeatureFromContent(next: JobFeature, quiet = false) {
    updateJobCopyQuery({ feature: next, ...(quiet ? {} : { analysis: '1', drawer: null, drawerEvent: null }) }, quiet ? 'replace' : 'push');
    setVisited(previous => previous.includes(next) ? previous : [...previous, next]);
    if (quiet) return;
    requestAnimationFrame(() => { document.getElementById(featureFocusId(tabPrefix, next))?.focus(); });
  }
  const handledRequest = useRef<number | null>(null);
  useEffect(() => {
    if (!request || handledRequest.current === request.nonce) return;
    handledRequest.current = request.nonce;
    // 求人を開いたときの「本文・案を見せる」依頼では、横からの詳細を自動で開かない（最初の画面は出来事のまま。ページが操作できなくなるため）。
    openFeatureFromContent(request.feature, request.feature === 'body' || request.feature === 'diff');
    // openFeatureFromContent は毎回作り直す関数なので、依頼の nonce だけで動かす
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request]);
  const [reportDraft, setReportDraft] = useState<ConsultantDraft>({ stage: 'plan', target: 'both', fields: {}, selection: [published(job)[0]?.id ?? '', published(job)[1]?.id ?? published(job)[0]?.id ?? ''] });
  const listingPopupOpen = detailQuery.get('popup') === 'listing';
  const setListingPopupOpen = (open: boolean) => { updateJobCopyQuery({ popup: open ? 'listing' : null }); };
  const [selected, setSelected] = useState(current?.id ?? '');
  const [editing, setEditing] = useState<CopyVersion | null>(null);
  // 「この求人でやること」で開いている札（求人ごと）。
  const [pane, setPane] = useState<ListingPane>('summary');
  const [taskState, setTaskState] = useState<{ jobId: string; task: ListingTask | null }>({ jobId: job.id, task: null });
  const task = taskState.jobId === job.id ? taskState.task : null;
  const setTask = (next: ListingTask | null) => { setTaskState({ jobId: job.id, task: next }); };
  const [before, setBefore] = useState(draft ? current?.id ?? '' : published(job).at(-2)?.id ?? current?.id ?? '');
  const [after, setAfter] = useState(draft?.id ?? current?.id ?? '');
  const [incoming, setIncoming] = useState('');
  const [source, setSource] = useState('外部文面の貼り付け');
  const [message, setMessage] = useState('');
  const [reading, setReading] = useState(false);
  const [readError, setReadError] = useState('');
  const [compared, setCompared] = useState(false);
  const [diffLimit, setDiffLimit] = useState(300);
  const [changesOnly, setChangesOnly] = useState(false);
  const fullTextOpen = detailQuery.get('dialog') === 'full';
  const setFullTextOpen = (open: boolean) => { updateJobCopyQuery({ dialog: open ? 'full' : null }); };
  const bandCompareOpen = detailQuery.get('dialog') === 'band';
  const setBandCompareOpen = (open: boolean) => { updateJobCopyQuery({ dialog: open ? 'band' : null }); };
  const version = job.versions.find(item => item.id === selected) ?? current;
  const left = job.versions.find(item => item.id === before);
  const right = job.versions.find(item => item.id === after);
  const comparedDraft = right?.draft ?? left?.draft;
  const columnResult = comparedDraft ? compareColumns(left?.comparisonBody ?? left?.body ?? null, right?.comparisonBody ?? right?.body ?? null, left?.draft?.row ?? (left?.id === current?.id ? job.currentDraftRow : undefined), right?.draft?.row ?? (right?.id === current?.id ? job.currentDraftRow : undefined)) : null;
  const result = columnResult ?? compareCopy(left?.body ?? null, right?.body ?? null);
  const imageResult = compareImages(referenceImages(left), referenceImages(right));
  const imageBytes = compareImageBytes(versionImages(left), versionImages(right), left?.historicalImageBytesAvailable, right?.historicalImageBytesAvailable);
  const incomingResult = compareCopy(current?.body ?? null, incoming);
  const markedLines = markInlineChanges(result.lines);
  const diffLines = changesOnly ? markedLines.filter(line => line.kind !== 'same') : markedLines;
  const changedLines = result.lines.filter(line => line.kind !== 'same').length;
  const imageReferenceLabel = imageResult.status === 'unknown' ? '比較する画像を読めていないため比べられません' : imageResult.status === 'same_reference' ? '同じ画像・同じ並び順' : `追加${String(imageResult.added.length)}点・削除${String(imageResult.removed.length)}点${imageResult.reordered ? '・並び順の変更' : ''}`;
  const imageBytesLabel = imageBytes === 'unknown' ? '画像の中身を確認できません' : imageBytes === 'same_files' ? '画像の中身は同じ' : imageBytes === 'changed_files' ? '画像の中身が変わっています' : '両方とも画像なし';
  const imageBytesHelp = imageBytes === 'unknown' ? '比べる画像の元ファイルが保存されていないため、中身までは比べていません。' : imageBytes === 'changed_files' ? '保存した画像ファイルの中身が違います。同じ絵柄でも、画質や大きさを変えただけで「変わった」になります。' : imageBytes === 'same_files' ? '保存した画像ファイルの中身が同じです。' : '';
  const pastImagesMissing = left?.historicalImageBytesAvailable === false || right?.historicalImageBytesAvailable === false;

  async function readFile(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) return;
    setReadError(''); setCompared(false); setReading(true); setMessage('');
    try {
      if (file.size > 200_000) throw new Error('200KB以下のUTF-8テキストを選んでください。');
      if (!file.name.toLowerCase().endsWith('.txt')) throw new Error('.txtのファイルだけ読み込めます。CSVの読み込みにはまだ対応していません。');
      const body = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
      setIncoming(body); setSource(file.name);
    } catch (error) {
      setIncoming(''); setReadError(error instanceof Error ? error.message : 'テキストを読み込めませんでした。');
    } finally { setReading(false); event.target.value = ''; }
  }

  function addObservation() {
    if (!compared || incomingResult.status === 'unavailable') return;
    if (incomingResult.status === 'unchanged') {
      setMessage('本文に変更がないことをデモで確認しました。新しい本文は作りません。この確認は保存されません。');
      return;
    }
    const now = new Date().toISOString();
    const newVersion: CopyVersion = { id: `demo-received-${crypto.randomUUID()}`, label: `確認待ちの文面 ${String(job.versions.filter(item => item.kind === 'received').length + 1)}`, observedAt: now,
      certainty: 'unknown', kind: 'received', source: source.trim() || '受信元未指定', body: incoming,
      applications: null, note: '外部文面の受領のみ。媒体での更新・掲載は未確認。応募の数は読めていません。' };
    onAdd(newVersion); setSelected(newVersion.id); setBefore(current?.id ?? ''); setAfter(newVersion.id); openFeatureFromContent('body');
    setMessage('確認待ちの文面として画面内のデモ履歴に追加しました。媒体での掲載確認・HubSpot保存は行っていません。');
  }

  const realBillingEntries = useMemo(() => realBilling(billingEntries(job, billing, { dummy: false })), [job, billing]);
  const listingEvents = useMemo(() => buildListingEvents(job, realBillingEntries), [job, realBillingEntries]);
  const kind = detailQuery.get('drawer');
  const drawer = kind === 'who' || kind === 'market' || kind === 'billing' ? { kind, event: listingEvents.find(event => event.id === detailQuery.get('drawerEvent')) ?? null } : null;
  const listingMarket = useListingMarket(job, demo ? 'demo' : 'api');
  const listingPeriod = useMemo(() => listingPeriodOf(listingEvents), [listingEvents]);
  // 上の帯の「最新の変更」は、応募を除いたいちばん新しい出来事。
  const latestChange = [...listingEvents].reverse().find(event => event.kind !== 'application' && event.kind !== 'competitor') ?? null;
  const canStartEdit = Boolean(job.canWriteDrafts && current?.body && editing === null);
  const tester = useConsultingTester();
  const rikuroziReady = job.id.startsWith('hubspot-history-') && job.media === 'HRハッカー' && Boolean(job.hubspotId);
  const fromHubSpot = job.id.startsWith('hubspot-history-') && current?.source !== 'HubSpotの現在の本文';
  const versionInfo = current ? { label: current.label, detail: <><p>{fromHubSpot ? 'HubSpotに記録された日時' : '本文を確認した日時'}：{date(current.observedAt)}</p><p>{current.source === 'HubSpotの現在の本文' ? '今回本文を確認した日時です。本文が記録された日時は不明です。' : job.id.startsWith('hubspot-history-') ? '本文がHubSpotに記録された日時です。' : 'ファイルの本文を確認した日時です。'}{listingStartSentence(listingPeriod.start)}</p></> } : null;
  const tasks: ListingTaskOptions = {
    active: task, onChange: setTask,
    edit: {
      disabled: job.hubspotId ? null : 'HubSpot の求人と結び付いた求人だけで使えます',
      onOpen: () => { if (!editing && current && canStartEdit) { setEditing(current); setTab('body'); requestAnimationFrame(() => { document.getElementById('jc-manual-editor')?.scrollIntoView({ block: 'start' }); }); } },
      panel: <>
        {!current?.body && <p>今の本文が取れていないため、手直しを保存できません。求人を読み込み直して内容を確認してください。</p>}
        {!job.canWriteDrafts && <p>案を保存する権限または利用設定がありません。</p>}
        <div className="jc-flow-actions">{!editing && <button className="jc-button" disabled={!canStartEdit} onClick={() => { if (current) { setEditing(current); setTab('body'); } }}>今の文面を手直しする</button>}{draft && <button className="jc-button" disabled={!job.canWriteDrafts || !current?.body || editing?.id === draft.id} onClick={() => { setEditing(draft); setTab('body'); }}>保存済みの案を手直しする</button>}<button className="jc-button" onClick={() => { setBefore(current?.id ?? ''); setAfter(draft?.id ?? current?.id ?? ''); openFeatureFromContent('diff'); }}>今の文面と案を比べる</button>{draft?.draft?.review_status === 'adopted' && <button className="jc-button" onClick={() => { setSelected(draft.id); openFeatureFromContent('body'); }}>採用した案を求人票で見る</button>}</div>
        {editing && current && <div id="jc-manual-editor"><ManualDraftEditor key={editing.id} job={job} current={current} base={editing} onCancel={() => { setEditing(null); }} onSaved={(saved, revision) => { onDraftSaved(saved, revision); setEditing(null); setBefore(current.id); setAfter(`hubspot-draft-${saved.draft_id}`); openFeatureFromContent('diff'); }} /></div>}
      </>,
    },
    rikurozi: {
      disabled: rikuroziReady ? null : 'HRハッカーの求人だけで作れます',
      panel: rikuroziReady && job.hubspotId ? <RikuroziDraftPanel listingId={job.hubspotId} /> : null,
    },
    ...(tester ? { transfer: {
      disabled: rikuroziReady ? null : 'HRハッカーの求人だけで作れます',
      panel: rikuroziReady && job.hubspotId ? <TransferDraftPanel key={job.hubspotId} listingId={job.hubspotId} /> : null,
    } } : {}),
    onAnalysis: () => { openFeatureFromContent(jobFeatureMenu.some(feature => feature.id === tab) ? tab : 'body'); },
  };
  return <article ref={detailElement} className="jc-detail" id="job-details" tabIndex={-1}>
    <DetailBand job={job} billing={realBillingEntries} listingStart={job.listingStartedOn ?? listingPeriod.start} listingEnd={endedOnFromEvents(job.listingEndedOn ?? null, listingEvents)} actions={<ListingTaskButtons options={tasks} />} lastAction={<ListingAnalysisLink options={tasks} />} latestEvent={latestChange} onOpenLatest={() => { if (latestChange) { setSelectedEventId(latestChange.id); setPane('trend'); } }} version={versionInfo}
      reportHref={job.dataSource === 'hubspot' && job.hubspotId && /^\d+$/.test(job.hubspotId) ? reportUrl({ scope: 'listing', id: job.hubspotId }) : null} bodyState={statusLabels[changeStatus(job)]} />
    <FullTextCompareDialog record={job} open={bandCompareOpen} onClose={() => { setBandCompareOpen(false); }} />
    <FullTextCompareDialog record={job} open={eventCompare !== null} onClose={() => { setEventCompare(null); }} initialLeft={eventCompare?.left} initialRight={eventCompare?.right} />
    <div className="jc-detail-cols"><div className="jc-detail-content">
    {listingPopupOpen && <ListingPopup navigation={popupNavigation} job={job} version={version} onClose={() => { setListingPopupOpen(false); }} />}
    {job.historyMayBeIncomplete && <p className="jc-notice" role="status">履歴は項目ごとに20件までの可能性があり、過去の文面がすべて含まれているとは限りません。</p>}
    {!job.hubspotId && <div className="jc-record-meta"><InfoTip className="jc-infotip-left" label="HubSpotの求人と未連携"><p>この求人は、HubSpot の求人レコードとまだつながっていません。つながると、応募の件数と HubSpot へのリンクが表示されます。</p></InfoTip></div>}
    {draft && <p className="jc-notice lo-draft-notice" role="status">確認待ちの案があります。<button type="button" className="jc-button" onClick={() => { openFeatureFromContent('diff'); }}>案の確認・比較を開く</button></p>}
    {message && <p className="jc-message" role="status">{message}</p>}
    <ListingOverview job={job} events={listingEvents} billing={realBillingEntries} market={listingMarket} selectedId={selectedEventId} onSelect={setSelectedEventId}
      onCompare={(left, right) => { setEventCompare({ left, right }); }}
      onOpenDrawer={(kind, event) => { setWhoSelection(event?.previousVersionId && event.versionId ? [event.previousVersionId, event.versionId] : undefined); setDrawer({ kind, event }); }}
      marketSlot={<div className="lo-pair"><MarketNowBar job={job} mode={demo ? 'demo' : 'api'} onIndeedTitleChanged={onIndeedTitleChanged} onOpenMarket={() => { setDrawer({ kind: 'market', event: null }); }} /><CompetitorHistory job={job} onRecorded={onCompetitorRecorded} /></div>}
      tasks={tasks} pane={pane} onPaneChange={setPane}
      contentSlot={<ListingGist job={job} version={version} onOpenListing={() => { setListingPopupOpen(true); }} onCompare={() => { setBandCompareOpen(true); }} />}
      />
    {drawer && <ListingDrawer wide={drawer.kind === 'billing'} title={drawer.kind === 'who' ? '応募者・応募理由の前後' : drawer.kind === 'market' ? '市場の推移' : '課金・クリック'} onClose={() => { setDrawer(null); }}>
      {drawer.event && <p className="lo-drawer-context">{drawerContext(job, drawer.event, listingEvents, drawer.kind)}</p>}
      {drawer.kind === 'who' && <><ApplicantComposition job={job} {...(whoSelection ? { selection: whoSelection } : {})} onSelectionChange={setWhoSelection} billing={billing} /></>}
      {drawer.kind === 'market' && <MarketContext job={job} mode={demo ? 'demo' : 'api'} view="charts" />}
      {drawer.kind === 'billing' && <HrhPerformance job={job} />}
    </ListingDrawer>}
    {otherOpen && <ListingDrawer wide title="くわしい分析" onClose={() => { setOtherOpen(false); }}>
    <JobFeatureTabs value={tab} onChange={setTab} remembered={remembered} prefix={tabPrefix} onLeaveHidden={() => { openFeatureFromContent('body'); }}>
    <JobFeaturePanel feature="timeline" active={tab === 'timeline'} prefix={tabPrefix}>{(tab === 'timeline' || visited.includes('timeline')) && <JobTimeline heading={false} job={job} billing={billing} showDummyBilling={showDummyBilling} marketMode={demo ? 'demo' : 'api'} onOpenVersion={id => { setSelected(id); openFeatureFromContent('body'); }} onCompareVersions={(from, to) => { setBefore(from); setAfter(to); openFeatureFromContent('diff'); }} />}</JobFeaturePanel>
    <JobFeaturePanel feature="applications" active={tab === 'applications'} prefix={tabPrefix}>{tab === 'applications' && <ApplicationTrend job={job} />}</JobFeaturePanel>
    <JobFeaturePanel feature="applicants" active={tab === 'applicants'} prefix={tabPrefix}>{(tab === 'applicants' || visited.includes('applicants')) && <ApplicantComposition job={job} includeReasons={false} billing={billing} />}</JobFeaturePanel>
    <JobFeaturePanel feature="reasons" active={tab === 'reasons'} prefix={tabPrefix}>{(tab === 'reasons' || visited.includes('reasons')) && <ApplicantReasonReview job={job} view={detailQuery.get('reasonView') === 'changes' ? 'changes' : 'compare'} onViewChange={next => { updateJobCopyQuery({ reasonView: next === 'changes' ? 'changes' : null }); }} onOpenFactors={() => { openFeatureFromContent('factors'); }} />}</JobFeaturePanel>
    <JobFeaturePanel feature="ab" active={tab === 'ab'} prefix={tabPrefix}>{(tab === 'ab' || visited.includes('ab')) && <AbComparison key={job.id} job={job} records={records} source={comparisonSource} />}</JobFeaturePanel>
    <JobFeaturePanel feature="performance" active={tab === 'performance'} prefix={tabPrefix}>{tab === 'performance' && <HrhPerformance job={job} />}</JobFeaturePanel>
    <JobFeaturePanel feature={tab === 'market-table' ? 'market-table' : 'market'} active={tab === 'market' || tab === 'market-table'} prefix={tabPrefix}>{((tab === 'market' || visited.includes('market')) || (tab === 'market-table' || visited.includes('market-table'))) && <><MarketContext job={job} mode={demo ? 'demo' : 'api'} view={tab === 'market' ? 'charts' : tab === 'market-table' ? 'table' : 'inactive'} /></>}</JobFeaturePanel>
    {tab !== 'market-table' && <JobFeaturePanel feature="market-table" active={false} prefix={tabPrefix}>{null}</JobFeaturePanel>}
    {tab === 'market-table' && <JobFeaturePanel feature="market" active={false} prefix={tabPrefix}>{null}</JobFeaturePanel>}
    <JobFeaturePanel feature="factors" active={tab === 'factors'} prefix={tabPrefix}>{visited.includes('factors') && <MarketFactors job={job} />}</JobFeaturePanel>
    <JobFeaturePanel feature="report" active={tab === 'report'} prefix={tabPrefix}>{tab === 'report' && <ConsultantReview job={job} draft={reportDraft} onDraft={setReportDraft} billing={billing} />}</JobFeaturePanel>
    <JobFeaturePanel feature="body" active={tab === 'body'} prefix={tabPrefix}><div className="jc-history-layout">
      <aside className="jc-history"><h2>文面のタイムライン</h2><p className="jc-muted">日時を選ぶと本文が開きます</p>
        {(() => {
          // どの本文でも同じ「掲載開始」「記録元」は、1 件ごとに繰り返さず見出しの下に 1 回だけ出す。
          const stateOf = (item: CopyVersion) => item.kind === 'ai_draft' ? item.draft?.manual_edit ? '手直し案・未掲載' : 'AI案・未掲載' : item.publishedFrom ? '掲載を確認' : item.kind === 'published' ? listingPeriod.start ? `求人の掲載開始 ${formatDateJst(listingPeriod.start, '不明')}` : '掲載開始日は不明' : '受領・掲載未確認';
          const items = [...job.versions].reverse();
          const states = new Set(items.map(stateOf));
          const sources = new Set(items.map(item => plainWording(item.source)));
          const commonState = items.length > 1 && states.size === 1 ? [...states][0] : null;
          const commonSource = items.length > 1 && sources.size === 1 ? [...sources][0] : null;
          return <>
            {(commonState ?? commonSource) && <p className="jc-history-common">{joinPresent([commonSource, commonState])}</p>}
            {items.map(item => <button key={item.id} className="jc-version" aria-pressed={version?.id === item.id} onClick={() => { setSelected(item.id); }}>
              <span className="jc-version-top"><strong>{item.label}</strong>{!commonState && <small>{stateOf(item)}</small>}</span>
              <time>{date(item.observedAt)}</time>{!commonSource && <span>{plainWording(item.source)}</span>}
            </button>)}
          </>;
        })()}
        {!job.versions.length && <p className="jc-empty">本文はまだ届いていません。</p>}
      </aside>
      <section className="jc-reading">{version ? <><div className="jc-reading-title"><div><h2>{job.id.startsWith('hubspot-history-') ? version.label : `${version.label}の文面`}</h2><p className="jc-muted">{joinPresent([plainWording(version.source), date(version.observedAt)])}</p></div></div>
        {version.draft && <div className="jc-flow-actions"><button className="jc-button" disabled={!job.canWriteDrafts || !current?.body || editing !== null} onClick={() => { setEditing(version); setTask('edit'); setOtherOpen(false); requestAnimationFrame(() => { document.getElementById('jc-manual-editor')?.scrollIntoView({ block: 'start' }); }); }}>この案を手直しする</button>{version.draft.review_status === 'adopted' ? <button className="jc-button jc-primary" onClick={() => { if (version.draft) downloadHrhackerCsv(version.draft.row); }}>採用した案をHRハッカーのCSVで保存</button> : <p>比較画面で案を採用すると、HRハッカーのCSVで保存できます。</p>}</div>}
        {version.note.trim() && (job.id.startsWith('hubspot-history-') ? <details className="jc-originals"><summary>本文と画像の日時について</summary><p className="jc-notice">{plainWording(version.note)}{listingStartSentence(listingPeriod.start)}</p></details> : <p className="jc-notice">{plainWording(version.note)}</p>)}
        {version.observedPublicationStatus !== undefined && <p>媒体の求人一覧の公開状況: {publicationLabel(version.observedPublicationStatus || null)}</p>}
        {job.id.startsWith('hubspot-history-') ? <div className="jc-copy-content"><JobCopyBody body={version.body} sections={version.bodySections} /><div>{versionImages(version) === undefined && job.currentImageObservation ? <><ImageGallery title="現在取得できる掲載画像" images={job.currentImageObservation.images} /><p className="jc-muted">画像を確認した日時：{date(job.currentImageObservation.observedAt)}。この本文が記録された時点の画像は不明です。</p></> : <ImageGallery unavailableMessage={airworkImageReason(job)} emptyMessage={airworkEmptyMessage(job)} title="この本文に対応する掲載画像" images={versionImages(version)} />}</div></div> : <><ImageGallery unavailableMessage={airworkImageReason(job)} emptyMessage={airworkEmptyMessage(job)} title="この本文に対応する掲載画像" images={versionImages(version)} /><div className="jc-full-copy-heading"><h3>{version.source === HUBSPOT_BODY_SOURCE ? '仕事内容（HubSpotの現在値）' : '求人票の本文（全文）'}</h3><span>読み取り専用 · 原文の段落・改行を保持</span></div><pre className="jc-body">{version.body}</pre></>}
        {job.hubspotUrl && <a href={job.hubspotUrl} target="_blank" rel="noreferrer">HubSpotで求人レコードを開く</a>}
        {version.kind === 'received' ? <p className="jc-notice">応募の数を読めませんでした（0件ではありません）。</p> : <ApplicationSummary job={job} version={version} live={job.dataSource === 'hubspot'} listingStart={listingPeriod.start} />}
        <button type="button" className="jc-open" onClick={() => { const index = job.versions.findIndex(item => item.id === version.id); setEventCompare({ left: job.versions[index - 1]?.id ?? version.id, right: version.id }); }}>前の本文と全文を比べる ▸</button>
      </> : <div className="jc-empty"><h2>本文を読めていません</h2><p>{job.id.startsWith('hubspot-history-') ? 'この求人の文面の履歴はありません。本文は読めていません。' : '欠損を「変更なし」や「削除」と判断しません。'}</p>{job.id.startsWith('hubspot-history-') && <ImageGallery unavailableMessage={airworkImageReason(job)} title="現在取得できる掲載画像" images={job.currentImageObservation?.images} />}<button className="jc-button" onClick={() => { openFeatureFromContent('receive'); }}>外部文面を確認する</button></div>}</section>
    </div></JobFeaturePanel>
    <JobFeaturePanel feature="diff" active={tab === 'diff'} prefix={tabPrefix}>{tab === 'diff' && <section className="jc-comparison">{job.draftHistoryMayBeIncomplete && <p className="jc-notice">過去の案はすべて取得できていない可能性があります。</p>}{comparedDraft && <><DraftReview key={`${comparedDraft.draft_id}-${comparedDraft.review_status}`} job={job} draft={comparedDraft} onSaved={onDraftSaved} />{comparedDraft.review_status === 'adopted' && <button className="jc-button jc-primary" onClick={() => { setSelected(`hubspot-draft-${comparedDraft.draft_id}`); openFeatureFromContent('body'); }}>この案を求人票で見る</button>}</>}<div className="jc-compare-controls"><label>前の本文<select aria-label="前の本文" value={before} onChange={event => { setBefore(event.target.value); }}><option value="">本文なし</option>{job.versions.map(item => <option key={item.id} value={item.id}>{item.label} · {item.kind === 'ai_draft' ? item.draft?.manual_edit ? '手直し案' : 'AI案' : plainWording(item.source)}</option>)}</select></label><span aria-hidden="true">→</span><label>後の本文<select aria-label="後の本文" value={after} onChange={event => { setAfter(event.target.value); }}><option value="">本文なし</option>{job.versions.map(item => <option key={item.id} value={item.id}>{item.label} · {item.kind === 'ai_draft' ? item.draft?.manual_edit ? '手直し案' : 'AI案' : plainWording(item.source)}</option>)}</select></label><button type="button" className="jc-button" onClick={() => { setFullTextOpen(true); }}>全文を比べる</button></div>
      <FullTextCompareDialog record={job} open={fullTextOpen} onClose={() => { setFullTextOpen(false); }} initialLeft={before} initialRight={after} />
      <section className="jc-comparison-overview" aria-label="比較結果の要約"><div><span>本文・募集条件</span><strong>{columnResult && (result.status === 'changed' || result.status === 'unchanged') ? result.status === 'changed' ? '変更あり' : '変更なし' : statusLabels[result.status]}</strong><small>追加{result.lines.filter(line => line.kind === 'added').length}行・削除{result.lines.filter(line => line.kind === 'removed').length}行</small></div><div><span>画像の差し替え・並び順</span><strong>{imageReferenceLabel}</strong></div><div><span>画像の中身</span><strong>{imageBytesLabel}</strong>{imageBytesHelp && <small>{imageBytesHelp}</small>}</div></section>
      <nav className="jc-comparison-jumps" aria-label="差分の確認箇所"><a href="#job-copy-text-diff">本文の差分へ</a><a href="#job-copy-image-diff">画像の比較へ</a></nav>
      <section className="jc-image-comparison" id="job-copy-image-diff" aria-label="画像の差分"><h2>掲載画像の比較</h2><p className="jc-notice">{imageResult.status === 'unknown' ? '前の本文または後の本文の画像を読めていないため、画像が変わったかどうかは分かりません。' : imageResult.status === 'same_reference' ? '同じ画像が同じ順に並んでいます。' : `画像の差し替え：追加${String(imageResult.added.length)}点・削除${String(imageResult.removed.length)}点${imageResult.reordered ? '・並び順の変更あり' : ''}`}{pastImagesMissing ? '過去の時点の画像は保存されていないため、当時の画像の中身は確認できません。' : ''}</p>
        <div className="jc-image-compare-grid"><ImageGallery title="前の本文の画像" images={versionImages(left)} marks={imageResult.removed.map(image => image.url)} /><ImageGallery title="後の本文の画像" images={versionImages(right)} marks={imageResult.added.map(image => image.url)} /></div>
        <p className="jc-muted">操作デモの画像は架空のイラスト、媒体から取り込んだ求人の画像は媒体から取得した実画像です。過去の画像がない場合、画像が変わったかどうかは不明です。</p>
      </section>
      <h2 className="jc-text-diff-heading" id="job-copy-text-diff">本文・募集条件の比較</h2>
      {!columnResult && <label className="jc-diff-toggle"><input type="checkbox" checked={changesOnly} onChange={event => { setChangesOnly(event.target.checked); setDiffLimit(300); }} />変更箇所だけを表示（追加・削除{changedLines}行）</label>}
      <div className="jc-diff-summary"><strong>本文：{columnResult && (result.status === 'changed' || result.status === 'unchanged') ? result.status === 'changed' ? '変更あり' : '変更なし' : statusLabels[result.status]}</strong><span><i className="jc-added-key" />追加 <i className="jc-removed-key" />削除 · {columnResult ? "変わった項目を示し、文字・数字の違いは濃い色で示します" : "行ごとに比べ、行の中で変わった文字・数字は濃い色で示します"}</span></div>
      {changesOnly && !diffLines.length && result.status !== 'unavailable' && <p className="jc-notice" role="status">追加・削除された本文の行はありません。チェックを外すとすべての行を確認できます。</p>}
      {columnResult ? <ColumnComparison result={columnResult} /> : result.status === 'unavailable' ? <p className="jc-empty">後の本文がありません。変更の有無は判定できません。</p> : <><div className="jc-diff-lines" aria-label="文面の差分">{diffLines.slice(0, diffLimit).map((line, index) => <div key={index} className={`jc-diff-line jc-line-${line.kind}`}><span className="jc-line-mark" aria-label={line.kind === 'added' ? '追加' : line.kind === 'removed' ? '削除' : '変更なし'}>{line.kind === 'added' ? '+' : line.kind === 'removed' ? '−' : ' '}</span><pre>{line.segments ? line.segments.map((segment, part) => segment.changed ? line.kind === 'added' ? <ins key={part} className="jc-mark-added">{segment.text}</ins> : <del key={part} className="jc-mark-removed">{segment.text}</del> : segment.text) : line.text || ' '}</pre></div>)}</div>{diffLines.length > diffLimit && <button className="jc-button" onClick={() => { setDiffLimit(count => count + 300); }}>さらに300行を表示（全{diffLines.length}行）</button>}</>}
      <details className="jc-originals"><summary>比較する2つの求人票を見る</summary><div><section><h3>前の本文</h3><pre className="jc-body">{left?.body ?? '本文なし'}</pre></section><section><h3>後の本文</h3><pre className="jc-body">{right?.body ?? '本文なし'}</pre></section></div></details>
      <p className="jc-muted">変わった項目と内容を確認してください。案を保存しても掲載中の求人は変わりません。</p>
    </section>}</JobFeaturePanel>
    <JobFeaturePanel feature="receive" active={tab === 'receive'} prefix={tabPrefix}>{tab === 'receive' && <section className="jc-receive"><h2>届いた文面を、現在の本文と照合する</h2><p>外部で作成された文面をここへ渡します。比較する本文の入力で、求人本文の直接編集ではありません。</p>
      <div className="jc-import-options"><label className="jc-file">UTF-8テキストを読み込む<input type="file" accept=".txt,text/plain" disabled={reading} onChange={event => { void readFile(event); }} /></label><span>{reading ? '読み込み中…' : '200KBまで / CSV・HubSpot取り込みは未接続'}</span></div>
      {readError && <p className="jc-error" role="alert">{readError}</p>}
      <label>受信元・資料名<input value={source} maxLength={200} onChange={event => { setSource(event.target.value); }} /></label>
      <label>受け取った文面<textarea value={incoming} maxLength={100_000} rows={12} placeholder="求人票の外部文面を貼り付けてください" onChange={event => { setIncoming(event.target.value); setCompared(false); }} /></label>
      <ReceivedTextSaver job={job} source={source} incoming={incoming} onLoad={(loadedSource, text) => { setSource(loadedSource); setIncoming(text); setCompared(false); }} />
      <div className="jc-receive-actions"><button className="jc-button jc-primary" disabled={reading} onClick={() => { setCompared(true); }}>現在の本文と比較</button><button className="jc-button" onClick={() => { setIncoming(current?.body ?? ''); setSource('現在の本文の再取得デモ'); setCompared(false); }}>同じ文面で試す</button></div>
      {compared && <div className="jc-receive-result" role="status"><h3>{statusLabels[incomingResult.status]}</h3><p>掲載更新の確認: 未確認。判定は本文比較の結果です。</p>{incomingResult.status !== 'unavailable' && <button className="jc-button" onClick={addObservation}>{incomingResult.status === 'unchanged' ? '変更なしをデモ確認' : '確認待ちの文面としてデモ履歴に追加'}</button>}</div>}
      <p className="jc-notice">将来の文字起こし → AI文面案の生成は、タイムラインの「AI案」として接続予定です。この画面はまだAIを呼び出しません。</p>
    </section>}</JobFeaturePanel>
    </JobFeatureTabs>
    </ListingDrawer>}
    </div>
    </div>
  </article>;
}

/** 「仮の課金データを表示」の選択をブラウザごとに覚えるキー。読めない・書けないときは既定値（表示する）。 */
export const DUMMY_BILLING_STORAGE_KEY = 'jobCopy.showDummyBilling';
function readDummyBillingChoice(): boolean {
  try {
    const value = window.localStorage.getItem(DUMMY_BILLING_STORAGE_KEY);
    return value === null ? DUMMY_BILLING_ENABLED : value === '1';
  } catch { return DUMMY_BILLING_ENABLED; }
}
function writeDummyBillingChoice(value: boolean) {
  try { window.localStorage.setItem(DUMMY_BILLING_STORAGE_KEY, value ? '1' : '0'); } catch { /* 覚えられなくても表示は切り替える */ }
}

function JobCopyMain() {
  const sidebar = useJobCopySidebar();
  useEffect(() => {
    const state = window.history.state as Record<string, unknown> | null;
    window.history.replaceState({ ...state, jobCopyScroll: state?.jobCopyScroll ?? 0 }, '');
  }, []);
  const locationSearch = useJobCopySearch();
  const query = new URLSearchParams(locationSearch);
  const [initialId] = useState(query.get('job'));
  const [snapshotRequested] = useState(!query.has('listing') && query.get('demo') !== '1' && (query.get('data') === 'actual' || window.location.pathname === '/app/job-copy' || window.location.pathname === '/'));
  const [records, setRecords] = useState<JobCopyRecord[]>(snapshotRequested || query.has('listing') ? [] : jobs);
  // 応募の読み込みに失敗した求人を「もう一度読み込む」で読み直すとき、画面を読み込み中に戻す。
  useEffect(() => {
    const retry = (event: Event) => {
      const id = (event as CustomEvent<string>).detail;
      setRecords(items => items.map(item => item.hubspotId === id && item.applicationDates === 'failed' ? { ...item, applicationDates: 'loading' } : item));
    };
    window.addEventListener(RETRY_APPLICANTS_EVENT, retry);
    return () => { window.removeEventListener(RETRY_APPLICANTS_EVENT, retry); };
  }, []);
  const recordCache = useRef(new Map<string, JobCopyRecord>());
  useEffect(() => { for (const record of records) recordCache.current.set(record.id, record); }, [records]);
  const [snapshotAt, setSnapshotAt] = useState('');
  const [snapshotError, setSnapshotError] = useState<SnapshotErrorGuidance | null>(null);
  const [snapshotLoading, setSnapshotLoading] = useState(snapshotRequested);
  const [snapshotSlow, setSnapshotSlow] = useState(false);
  const [snapshotAttempt, setSnapshotAttempt] = useState(0);
  const snapshotAbort = useRef<AbortController | null>(null);
  const snapshotLoaded = useRef(false);
  const [captured, setCaptured] = useState(false);
  const [live, setLive] = useState(false);
  const originalListing = useRef<{ records: JobCopyRecord[]; snapshotAt: string; live: boolean; captured: boolean; selectedId: string } | null>(null);
  const [listingSource, setListingSource] = useState<'fixed' | 'hubspot'>(query.has('listing') || query.get('source') === 'hubspot' ? 'hubspot' : query.get('source') === 'fixed' || query.get('demo') === '1' || query.get('data') === 'actual' || query.has('job') ? 'fixed' : 'hubspot');
  // 階層（ホーム → 顧客 → 案件 → 求人）。URL の company / deal / listing が正本で、名前だけ画面に持つ。
  const [initialTrail] = useState<Trail>(() => readTrail(window.location.search));
  const [initialDeal] = useState<DealSelection | null>(() => initialTrail.deal && !initialTrail.listing ? { id: initialTrail.deal, name: knownDealName(initialTrail.deal), prefecture: '', title: '', media: '' } : null);
  const [trail, setTrail] = useState<Trail>(initialTrail);
  const [trailNames, setTrailNames] = useState<TrailNames>({});
  /** 左の「求人を探す」を開いているか。開くまで、左に求人の一覧は出さない。 */
  const [finding, setFinding] = useState(false);
  const [dealSel, setDealSel] = useState<DealSelection | null>(initialDeal);
  // 案件のページで分かった顧客（URL に ?company= が無いときのパンくずに使う）。
  const [dealCompany, setDealCompany] = useState<{ dealId: string; id: string; name: string } | null>(null);
  const [openRequest, setOpenRequest] = useState('');
  const [comparisonDeal, setComparisonDeal] = useState<DealSelection | null>(initialDeal);
  const [listingDetail, setListingDetail] = useState(initialTrail.listing ? 'loading' : 'idle');
  const [mobileListingView, setMobileListingView] = useState<'list' | 'detail'>('list');
  const [listingFailure, setListingFailure] = useState('');
  const [panelEpoch, setPanelEpoch] = useState(0);
  const [selectedId, setSelectedId] = useState(snapshotRequested ? '' : jobs.find(job => job.id === initialId)?.id ?? jobs[0]?.id ?? '');
  const [listingRevision, setListingRevision] = useState(0);
  const [search, setSearch] = useState('');
  const [media, setMedia] = useState('all');
  const [customer, setCustomer] = useState('all');
  const [status, setStatus] = useState('all');
  const [listOrder, setListOrder] = useState<JobListOrder>('source');
  const view = query.get('layout') === 'overview' ? 'overview' : 'list';
  const setView = (next: 'list' | 'overview') => { updateJobCopyQuery({ layout: next === 'overview' ? 'overview' : null }); };
  // 課金CSVから反映した課金期間。画面のメモリ上だけで持ち、再読み込みで消える (サーバーへ送らない)。
  const [billingPeriods, setBillingPeriods] = useState<BillingPeriod[]>([]);
  // One market-data cache for the whole screen: the timeline and the 市場 tabs of every job share it.
  const [marketCache] = useState<MarketCache>(() => new Map());
  const billingByJob = useMemo(() => billingEntriesByJob(billingPeriods), [billingPeriods]);
  const [showDummyBilling, setShowDummyBilling] = useState(readDummyBillingChoice);
  function changeDummyBilling(value: boolean) { setShowDummyBilling(value); writeDummyBillingChoice(value); }
  const demoMode = !snapshotRequested && !live && !captured;
  // データ取込と応募者の条件検索は、主作業（一覧とタイムライン）の外に置き、ボタンで開く。
  const [importOpen, setImportOpen] = useState(() => peekPendingMoreAction() === 'import');
  const [reverseOpen, setReverseOpen] = useState(false);
  const [featureRequest, setFeatureRequest] = useState<FeatureRequest | null>(null);
  // 一覧と詳細を、画面の下端まで使う高さにする（上の帯の高さを測る）。
  const workspace = useRef<HTMLDivElement>(null);
  const [workspaceTop, setWorkspaceTop] = useState(0);
  useLayoutEffect(() => {
    const element = workspace.current;
    if (!element) return;
    const measure = () => { setWorkspaceTop(Math.max(0, Math.round(element.getBoundingClientRect().top + window.scrollY))); };
    measure();
    window.addEventListener('resize', measure);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    // Navigation arrives asynchronously; it can move the workspace without resizing jc-app.
    for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) observer?.observe(ancestor);
    return () => { window.removeEventListener('resize', measure); observer?.disconnect(); };
  }, []);
  useEffect(() => {
    if (!snapshotRequested || listingSource !== 'fixed' || snapshotLoaded.current) return;
    const controller = new AbortController();
    snapshotAbort.current = controller;
    const slowTimer = window.setTimeout(() => {
      if (!controller.signal.aborted) setSnapshotSlow(true);
    }, 5_000);
    void apiGet<{ capturedAt: string }>('/api/job-copy/moc', { signal: controller.signal, timeoutMs: 30_000 }).then(result => {
      if (controller.signal.aborted) return;
      if (result.ok) {
        try {
          const items = parseRealMoc(JSON.stringify(result.data));
          setRecords(items); setSelectedId(items.find(job => job.id === initialId)?.id ?? items[0]?.id ?? '');
          snapshotLoaded.current = true;
          setSnapshotAt(result.data.capturedAt); setLive(true);
          // 媒体の公開状況 is read separately: a failure only marks those jobs, the list stays.
          void apiGet<unknown>('/api/job-copy/listing-status', { signal: controller.signal, timeoutMs: 30_000 }).then(status => {
            if (controller.signal.aborted) return;
            const listings = status.ok ? parseListingStatus(status.data) : null;
            setRecords(current => withPublicationFor(current, items, listings));
          }).catch(() => { if (!controller.signal.aborted) setRecords(current => withPublicationFor(current, items, null)); });
        } catch {
          setSnapshotError({ message: '実データの形式・求人と応募の対応を確認できませんでした。架空データへ置き換えず、読み込みを停止しています。管理者にデータの内容を確認してもらってください。' });
        }
      } else setSnapshotError(snapshotErrorGuidance(result.error));
    }).catch(() => {
      if (!controller.signal.aborted) setSnapshotError({ message: '求人データを取得できませんでした。再取得してください。続く場合は管理者に取得状況を確認してください。' });
    }).finally(() => {
      window.clearTimeout(slowTimer);
      if (!controller.signal.aborted) { setSnapshotLoading(false); setSnapshotSlow(false); }
    });
    return () => { window.clearTimeout(slowTimer); controller.abort(); };
  }, [snapshotRequested, initialId, snapshotAttempt, listingSource]);
  function stopSnapshot() {
    snapshotAbort.current?.abort();
    setSnapshotLoading(false); setSnapshotSlow(false); setSnapshotError(null);
  }
  function retrySnapshot() {
    snapshotLoaded.current = false;
    snapshotAbort.current?.abort();
    setSnapshotLoading(true); setSnapshotSlow(false); setSnapshotError(null);
    setSnapshotAttempt(value => value + 1);
  }
  const homeCacheRef = useRef<import('./homeModel').HomeResponse | null>(null);
  const [popupRows, setPopupRows] = useState<HubSpotListing[]>([]);
  const normalizedSearch = search.trim().toLocaleLowerCase('ja-JP');
  // Memoized so 横断比較 (which diffs every version pair of every job) is not rebuilt on unrelated
  // state changes such as opening a panel or a window resize.
  const visible = useMemo(() => orderJobs(records.filter(job => (!normalizedSearch || `${job.title} ${job.company} ${job.mediaJobId} ${job.location}`.toLocaleLowerCase('ja-JP').includes(normalizedSearch)) && (customer === 'all' || (job.id.startsWith('demo-job-') || job.dataSource === 'hubspot' ? job.company : 'unlinked') === customer) && (media === 'all' || job.media === media) && (status === 'all' || changeStatus(job) === status)), listOrder), [records, normalizedSearch, customer, media, status, listOrder]);
  const selected = visible.find(job => job.id === selectedId) ?? visible[0];
  const filtersActive = Boolean(normalizedSearch || customer !== 'all' || media !== 'all' || status !== 'all');
  const filterCount = [customer !== 'all', media !== 'all', status !== 'all', listOrder !== 'source'].filter(Boolean).length;
  function resetFilters() { setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all'); document.getElementById('job-list-search')?.focus(); }
  function choose(job: JobCopyRecord) { sidebar.selected(); setFeatureRequest(null); setSelectedId(job.id); const url = new URL(window.location.href); url.searchParams.set('job', job.id); for (const key of [...detailQueryKeys, 'layout']) url.searchParams.delete(key); navigateJobCopy(url); if (window.matchMedia('(max-width: 800px)').matches) window.requestAnimationFrame(() => { const detail = document.getElementById('job-details'); detail?.focus({ preventScroll: true }); detail?.scrollIntoView({ block: 'start' }); }); }
  const bannerLabel = snapshotLoading ? '実データを読み込み中' : snapshotAt ? '実データ（取得済み）' : snapshotRequested && !records.length ? '実データ未表示' : live ? 'HubSpot読み取り' : captured ? '媒体から取り込んだ求人' : '操作デモ';
  // The dummy billing is on by default, so the banner of real data says the amounts are made up.
  const dummyNote = showDummyBilling ? ' 課金額は、実際の課金データがまだ無いため仮の金額（ダミー）を表示しています。実際の請求額ではありません（「仮の課金データを表示」を外すと消えます）。' : '';
  const bannerText = snapshotAt ? `媒体CSVの本文・画像とHubSpotの実求人・応募集計です。応募件数を確認した日時：${date(snapshotAt)}。最新値の自動更新ではありません。確認記録は画面内のみ保持します。${dummyNote}` : live ? `${records.some(job => job.id.startsWith('hubspot-history-')) ? 'HubSpot の求人・応募・課金の記録から表示しています。' : records.some(job => published(job).length > 0) ? '実際の顧客・求人に、媒体から取得した本文・画像と応募をつないでいます。画像の取得時点や、どの本文への応募か不明な件数は各表示で確認してください。検証記録・要因メモ・受け取った文面は、保存を押すと求人ごとに残ります。' : 'HubSpotに保存された求人を表示しています。本文の日時や取得範囲は各本文の注記を確認してください。確認状況は画面内だけに保持します。'}${dummyNote}` : captured ? `HRハッカーの本文・画像です。過去の本文の有無と画像の取得時点は各本文の注記を確認してください。応募の数は読んでいません。HubSpot には保存していません。${dummyNote}` : snapshotRequested && !records.length ? '取得済みの実データを読み取ります。欠損を架空データで補いません。' : '求人・本文・応募数・課金額はすべて架空です。HubSpot未接続。追加した履歴・確認状況は再読み込みで消えます。';
  // 一覧の求人を入れ替えたら、新しい一覧に無い求人の課金CSVの反映を外す（表示と反映中の表示を合わせる）。
  function keepBillingFor(next: readonly JobCopyRecord[]) {
    setBillingPeriods(previous => previous.filter(period => next.some(job => job.id === period.jobId)));
  }
  function openReceive() {
    if (!selected) return;
    setImportOpen(false); setFeatureRequest(previous => ({ feature: 'receive', nonce: (previous?.nonce ?? 0) + 1 }));
  }
  function toggleImport() {
    setImportOpen(open => {
      if (!open) window.requestAnimationFrame(() => { document.getElementById('job-copy-data-import-heading')?.focus(); });
      return !open;
    });
  }
  /** from: 来た元（?from=）。undefined は今の値のまま、null は消す。 */
  function applyTrail(next: Trail, from?: string | null) {
    setTrail(next);
    const url = new URL(window.location.href); url.search = writeTrail(url.search, next); for (const key of ['job', ...detailQueryKeys]) url.searchParams.delete(key);
    if (from === null) url.searchParams.delete('from'); else if (from !== undefined) url.searchParams.set('from', from);
    navigateJobCopy(url);
  }
  function goTo(level: Level) {
    setOpenRequest(''); setListingDetail('idle'); setMobileListingView('list'); setFinding(false);
    setComparisonDeal(level === 'deal' && trail.deal ? dealSel ?? { id: trail.deal, name: trailNames.deal ?? '', prefecture: '', title: '', media: '' } : null);
    applyTrail(trailAt(trail, level), level === 'home' || level === 'company' ? null : undefined);
  }
  function openCompany(company: { id: string; name: string }) {
    setFinding(false); setTrailNames({ company: company.name }); setDealSel(null); setComparisonDeal(null); setOpenRequest(''); setListingDetail('idle');
    applyTrail({ company: company.id }, null);
  }
  /** from: 来た元。今日の画面から開いたときは 'today'、顧客のページ・左の一覧から開いたときは null。 */
  function openDeal(selection: DealSelection, companyId?: string, from: string | null = null) {
    setFinding(false); setDealSel(selection); setComparisonDeal(selection); setOpenRequest('');
    setTrailNames(names => ({ company: companyId ? names.company : undefined, deal: selection.name }));
    applyTrail(companyId ? { company: companyId, deal: selection.id } : { deal: selection.id }, from);
  }
  // 案件のページの「← ○○に戻る」。求人のページから開いた → 求人へ、メニューから開いた → そのメニューへ、顧客のページから → 顧客へ。
  const origin = originOf(locationSearch);
  const knownCompany = dealCompany && dealCompany.dealId === comparisonDeal?.id ? dealCompany : null;
  function backToOrigin() {
    const view = originView(origin);
    if (view) { setComparisonDeal(null); updateJobCopyQuery({ view, company: null, deal: null, listing: null, job: null, from: null, ...Object.fromEntries(detailQueryKeys.map(key => [key, null])) }); return; }
    goTo('home');
  }
  function closeDeal() { setComparisonDeal(null); applyTrail(selected?.hubspotId ? { listing: selected.hubspotId } : {}); }
  const backTarget = dealBackTarget({ listingReady: listingDetail === 'ready', origin, hasCompany: Boolean(trail.company) });
  const dealBack = { label: backTarget.label, onClick: backTarget.kind === 'listing' ? closeDeal : backTarget.kind === 'origin' ? backToOrigin : backTarget.kind === 'company' ? () => { goTo('company'); } : () => { goTo('home'); } };
  // パンくずの先頭は来た元（案件一覧など）、顧客名は URL に無くても案件の顧客から出す。
  function selectCrumb(level: Level) {
    const action = crumbAction(level, { onDealPage: comparisonDeal !== null, trailHasCompany: Boolean(trail.company), knownCompany: knownCompany !== null, origin, listingReady: listingDetail === 'ready' });
    if (action === 'company' && knownCompany) { openCompany({ id: knownCompany.id, name: knownCompany.name }); return; }
    if (action === 'origin') { backToOrigin(); return; }
    goTo(level);
  }
  // 名前が分からないまま URL から開いたとき、顧客と案件の名前を一度だけ読む。
  useEffect(() => {
    const company = trail.company; const deal = trail.deal;
    if (listingSource !== 'hubspot' || !company || (trailNames.company && (!deal || trailNames.deal || dealSel?.name))) return;
    const controller = new AbortController();
    void loadCompanyDeals(company).then(result => {
      if (controller.signal.aborted || !result.ok) return;
      const dealName = deal ? result.data.deals.find(item => item.id === deal)?.name ?? undefined : undefined;
      setTrailNames(names => ({ ...names, company: names.company ?? result.data.company.name ?? undefined, deal: names.deal ?? dealName }));
      if (deal && dealName) { const named = (current: DealSelection | null) => current?.id === deal && !current.name ? { ...current, name: dealName } : current; setDealSel(named); setComparisonDeal(named); }
    });
    return () => { controller.abort(); };
  }, [listingSource, trail.company, trail.deal, trailNames.company, trailNames.deal, dealSel?.name]);
  function applyApplicationDates(id: string, loaded: LoadedApplications | null) {
    setRecords(items => items.map(item => item.hubspotId === id && item.dataSource === 'hubspot' && item.id.startsWith('hubspot-history-') ? loaded ? { ...item, overallApplications: loaded.overall, listingApplicationCount: loaded.overall.total, applicationRows: loaded.rows, repeatApplicationRows: loaded.repeats, applicantReasons: loaded.reasons, phoneHearing: loaded.phoneHearing, applicationDates: undefined } : { ...item, applicationDates: 'failed' } : item));
  }
  /** 案件・会社の画面から求人を開くとき。求人一覧から開くときと同じく、応募日も読む（読まないと「読み込み中」のまま）。 */
  function openListingWithDates(job: JobCopyRecord) {
    openListingHistory(job);
    const id = job.hubspotId;
    if (id && job.dataSource === 'hubspot' && job.applicationDates === 'loading') void loadApplicationDates(id).then(loaded => { applyApplicationDates(id, loaded); });
  }
  function openListingHistory(opened: JobCopyRecord) {
    // 会社名は本文とは別に読む。手元にあれば最初から入れ、なければ届いてから差し込む。
    const known = opened.hubspotId ? peekCompany(opened.hubspotId) : undefined;
    const job = known && !opened.company ? { ...opened, company: known } : opened;
    if (job.hubspotId && !job.company) {
      const id = job.hubspotId;
      void loadCompany(id).then(name => { if (name) setRecords(items => items.map(item => item.hubspotId === id && !item.company ? { ...item, company: name } : item)); });
    }
    if (!records.some(item => item.id.startsWith('hubspot-history-'))) originalListing.current = { records, snapshotAt, live, captured, selectedId };
    const url = new URL(window.location.href); if (job.hubspotId) { const listingId = job.hubspotId; url.searchParams.set('listing', listingId); setTrail(current => ({ ...current, listing: listingId })); } if (new URLSearchParams(window.location.search).get('listing') !== job.hubspotId) for (const key of ['job', ...detailQueryKeys]) url.searchParams.delete(key); navigateJobCopy(url);
    setOpenRequest(''); setComparisonDeal(null);
    stopSnapshot(); setSnapshotAt(''); setListingDetail('ready');
    setRecords(items => [...items.filter(item => item.id.startsWith('hubspot-history-') && item.id !== job.id), job]);
    setFeatureRequest(null); setSelectedId(job.id); setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all'); setCaptured(false); setLive(true);
  }
  function showHubSpotListings() {
    if (listingSource === 'hubspot') return;
    originalListing.current = { records, snapshotAt, live, captured, selectedId }; updateJobCopyQuery({ source: 'hubspot', job: null, company: null, deal: null, listing: null, feature: null, analysis: null, popup: null }); stopSnapshot(); setListingSource('hubspot'); setListingDetail('idle'); setMobileListingView('list');
  }
  // 固定一覧の切り替えとデータ取込は、上の帯の「⋯ その他」から開く。
  useRegisterMoreActions({ importOpen, toggleImport, fixedShown: listingSource === 'fixed', toggleFixed: () => { if (listingSource === 'fixed') showHubSpotListings(); else restoreOriginalListing(); } });
  // ほかの画面の「⋯ その他」でデータ取込を押して移ってきたときは、開いた状態で始める（受け取ったら消す）。
  useEffect(() => {
    // ほかの画面から移ってデータ取込を開いたときも、見出しへフォーカスを移す。
    if (peekPendingMoreAction() === 'import') window.requestAnimationFrame(() => { document.getElementById('job-copy-data-import-heading')?.focus(); });
    clearPendingMoreAction();
  }, []);
  function restoreOriginalListing() {
    setComparisonDeal(null); setListingSource('fixed');
    const url = new URL(window.location.href); url.search = writeTrail(url.search, {}); url.searchParams.set('source', 'fixed'); for (const key of detailQueryKeys) url.searchParams.delete(key); navigateJobCopy(url);
    const original = originalListing.current;
    if (!original) { if (snapshotRequested && !records.length) retrySnapshot(); return; }
    stopSnapshot(); setSnapshotAt(original.snapshotAt); setRecords(original.records); setSelectedId(original.selectedId);
    setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all'); setLive(original.live); setCaptured(original.captured); setFeatureRequest(null);
    originalListing.current = null;
    if (!original.records.length && snapshotRequested) retrySnapshot();
  }
  // 「戻る・進む」の受け手は 1 回だけ登録し、中身だけを最新にする。描き直しのたびに登録し直すと、
  // ブラウザが知らせている途中の描き直しで受け手が外れ、URL だけ戻って画面が求人のまま残る。
  const restoreRef = useRef<(event: PopStateEvent) => void>(() => undefined);
  useLayoutEffect(() => {
    restoreRef.current = event => {
      const params = new URLSearchParams(window.location.search);
      const next = readTrail(window.location.search);
      const fixed = !next.listing && (params.get('source') === 'fixed' || (params.get('source') !== 'hubspot' && (params.get('demo') === '1' || params.get('data') === 'actual' || params.has('job'))));
      const restoreScroll = () => { window.requestAnimationFrame(() => { const main = document.querySelector('.jc-main'); if (main) main.scrollTop = (event.state as { jobCopyScroll?: number } | null)?.jobCopyScroll ?? 0; }); };
      if (JSON.stringify(next) === JSON.stringify(trail) && fixed === (listingSource === 'fixed') && (!fixed || (params.get('job') ?? records[0]?.id) === selectedId)) { restoreScroll(); return; }
      const deal = next.deal ? { id: next.deal, name: knownDealName(next.deal), prefecture: '', title: '', media: '' } : null;
      setTrail(next); setTrailNames({}); setDealSel(current => current?.id === deal?.id ? current : deal); setComparisonDeal(current => next.listing ? null : current?.id === deal?.id ? current : deal);
      setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all');
      setListingSource(fixed ? 'fixed' : 'hubspot'); setOpenRequest(''); setFeatureRequest(null);
      const cached = next.listing ? recordCache.current.get(`hubspot-history-${next.listing}`) : undefined;
      const original = fixed ? originalListing.current : null;
      if (cached) { setRecords(items => [...items.filter(item => item.id.startsWith('hubspot-history-') && item.id !== cached.id), cached]); setLive(true); setCaptured(false); setSnapshotAt(''); }
      if (original) { setRecords(original.records); setLive(original.live); setCaptured(original.captured); setSnapshotAt(original.snapshotAt); }
      setListingDetail(next.listing ? cached ? 'ready' : 'loading' : 'idle');
      setSelectedId(next.listing ? cached?.id ?? '' : params.get('job') ?? original?.selectedId ?? records[0]?.id ?? '');
      setMobileListingView(next.listing ? 'detail' : 'list');
      restoreScroll();
    };
  });
  useEffect(() => {
    const restore = (event: PopStateEvent) => { restoreRef.current(event); };
    window.addEventListener('popstate', restore);
    return () => { window.removeEventListener('popstate', restore); };
  }, []);
  const sideLevel: Level = comparisonDeal ? 'deal' : listingDetail === 'idle' ? trail.company ? 'company' : 'home' : 'listing';
  const sideDealId = comparisonDeal?.id ?? (listingDetail === 'idle' ? undefined : trail.deal);
  const sideMode = sidebarMode(sideLevel, Boolean(sideDealId));
  const scopeDeal = sideMode === 'listings' && !finding && sideDealId ? { id: sideDealId, name: [comparisonDeal?.name, trailNames.deal, dealSel?.name].find(Boolean) ?? '' } : undefined;
  const shownTrail: Trail = comparisonDeal ? { ...(trail.company ? { company: trail.company } : knownCompany ? { company: knownCompany.id } : {}), deal: comparisonDeal.id } : listingDetail === 'idle' ? trail.company ? { company: trail.company } : {} : trail;
  return <MarketCacheContext.Provider value={marketCache}><div className="jc-page"><div className="jc-topline"><h1 className="jc-visually-hidden">案件管理</h1>{listingSource === 'fixed' && <header className="jc-page-heading"><InfoTip className="jc-mode jc-infotip-left" label="試作画面"><p>開発中の画面です。表示や操作は今後変わります。</p></InfoTip></header>}<ConsultantMenuHeader />
    {listingSource === 'fixed' && <div className="jc-demo" title={bannerText}><strong>{bannerLabel}</strong><span>{bannerText}</span></div>}
    {snapshotAt && <InfoTip className="jc-snapshot-tip" label="取り込んだ内容"><section className="jc-snapshot-summary" aria-label="取り込んだ内容の内訳"><span><strong>{new Set(records.map(job => job.company)).size}</strong>顧客</span><span><strong>{records.length}</strong>求人</span><span><strong>{records.reduce((sum, job) => sum + published(job).length, 0)}</strong>取り込んだ本文</span><span><strong>{records.reduce((sum, job) => sum + (job.overallApplications?.total ?? 0), 0)}</strong>応募（HubSpot記録分・求人ごとの件数の合計（重複あり））</span><span>どの本文への応募か分からない応募 <strong>{records.reduce((sum, job) => sum + (unmatchedApplicationCount(job) ?? 0), 0)}</strong>件（求人ごとの件数の合計（重複あり））</span><span>期間比較表の本文の行に入らない応募 <strong>{records.reduce((sum, job) => sum + (applicationsOutsideTimeline(job) ?? 0), 0)}</strong>件（求人ごとの件数の合計（重複あり））</span></section><p className="jc-snapshot-note">1件の応募が複数の求人に関連することがあるため、求人ごとの件数を足した値は応募の実数より多いことがあります。「期間比較表の本文の行に入らない応募」は、応募日が無い応募、最初の確認より前・文面を確認した日の間・最後の確認より後の日付の応募、複数の求人に関連する応募です。</p></InfoTip>}</div>
    {listingSource === 'fixed' && <div className="jc-scope-line"><p>この画面は、選んで取り込んだ一部の求人{records.length ? `（${String(records.length)}件）` : ''}だけを表示しています。管理しているすべての求人ではありません。</p>
      <label className="jc-dummy-toggle"><input type="checkbox" checked={showDummyBilling} onChange={event => { changeDummyBilling(event.target.checked); }} />仮の課金データを表示</label></div>}
    {listingSource === 'fixed' && snapshotLoading && <div className="jc-notice"><p role="status">{snapshotSlow ? '読み込みに時間がかかっています。待機を続けるか、求人データを再読み込みできます。' : '求人一覧・本文・応募集計を読み込んでいます…画像は表示時に取得します。'}</p>{snapshotSlow && <button type="button" className="jc-button" onClick={retrySnapshot}>求人データを再読み込み</button>}</div>}
    {snapshotError && <><SnapshotErrorNotice guidance={snapshotError} /><button type="button" className="jc-button" onClick={retrySnapshot}>求人データを再読み込み</button></>}
    <JobCopyDataImport open={importOpen} onClose={() => { setImportOpen(false); document.querySelector<HTMLButtonElement>('.cm-more-toggle')?.focus(); }}>
      <HubSpotReadPanel key={panelEpoch} onOpen={job => { stopSnapshot(); setSnapshotAt(''); keepBillingFor([job]); setRecords([job]); setSelectedId(job.id); setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all'); setCaptured(false); setLive(true); }} />
    <MediaCaptureImport onImport={items => { stopSnapshot(); setSnapshotAt(''); keepBillingFor(items); setRecords(items); setSelectedId(items[0]?.id ?? ''); setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all'); setCaptured(true); setLive(false); setPanelEpoch(value => value + 1); }} />
      <BillingImportPanel records={records} applied={billingPeriods} onApply={setBillingPeriods} onClear={() => { setBillingPeriods([]); }} />
      <section className="jc-receive-entry" aria-labelledby="job-copy-receive-entry-heading"><h3 id="job-copy-receive-entry-heading">外部文面を確認</h3><p>外部から届いた本文を、選んでいる求人{selected ? `「${selected.title}」` : ''}の現在の本文と照合します。求人本文は書き換えません。</p><button type="button" className="jc-button" disabled={!selected} onClick={openReceive}>外部文面を照合する</button></section>
    </JobCopyDataImport>
    <div className={`jc-workspace jc-mobile-${mobileListingView} ${sidebar.pinned ? 'jc-sidebar-pinned' : 'jc-sidebar-collapsed'} ${sidebar.expanded ? 'jc-sidebar-open' : ''}`} ref={workspace} style={{ '--jc-workspace-top': `${String(workspaceTop)}px` } as CSSProperties}><JobCopySidebar {...sidebar} onOpen={() => { if (listingSource === 'hubspot' && sideMode === 'search') setFinding(true); }} title={listingSource === 'hubspot' && listingDetail !== 'ready' ? '求人一覧' : selected?.title ?? '求人一覧'}>
      {listingSource === 'hubspot' && sideMode === 'deals' && trail.company && <SidebarDeals companyId={trail.company} onOpenDeal={deal => { openDeal({ ...deal, prefecture: '', title: '', media: '' }, trail.company); }} />}
      {listingSource === 'hubspot' && !(sideMode === 'listings' && !finding) && !(sideMode === 'search' && finding) && <button type="button" className="jc-button jc-side-find" aria-expanded={finding} onClick={() => { setFinding(value => !value); }}>{finding ? '求人の検索を閉じる' : '求人を探す'}</button>}
      {listingSource === 'hubspot' && sideMode === 'listings' && !finding && <button type="button" className="jc-button jc-side-find" onClick={() => { setFinding(true); }}>ほかの案件の求人も探す</button>}
      <HubSpotListingsPanel scopeDeal={scopeDeal} autoLoad={scopeDeal !== undefined || finding} onVisibleRows={setPopupRows} onApplicationDates={applyApplicationDates} onApplicationsLoaded={(id, count) => { setRecords(items => items.map(item => item.hubspotId === id && item.listingApplicationCount == null ? { ...item, listingApplicationCount: count } : item)); }} onShowDeal={selection => { openDeal(selection, undefined, originOf(window.location.search)); }} revision={listingRevision} initialListingId={openRequest || (query.get('listing') ?? undefined)} resolvedListingId={records.find(item => item.hubspotId === query.get('listing'))?.hubspotId} active={listingSource === 'hubspot'} onOpen={openListingHistory} onLoading={() => { if (!scopeDeal && !trail.company && !trail.deal) { setTrailNames({}); setDealSel(null); } setComparisonDeal(null); sidebar.selected(); setListingDetail('loading'); setMobileListingView('detail'); }} onFailure={text => { setListingDetail('error'); setListingFailure(text); }} />
      <div className="jc-fixed-list" hidden={listingSource !== 'fixed'}><div className="jo-view-toggle" role="group" aria-label="表示の切り替え"><button type="button" aria-pressed={view === 'list'} onClick={() => { setView('list'); }}>一覧</button><button type="button" aria-pressed={view === 'overview'} onClick={() => { setView('overview'); }}>横断比較</button></div><div className="jc-list-heading"><h2 id="job-list-heading" tabIndex={-1}>求人レコード</h2><span aria-live="polite" aria-atomic="true">{snapshotLoading ? '読み込み中' : snapshotError && !records.length ? '読めませんでした' : `${String(visible.length)} / ${String(records.length)}件`}</span><button type="button" className="jc-button jc-reverse-toggle" aria-label="応募者の条件で探す" aria-expanded={reverseOpen} aria-controls="job-copy-reverse-search" title="応募者の性別・年代・地域の組み合わせから、該当する応募が多い求人を探します" onClick={() => { setReverseOpen(open => !open); if (!reverseOpen) window.requestAnimationFrame(() => { document.getElementById('job-copy-reverse-search-heading')?.focus(); }); }}>応募者で探す</button></div><label className="jc-list-search"><span className="jc-visually-hidden">求人名・企業名・勤務地で検索</span><input id="job-list-search" type="search" value={search} placeholder="求人名・企業名・勤務地で検索" onChange={event => { setSearch(event.target.value); }} /></label>
      <details className="jc-filter-more"><summary>絞り込み{filterCount > 0 ? `（${String(filterCount)}）` : ''}・並び順</summary><div className="jc-filter-body"><label>顧客<select aria-label="顧客" value={customer} onChange={event => { setCustomer(event.target.value); }}><option value="all">すべての顧客</option>{captured ? <option value="unlinked">顧客未紐付け</option> : [...new Set(records.map(job => job.company))].map(value => <option key={value} value={value}>{value}{live ? '' : '（架空）'}</option>)}</select></label>
      <div className="jc-filters"><label>媒体<select value={media} onChange={event => { setMedia(event.target.value); }}><option value="all">すべて</option>{[...new Set(records.map(job => job.media))].map(value => <option key={value}>{value}</option>)}</select></label><label>変更判定<select value={status} onChange={event => { setStatus(event.target.value); }}><option value="all">すべて</option>{Object.entries(statusLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}</select></label></div>
      <label>並び順<select aria-label="並び順" value={listOrder} onChange={event => { setListOrder(event.target.value === 'applications' ? 'applications' : 'source'); }}><option value="source">取得順</option><option value="applications">応募数が多い順</option></select></label></div></details>
      {filtersActive && <button type="button" className="jc-button jc-filter-reset" onClick={resetFilters}>検索条件をリセット</button>}
      <div className="jc-list-scroll">{visible.map(job => <button className="jc-job" key={job.id} aria-pressed={selected?.id === job.id} onClick={() => { choose(job); }}><strong title={job.title}>{job.title}</strong><small className="jc-fixed-applications">{applicationCountLabel(job)}</small><span className="jc-job-location" title={joinPresent([job.company, job.location, job.media])}>{joinPresent([job.company, job.location, job.media])}</span><span className="jc-job-bottom"><small>本文 {published(job).length}件{job.versions.some(version => version.kind === 'ai_draft') ? ' + AI案' : ''}</small><small>{statusLabels[changeStatus(job)]}</small></span></button>)}{!visible.length && <div className="jc-empty"><p>{snapshotLoading ? '求人一覧を読み込み中です。' : records.length ? '一致する求人はありません。' : '表示できる求人がありません。'}</p></div>}</div>
    </div></JobCopySidebar><div className="jc-main">{listingSource === 'hubspot' && (comparisonDeal ? <div className="jc-locbar"><BackLink onClick={dealBack.onClick}>{dealBack.label}</BackLink><Breadcrumbs crumbs={buildCrumbs(shownTrail, { ...trailNames, company: trailNames.company ?? knownCompany?.name, deal: trailNames.deal ?? comparisonDeal.name, listing: selected?.title }, listingDetail !== 'ready' ? originLabel(origin) ?? undefined : undefined)} onSelect={selectCrumb} /></div> : <Breadcrumbs crumbs={buildCrumbs(shownTrail, { ...trailNames, listing: selected?.title }, origin === 'listings' && shownTrail.listing ? originLabel(origin) ?? undefined : undefined)} onSelect={level => { if (level === 'home' && origin === 'listings' && shownTrail.listing) backToOrigin(); else goTo(level); }} />)}{listingSource === 'hubspot' && !comparisonDeal && listingDetail === 'ready' && selected?.dataSource === 'hubspot' && <ListingParents key={selected.id} dealIds={selected.listingDealIds ?? []} companyName={selected.company} onOpenCompany={openCompany} onOpenDeal={(deal, company) => { openDeal({ id: deal.id, name: deal.name, prefecture: '', title: '', media: '' }, company?.id); if (company) setTrailNames(names => ({ ...names, company: company.name })); }} />}{listingSource === 'hubspot' && <button type="button" className="jc-button jc-mobile-back" onClick={() => { setMobileListingView('list'); }}>一覧に戻る</button>}{listingSource === 'hubspot' && comparisonDeal ? <DealComparison onContractSaved={() => { homeCacheRef.current = null; }} key={comparisonDeal.id} deal={comparisonDeal} billingByJob={billingByJob} onOpen={job => { setComparisonDeal(null); openListingWithDates(job); }} onOpenCompany={openCompany} onCompanyKnown={company => { setDealCompany({ ...company, dealId: comparisonDeal.id }); }} onNameKnown={name => { rememberDealName(comparisonDeal.id, name); setTrailNames(names => names.deal ? names : { ...names, deal: name }); }} /> : listingSource === 'hubspot' && listingDetail === 'idle' && trail.company ? <CompanyView key={trail.company} company={{ id: trail.company, name: trailNames.company ?? '' }} billingByJob={billingByJob} onName={name => { setTrailNames(names => ({ ...names, company: names.company ?? name })); }} onOpenDeal={deal => { openDeal({ ...deal, prefecture: '', title: '', media: '' }, trail.company); }} onOpenListing={job => { openListingWithDates(job); }} /> : listingSource === 'hubspot' && listingDetail === 'idle' ? <JobCopyHome cache={homeCacheRef} onOpenDeal={deal => { openDeal({ id: deal.id, name: deal.name ?? '案件名なし', prefecture: '', title: '', media: '' }, undefined, 'today'); }} onOpenCompany={openCompany} onOpenListing={id => { setOpenRequest(id); }} /> : listingSource === 'hubspot' && listingDetail !== 'ready' ? <main className="jc-detail jc-detail-placeholder" id="job-details" tabIndex={-1}><span className="jc-placeholder-icon" aria-hidden="true">▤</span><h1>{listingDetail === 'loading' ? '求人票を読み込んでいます' : listingDetail === 'error' ? '求人票を取得できませんでした' : '求人を選んで内容を確認'}</h1><p role={listingDetail === 'error' ? 'alert' : 'status'}>{listingDetail === 'loading' ? '本文・画像・文面の履歴を確認しています。' : listingDetail === 'error' ? listingFailure : '一覧から求人を選ぶと、本文と取得できた画像をここに表示します。'}</p></main> : <>{reverseOpen && <ReverseSearch records={records} onClose={() => { setReverseOpen(false); document.querySelector<HTMLButtonElement>('.jc-reverse-toggle')?.focus(); }} onChoose={job => { setSearch(''); setMedia('all'); setCustomer('all'); setStatus('all'); setReverseOpen(false); choose(job); }} />}{view === 'overview' && records.length > 0 ? <JobOverview records={visible} billing={billingByJob} showDummyBilling={showDummyBilling} onChoose={job => { choose(job); }} /> : selected ? <CopyDetail comparisonSource={listingSource} key={`${selected.id}-${selected.versions[0]?.id ?? ''}`} job={selected} records={records} popupNavigation={listingSource === 'hubspot' ? {
      ids: popupRows.map(row => `hubspot-history-${row.id}`),
      load: async (id, signal) => {
        const row = popupRows.find(item => `hubspot-history-${item.id}` === id);
        if (!row) throw new Error('求人を取得できません');
        const result = await loadVersions(row.id, { signal });
        if (!result.ok) throw result.error;
        if (!signal.aborted) prefetchNeighbors(popupRows.map(item => item.id), row.id);
        return listingRecord(result.data, row);
      },
    } : { ids: visible.map(item => item.id), load: id => { const next = visible.find(item => item.id === id); return next ? Promise.resolve(next) : Promise.reject(new Error('求人を取得できません')); } }} billing={billingByJob[selected.id]} showDummyBilling={showDummyBilling} demo={demoMode} request={featureRequest} onIndeedTitleChanged={change => { setRecords(items => items.map(item => item.id === selected.id ? { ...item, ...change } : item)); }} onCompetitorRecorded={months => { setRecords(items => items.map(item => item.id === selected.id ? { ...item, competitorMonthly: months } : item)); }} onDraftSaved={(draft, revision) => { setListingRevision(value => value + 1); setRecords(items => items.map(item => item.id === selected.id ? { ...item, draftRevision: revision, latestDraftId: draft.draft_id, versions: item.versions.some(version => version.draft?.draft_id === draft.draft_id) ? item.versions.map((version, index) => version.draft?.draft_id === draft.draft_id ? draftVersion(draft, item.versions.slice(0, index).filter(v => v.draft).length) : version) : [...item.versions, draftVersion(draft, item.versions.filter(v => v.draft).length)] } : item)); }} onAdd={version => { setRecords(items => items.map(job => job.id === selected.id ? { ...job, versions: [...job.versions, version] } : job)); }} /> : <main className="jc-detail jc-empty"><h1>{snapshotLoading ? '求人データを読み込んでいます' : records.length ? '一致する求人はありません' : '表示できる求人がありません'}</h1><p>{snapshotLoading ? '読み込み後に本文と応募集計を表示します。' : records.length ? '検索・顧客・媒体・変更判定の条件を見直すか、一覧の「検索条件をリセット」を押してください。' : 'データの取得状況と、画面上部の案内を確認してください。'}</p></main>}</>}</div></div>
  </div></MarketCacheContext.Provider>;
}

/** `?view=occupations` は職種の一括指定画面。`?report=deal:ID` / `listing:ID` は顧客報告のスライド。それ以外は従来の案件管理。 */
export function JobCopyScreen() {
  // 応募の報告（view=applicants）はテスターと管理者だけ
  const tester = useConsultingTester();
  const admin = useNavAdmin();
  const reports = tester || admin;
  const search = new URLSearchParams(useJobCopySearch());
  const view = search.get('view');
  const report = parseReportTarget(search.get('report'));
  const [menuVisit, setMenuVisit] = useState(0);
  return <ConsultantMenu onNavigate={() => { setMenuVisit(n => n + 1); }} inlineHeader={!report && !['risk', 'good', 'houjin', 'deals', 'listings', 'occupations', 'reasons', 'unlinked', 'weekly', ...(reports ? ['applicants'] : [])].includes(view ?? '')}>{report ? <ReportSlides target={report} /> : view === 'risk' || view === 'good' ? <ConsultantRisk key={view} good={view === 'good'} /> : view === 'houjin' ? <HoujinView /> : view === 'deals' ? <DealBoard /> : view === 'listings' ? <ListingBoard /> : view === 'occupations' ? <><ListingTabs current="occupations" /><OccupationBulk /></> : view === 'reasons' ? <><ListingTabs current="reasons" /><ApplyReasonCrosstab /></> : view === 'unlinked' ? <UnlinkedMtg /> : view === 'weekly' ? <WeeklyReview /> : view === 'applicants' && reports ? <ApplicantReports /> : <JobCopyMain key={menuVisit} />}</ConsultantMenu>;
}
