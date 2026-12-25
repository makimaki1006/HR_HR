/** 案件ひとつ分の求人・応募・課金を読み込む。案件の画面と事業所の画面が同じものを使う。 */
import { apiGet } from '../../api/client';
import { fetchBodyDates } from './bodyDatesShared';
import { applicationsCutoffDate } from './detailBandModel';
import { indeedWeeklyPerformance, isDealWithoutListings, weeklyPerfRaw } from './hubspotListings';
import type { HubSpotListing, HubSpotListingPage } from './hubspotListings';
import type { HrhPerformanceCollection } from './hrhPerformanceModel';
import { perfBillingEntries, ROLLUP_RULES } from './dealSummaryModel';
import { loadCompanyDeals } from './companyDeals';
import type { CompanyDeal } from './companyDeals';
import type { DealGroup, DealListingInput, ListingChanges } from './dealSummaryModel';
import { publicationLabel } from './hubspotListings';
import type { BillingEntry } from './timelineModel';

/** 案件の事業所。`company_lookup_failed` は、事業所が無いのではなく読めなかったとき true。 */
interface DealCompanyResponse {
  company?: { id: string; name?: string | null } | null;
  company_lookup_failed?: boolean;
}

interface DealApplications extends DealCompanyResponse {
  listings: { listing_id: string; total?: number; missing_date?: number; by_date?: Record<string, number>; application_days?: Record<string, string | null>; fetched_at?: string; error?: string; indeed_weekly_perf?: unknown; airwork_weekly_perf?: unknown }[];
  shared_applications: number;
  shared_by_date?: Record<string, number>;
}

export interface DealData {
  id: string;
  name: string;
  rows: HubSpotListing[];
  capped: boolean;
  applications: Map<string, Record<string, number> | null>;
  shared: number;
  overlap: Record<string, number>;
  fetched: Map<string, string | null>;
  bodyDates: Record<string, string | null>;
  /** 求人ごとの本文・画像・公開状況の履歴。古い応答には無い。 */
  changes?: Record<string, ListingChanges> | undefined;
  perf: Map<string, HrhPerformanceCollection | undefined>;
  /** 求人ごとの、応募日も作成日も分からない応募の数（取得できた応募のうち）。 */
  undated?: Map<string, number> | undefined;
  /** 求人ごとの、応募の ID → 数える日（日付が分からなければ null）。顧客の合計で同じ応募を 1 回だけ数えるのに使う。古い応答には無い。 */
  applicationDays?: Map<string, Record<string, string | null>> | undefined;
  company: { id: string; name: string } | null;
  /** 事業所を読めなかった（事業所が結び付いていないのとは別）。 */
  companyLookupFailed?: boolean;
  /** 応募の集計そのものを読めなかった。 */
  applicationsFailed?: boolean;
}

/** 案件ひとつの 1 回の読み取りの待ち。サーバーの締め切り（40 秒）より少し長い。 */
const DEAL_STEP_TIMEOUT_MS = 60_000;
/** 事業所ぜんぶの読み込みの待ち。これを過ぎた案件は「読み込めなかった」として数える。 */
export const COMPANY_LOAD_TIMEOUT_MS = 240_000;
/** 事業所の案件を同時に読む数。HubSpot の呼び出しは関所が順番に通す。 */
const COMPANY_PARALLEL = 3;

/** 案件の求人を読む上限（ページ 50 件 × 60）。サーバーの応募の読み取り上限（3000 件）と同じ。 */
const MAX_DEAL_LISTINGS = 3000;

function companyFields(response: DealCompanyResponse | null): Pick<DealData, 'company' | 'companyLookupFailed'> {
  const ref = response?.company;
  const name = ref?.name?.trim() ?? '';
  return { company: ref ? { id: ref.id, name: name === '' ? `事業所 ${ref.id}` : name } : null, companyLookupFailed: response === null || response.company_lookup_failed === true };
}

const readApplications = (dealId: string, signal: AbortSignal) => apiGet<DealApplications>(`/api/job-copy/deal-applications?deal=${encodeURIComponent(dealId)}`, { signal, timeoutMs: DEAL_STEP_TIMEOUT_MS });

