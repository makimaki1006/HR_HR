import { ApiHttpError } from '../../api/client';
import type { IndexProgress } from './ListingPreparationNotice';
import { formatDateTimeJst } from './format';

/**
 * 本文の版の短い名前。「11/13 の本文（最新）」のように日付だけにし、同じ日に 2 つ以上あるときだけ時刻を添える。
 * 今年でない日は年を付ける。正確な日時は画面の ⓘ に出す。
 */
export function historyVersionLabel(writtenAt: string | null | undefined, all: readonly (string | null | undefined)[], latest: boolean, thisYear = new Date(Date.now() + 9 * 3600_000).toISOString().slice(0, 4)): string {
  const full = formatDateTimeJst(writtenAt, '');
  if (!full) return `日時不明の本文${latest ? '（最新）' : ''}`;
  const day = full.slice(0, 10);
  const sameDay = all.filter(other => formatDateTimeJst(other, '').slice(0, 10) === day).length > 1;
  const monthDay = `${String(Number(day.slice(5, 7)))}/${String(Number(day.slice(8, 10)))}`;
  const date = day.slice(0, 4) === thisYear ? monthDay : `${day.slice(0, 4)}/${monthDay}`;
  return `${date}${sameDay ? ` ${full.slice(11)}` : ''} の本文${latest ? '（最新）' : ''}`;
}
import { parseHrhPerformance } from './hrhPerformanceModel';
import type { HrhPerformanceCollection } from './hrhPerformanceModel';
import type { DraftSnapshot } from '../../generated/DraftSnapshot';
import type { CompetitorMonth } from '../../generated/CompetitorMonth';
import type { CopyVersion } from './data';
import columns from '../../generated/jobgen/columns.json';
import { hrhCopySections, composeHrhBody } from './hrhCopy';
import type { JobCopyRecord } from './data';
import type { IndeedTitleState } from './marketMatch';
/** 媒体の実績の 4 週の合計（応募は媒体の数）。 */
export interface PerfWindow { applications: number | null; cost_yen: number | null; impressions?: number | null; clicks?: number | null; apply_starts?: number | null }
export interface HubSpotListing {
  /** 媒体の実績の、連続した最新 4 週の合計と、その前の 4 週。値が無い週がある項目は null。 */
  recent_performance?: (PerfWindow & { period_start: string; period_end: string; previous?: PerfWindow | null }) | null;
  id: string; media: 'hrh' | 'airwork' | 'reclogi'; media_job_id: string; account_id: string | null;
  title: string | null; prefecture: string | null; municipality: string | null; category: string | null;
  /** 人が指定した「比べる Indeed 職種」。state: set / none（市場と比べない）/ unset。古い応答には無い。 */
  indeed_title?: string | null; indeed_title_state?: IndeedTitleState;
  draft_status?: DraftSnapshot['review_status'] | null;
  listing_started_on?: string | null; listing_ended_on?: string | null; listing_planned_end_on?: string | null;
  deal_ids?: string[]; summary?: ListingSummary;
  publication_status: string | null; last_csv_detected_at: string | null; application_count: number | null;
}
export interface ListingSummary { occupation: string | null; /** 求人票の項目「職種」。古い応答には無い。 */ job_kind?: string | null; location: string | null; salary_kind: string | null; salary_min: string | null; salary_max: string | null; hours: string | null; holidays: string | null; body_changed_at: string | null }
export interface DealCandidate { id: string; name: string | null; count: number }
export interface DealSelection { id: string; name: string; prefecture: string; title: string; media: string; publication?: string; draftStatus?: string }
export const publicationLabel = (value: string | null) => {
  switch (value?.trim()) {
    case '公開': case '公開中': case '掲載中': return '掲載中';
    case '非公開': case '公開終了': case '掲載終了': return '掲載終了';
    case '公開開始前': case '公開前': case '掲載前': return '掲載前';
    default: return '不明';
  }
};
interface ListingPageBase { progress?: IndexProgress; indeed_title_counts?: { set: number; none: number; unset: number }; publication_statuses?: string[]; publication_counts?: { live: number; ended: number; before: number; unknown: number }; deals?: DealCandidate[]; selected_deal?: { id: string; name: string | null } | null; no_deal_count?: number; listings: HubSpotListing[]; titles: string[]; offset: number; next_offset: number | null; refreshing: boolean; refresh_failed: boolean }
export type HubSpotListingPage = ListingPageBase & (
  { status: 'ready'; total: number; index_built_at: string } |
  { status: 'preparing'; total: null; index_built_at: null }
);
/**
 * 案件で絞った求人の一覧で、サーバーが「索引に無い取引」（求人が 1 件も結び付いていない案件）と答えたか。
 * 案件ページでは読み込みの失敗ではなく、求人 0 件として扱う。
 */