/** 事業所だけを読み直す。応募の集計はサーバーが覚えているので、HubSpot は事業所の分だけ読む。 */
export async function readDealCompany(dealId: string, signal: AbortSignal) {
  const result = await readApplications(dealId, signal);
  return companyFields(result.ok ? result.data : null);
}

/** `companyWhenEmpty`: 求人が 0 件の案件でも、事業所を確かめる（案件の画面から事業所へ移れるように）。 */
export async function loadDealData(dealId: string, name: string, signal: AbortSignal, companyWhenEmpty = false): Promise<DealData | null> {
  // 求人は 50 件ずつ返るので、最後のページまで読む。
  const rows: HubSpotListing[] = [];
  let offset: number | null = 0;
  while (offset !== null && rows.length < MAX_DEAL_LISTINGS) {
    const page: Awaited<ReturnType<typeof apiGet<HubSpotListingPage>>> = await apiGet<HubSpotListingPage>(`/api/job-copy/listings?${new URLSearchParams({ deal: dealId, offset: String(offset), sort: 'title', descending: 'false' }).toString()}`, { signal, timeoutMs: DEAL_STEP_TIMEOUT_MS });
    if (signal.aborted) return null;
    // 求人が 1 件も結び付いていない案件は、失敗ではなく求人 0 件。
    if (!page.ok) { if (offset === 0 && isDealWithoutListings(page.error)) break; return null; }
    rows.push(...page.data.listings);
    offset = page.data.next_offset !== null && page.data.next_offset > offset ? page.data.next_offset : null;
  }
  const data: DealData = {
    id: dealId, name, rows, capped: offset !== null,
    applications: new Map(rows.map(row => [row.id, null])), shared: 0, overlap: {}, fetched: new Map(), bodyDates: {}, changes: {}, perf: new Map(), company: null,
  };
  if (!rows.length) return companyWhenEmpty ? { ...data, ...await readDealCompany(dealId, signal) } : data;
  // 応募は案件に結び付いた全部の求人をサーバーがまとめて読む（ids を付けない）。
  const [apps, dates] = await Promise.all([
    readApplications(dealId, signal),
    // 本文の日付の API は 1 回 50 件まで。
    Promise.all(Array.from({ length: Math.ceil(rows.length / 50) }, (_, index) => fetchBodyDates(rows.slice(index * 50, index * 50 + 50).map(row => row.id)))),
  ]);
  if (signal.aborted) return null;
  if (apps.ok) {
    const byId = new Map(apps.data.listings.map(item => [item.listing_id, item]));
    const find = (id: string) => byId.get(id);
    data.applications = new Map(rows.map(row => { const found = find(row.id); return [row.id, found?.by_date && !found.error ? found.by_date : null]; }));
    data.shared = apps.data.shared_applications;
    data.overlap = apps.data.shared_by_date ?? {};
    data.fetched = new Map(rows.map(row => [row.id, applicationsCutoffDate({ overallApplications: { fetchedAt: find(row.id)?.fetched_at } })]));
    data.undated = new Map(rows.map(row => [row.id, find(row.id)?.missing_date ?? 0]));
    data.applicationDays = new Map(rows.flatMap(row => { const found = find(row.id); return found?.application_days && !found.error ? [[row.id, found.application_days] as const] : []; }));
    data.perf = new Map(rows.map(row => [row.id, indeedWeeklyPerformance(weeklyPerfRaw(find(row.id) ?? {}, row.media), row.media, row.media_job_id)]));
  }
  data.applicationsFailed = !apps.ok;
  Object.assign(data, companyFields(apps.ok ? apps.data : null));
  for (const part of dates) {
    if (part.ok && part.data.dates) Object.assign(data.bodyDates, part.data.dates);
    if (part.ok && part.data.changes) Object.assign(data.changes ?? {}, part.data.changes);
  }
  return data;
}