export function isDealWithoutListings(error: unknown): boolean {
  if (!(error instanceof ApiHttpError) || error.status !== 400) return false;
  const body = error.body;
  return typeof body === 'object' && body !== null && 'code' in body && (body as { code?: unknown }).code === 'listing_deal_not_found';
}
/** 求人 0 件の一覧（求人の無い案件を開いたとき）。 */
export const emptyListingPage = (): HubSpotListingPage => ({ status: 'ready', total: 0, index_built_at: new Date().toISOString(), listings: [], titles: [], offset: 0, next_offset: null, refreshing: false, refresh_failed: false });
export interface HubSpotVersions {
  current_fields?: Record<string, string>;
  current_row?: Record<string, string> | null;
  company_name?: string | null;
  drafts?: DraftSnapshot[];
  draft_revision?: string;
  can_write_drafts?: boolean;
  draft_history_may_be_incomplete?: boolean;
  current?: { checked_at: string; body: string; image_urls: string[] | null; images_registered?: boolean | null; full_body?: boolean } | null;
  current_images_registered?: boolean | null;
  current_images?: { observed_at: string; image_urls: string[] } | null;
  /** HRハッカー求人の Indeed 週ごとの実績（HubSpot の indeed_weekly_perf）。無い・読めないときは null。 */
  indeed_weekly_perf?: unknown;
  /** AirWork 求人の週ごとの実績（HubSpot の airwork_weekly_perf）。無い・読めないときは null。 */
  airwork_weekly_perf?: unknown;
  /** 競合調査の月ごとの記録（HubSpot の competitor_monthly）。古い応答には無い。 */
  competitor_monthly?: CompetitorMonth[];
  /** HubSpot の公開開始日時（koukai_kaishi_nichiji）の日付。無いとき null。 */
  listing_started_on?: string | null; listing_ended_on?: string | null;
  /** 公開状況の履歴（欄ごと、古い順）。 */
  status_history?: Record<string, { timestamp: string; value: string }[]>;
  listing: HubSpotListing;
  versions: { written_at: string; body: string; image_urls: string[] | null; images_registered?: boolean | null; full_body?: boolean }[];
  history_counts: Record<string, number>; history_may_be_incomplete: boolean;
}
export const draftStateLabel = (status: DraftSnapshot['review_status']) => ({ pending: '確認待ち', adopted: '採用', rejected: '見送り' })[status];
export function draftVersion(draft: DraftSnapshot, index: number): CopyVersion {
  const raw = columns.map(column => `${column}：${draft.row[column] ?? ''}`).join('\n');
  return { id: `hubspot-draft-${draft.draft_id}`, draft, label: `${draftStateLabel(draft.review_status)}の案 ${String(index + 1)}`, observedAt: draft.created_at, comparisonBody: raw, body: composeHrhBody(raw), bodySections: hrhCopySections(raw), kind: 'ai_draft', certainty: 'unknown', applications: null, source: draft.manual_edit ? '手直しで保存した案' : '求人票作成で保存した案', note: '未掲載の案です。掲載開始日時と応募は対応させていません。' };
}
export const mediaLabel = (media: HubSpotListing['media']) => ({ hrh: 'HRハッカー', airwork: 'AirWork', reclogi: 'リクロジ' })[media];
/** HubSpot に保存された週ごとの実績 (HRハッカーは Indeed、AirWork は AirWork)。媒体の求人番号が一致し、形が正しいときだけ使う。 */
export function indeedWeeklyPerformance(raw: unknown, media: HubSpotListing['media'], mediaJobId: string): HrhPerformanceCollection | undefined {
  if (media === 'reclogi' || raw === null || raw === undefined) return undefined;
  try { return parseHrhPerformance(raw, mediaJobId, media === 'hrh' ? 'hrhacker' : 'airwork'); } catch { return undefined; }
}
/** 一覧・詳細の応答から、その求人の媒体に合う週ごとの実績の元データを選ぶ。 */
export const weeklyPerfRaw = (data: { indeed_weekly_perf?: unknown; airwork_weekly_perf?: unknown }, media: HubSpotListing['media']) => media === 'hrh' ? data.indeed_weekly_perf : media === 'airwork' ? data.airwork_weekly_perf : undefined;
/** 求人の媒体に合う公開状況の履歴。HRハッカーは媒体の状況欄が無ければ求人の公開状況の欄。 */
export function statusEntries(data: Pick<HubSpotVersions, 'status_history'>, media: HubSpotListing['media']): { at: string; value: string }[] {
  const history = data.status_history ?? {};
  const own = media === 'reclogi' ? [] : history[media === 'hrh' ? 'baitai_genjoukyou_hrhakkaa' : 'baitai_genjoukyou_airwork'] ?? [];
  const list = own.length ? own : history.kyuujin_status ?? [];
  // AirWork の状況欄は媒体の符号（02 = 掲載中、01 = 掲載終了）で入る。サーバーの変換（publication.rs）と同じに読み替える。
  const airworkCode = (value: string) => {
    if (media !== 'airwork' || list !== own) return value;
    switch (value.trim()) {
      case '02': return '掲載中';
      case '01': case '未掲載': case '掲載停止': case '停止中': return '掲載終了';
      default: return value;
    }
  };
  return list.map(entry => ({ at: entry.timestamp, value: airworkCode(entry.value) }));
}
export function listingRecord(data: HubSpotVersions, listedRow?: HubSpotListing): JobCopyRecord {
  const row = data.listing;
  // AirWork は本文の項目が入っていれば求人票の本文、無ければ仕事内容だけ。
  const copy = (body: string, full?: boolean) => row.media === 'hrh' ? { comparisonBody: body, body: composeHrhBody(body), bodySections: hrhCopySections(body) } : { body, bodySections: body.trim() ? [{ heading: full ? '求人票の本文' : '仕事内容', text: body }] : [] };
  return {
    listingSummary: row.summary ?? listedRow?.summary, listingPrefecture: row.prefecture ?? listedRow?.prefecture ?? null, listingMunicipality: row.municipality ?? listedRow?.municipality ?? null, competitorMonthly: data.competitor_monthly ?? [], listingDealIds: listedRow?.deal_ids ?? row.deal_ids,
    currentImagesRegistered: data.current_images_registered ?? undefined,
    ...(indeedWeeklyPerformance(weeklyPerfRaw(data, row.media), row.media, row.media_job_id) ? { hrhPerformance: indeedWeeklyPerformance(weeklyPerfRaw(data, row.media), row.media, row.media_job_id) } : {}),
    id: `hubspot-history-${row.id}`, hubspotId: row.id, historyMayBeIncomplete: data.history_may_be_incomplete, dataSource: 'hubspot',
    currentDraftRow: data.current_row ?? undefined, draftRevision: data.draft_revision, canWriteDrafts: data.can_write_drafts, draftHistoryMayBeIncomplete: data.draft_history_may_be_incomplete, latestDraftId: data.drafts?.at(-1)?.draft_id,
    ...(data.current_fields ? { currentListingFields: data.current_fields } : {}),
    listingStartedOn: data.listing_started_on ?? row.listing_started_on ?? null, listingEndedOn: data.listing_ended_on ?? row.listing_ended_on ?? null, applicationDates: 'loading', statusHistory: statusEntries(data, row.media),
    listingPublicationStatus: row.publication_status, listingApplicationCount: row.application_count ?? (listedRow?.id === row.id ? listedRow.application_count : null),
    title: row.title ?? '求人名なし', company: data.company_name ?? '', media: mediaLabel(row.media),
    mediaJobId: row.media_job_id, ...(row.account_id ? { accountId: row.account_id } : {}),
    location: [row.prefecture, row.municipality].filter(Boolean).join('') || '',
    indeedTitle: row.indeed_title ?? null, indeedTitleState: row.indeed_title_state ?? 'unset',
    ...(data.current_images ? { currentImageObservation: { observedAt: data.current_images.observed_at, images: data.current_images.image_urls.map((url, index) => ({ id: `observed-${String(index)}`, url, caption: `現在の画像${String(index + 1)}` })) } } : {}),
    versions: [...data.versions.map((version, index) => ({
      id: `hubspot-history-${row.id}-${String(index)}`, label: historyVersionLabel(version.written_at, data.versions.map(item => item.written_at), !data.current && index === data.versions.length - 1),
      observedAt: version.written_at, ...copy(version.body, version.full_body), ...(row.media === 'airwork' && version.full_body && index > 0 && !data.versions[index - 1]?.full_body ? { fullBodyStart: true } : {}), kind: 'published' as const, certainty: 'unknown' as const,
      source: 'HubSpotに記録された本文', applications: null,
      ...(version.image_urls !== null ? { images: version.image_urls.map((url, slot) => ({ id: `history-image-${String(slot)}`, url, caption: `画像${String(slot + 1)}` })) } : {}),
      imagesRegistered: version.images_registered ?? undefined,
      historicalImageBytesAvailable: false,
      note: '本文がHubSpotに記録された日時です。画像は当時と異なる可能性があります。この本文への応募件数は読めていません。',
    })), ...(data.current ? [{ id: `hubspot-current-${row.id}`, label: data.current.checked_at ? `今の本文（${historyVersionLabel(data.current.checked_at, [], false).replace(' の本文', '')} に確認）` : '今の本文', observedAt: data.current.checked_at, ...copy(data.current.body, data.current.full_body), imagesRegistered: data.current.images_registered ?? undefined, kind: 'published' as const, certainty: 'unknown' as const, source: 'HubSpotの現在の本文', applications: null, ...(data.current.image_urls !== null ? { images: data.current.image_urls.map((url, slot) => ({ id: `current-${String(slot)}`, url, caption: `画像${String(slot + 1)}` })) } : {}), historicalImageBytesAvailable: false, note: '以前の本文を確認できないため、現在の本文を表示しています。日時は今回本文を確認した日時です。本文が記録された日時は不明です。' }] : []), ...(data.drafts ?? []).map(draftVersion)],
  };
}