/** 計算に渡す求人。HRハッカーは HubSpot の週ごとの実績 (と取り込んだ課金CSV)、AirWork は HubSpot の週ごとの実績があるものだけ (無い求人は課金データなし)。 */
export function dealInputs(data: DealData, billingByJob: Readonly<Record<string, readonly BillingEntry[]>>): DealListingInput[] {
  return data.rows.map(row => {
    const ended = publicationLabel(row.publication_status) === '掲載終了';
    const billing = row.media === 'airwork' ? perfBillingEntries(data.perf.get(row.id), row.media_job_id) : [...perfBillingEntries(data.perf.get(row.id), row.media_job_id), ...(billingByJob[`hubspot-history-${row.id}`] ?? [])];
    return {
      id: row.id, title: row.title ?? '求人名なし', media: row.media, ended,
      byDate: data.applications.get(row.id) ?? null,
      undated: data.undated?.get(row.id) ?? 0,
      applicationDays: data.applicationDays?.get(row.id),
      billing,
      fetchedDate: data.fetched.get(row.id) ?? null,
      // AirWork の実績が無い求人と、掲載を終えていて課金の記録が 1 つも無い求人（実績を集める前に終わった古い求人など）は、
      // 課金データなしとして課金の合計から外す（1 件でも「分からない」にすると案件の合計が出なくなるため）。
      billingUnavailable: (row.media === 'airwork' && data.perf.get(row.id) === undefined) || (ended && billing.length === 0),
      inOtherDeals: (row.deal_ids?.length ?? 0) > 1,
    };
  });
}

export function dealGroup(data: DealData, billingByJob: Readonly<Record<string, readonly BillingEntry[]>>): DealGroup {
  return { id: data.id, name: data.name, inputs: dealInputs(data, billingByJob), overlap: data.overlap };
}

/** 顧客（事業所）の全部の案件の求人を集める。同じ求人は案件をまたいで 1 回だけ数える（合計は呼び出し側）。 */
export async function loadCompanyDatas(companyId: string, signal: AbortSignal, knownDeals?: CompanyDeal[], onProgress?: (datas: DealData[]) => void): Promise<{ status: 'ready'; datas: DealData[]; notes: string[] } | { status: 'error'; message: string }> {
  const deals = knownDeals ? { ok: true as const, data: { deals: knownDeals } } : await loadCompanyDeals(companyId);
  if (!deals.ok) return { status: 'error', message: 'この事業所の案件を読み込めませんでした。' };
  const wanted = deals.data.deals.slice(0, ROLLUP_RULES.maxDeals);
  // 全体の待ちを区切る。区切りを過ぎても、読めた案件の分は出す。
  const limit = new AbortController();
  const timer = setTimeout(() => { limit.abort(); }, COMPANY_LOAD_TIMEOUT_MS);
  const forward = () => { limit.abort(); };
  signal.addEventListener('abort', forward, { once: true });
  const results: (DealData | null | undefined)[] = wanted.map(() => undefined);
  let next = 0;
  const worker = async () => {
    for (;;) {
      const index = next; next += 1;
      const deal = wanted[index];
      if (!deal || limit.signal.aborted) return;
      const data = await loadDealData(deal.id, deal.name ?? '案件名なし', limit.signal).catch(() => null);
      results[index] = data;
      if (data?.rows.length && !signal.aborted) onProgress?.(results.filter((item): item is DealData => !!item?.rows.length));
    }
  };
  try {
    await Promise.all(Array.from({ length: Math.min(COMPANY_PARALLEL, wanted.length) }, worker));
  } finally {
    clearTimeout(timer);
    signal.removeEventListener('abort', forward);
  }
  if (signal.aborted) return { status: 'error', message: '' };
  const loaded = results.filter((item): item is DealData => !!item?.rows.length);
  // 読み込めなかった = 失敗、または全体の待ちを過ぎて読み始められなかった案件
  const missingDeals = wanted.filter((_, index) => results[index] === null || results[index] === undefined);
  const missing = missingDeals.length;
  const missingNames = missingDeals.map(deal => deal.name?.trim()).filter((name): name is string => Boolean(name));
  const notes: string[] = [];
  if (deals.data.deals.length > wanted.length) notes.push(`案件が多いため、先頭の${String(wanted.length)}件までで集計しています。`);
  if (missing > 0) notes.push(`読み込めなかった案件が ${String(missing)}件あります${missingNames.length ? `（${missingNames.slice(0, 5).join('、')}${missingNames.length > 5 ? ' ほか' : ''}）` : ''}。その案件の求人は合計に含まれていません。`);
  if (loaded.length === 0 && missing > 0) return { status: 'error', message: 'この事業所の求人を読み込めませんでした。' };
  return { status: 'ready', datas: loaded, notes };
}
