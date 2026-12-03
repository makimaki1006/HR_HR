/** 案件ひとつ分の求人・応募・課金を読み込む。案件の画面と事業所の画面が同じものを使う。 */
import { ApiHttpError, apiGet, apiPost, pollJob } from '../../api/client';
import { fetchBodyDates } from './bodyDatesShared';
import { applicationsCutoffDate } from './detailBandModel';
import { indeedWeeklyPerformance, weeklyPerfRaw } from './hubspotListings';
import type { HubSpotListing, HubSpotListingPage } from './hubspotListings';
import type { HrhPerformanceCollection } from './hrhPerformanceModel';
import { companyRollup, dealCutoff, dealTotals, perfBillingEntries } from './dealSummaryModel';
import { ownerParams } from './OwnerTodo';
import { loadCompanyDeals } from './companyDeals';
import type { CompanyDeal } from './companyDeals';
import type { DealGroup, DealListingInput, ListingChanges } from './dealSummaryModel';
import { publicationLabel } from './hubspotListings';
import { todayJst } from './timelineModel';
import type { BillingEntry } from './timelineModel';

interface DealCompanyResponse {
  company?: { id: string; name?: string | null } | null;
  company_lookup_failed?: boolean;
}

export interface ApplicationSummary {
  applications_as_of?: string;
  by_date?: Record<string, number> | null;
  missing_date?: number | null;
  shared_applications?: number | null;
  shared_by_date?: Record<string, number> | null;
}
interface DealApplications extends DealCompanyResponse, ApplicationSummary {
  groups?: Record<string, ApplicationSummary>;
  listings: { listing_id: string; by_date?: Record<string, number>; missing_date?: number; fetched_at?: string; applications_as_of?: string; error?: string; indeed_weekly_perf?: unknown; airwork_weekly_perf?: unknown }[];
}

export interface DealData {
  id: string;
  name: string;
  rows: HubSpotListing[];
  capped: boolean;
  indexBuiltAt?: string;
  asOf?: string;
  scopeDates?: Record<string, number> | null;
  scopeMissing?: number | null;
  missingDates?: Map<string, number>;
  applications: Map<string, Record<string, number> | null>;
  shared: number;
  overlap: Record<string, number>;
  fetched: Map<string, string | null>;
  bodyDates: Record<string, string | null>;
  /** 求人ごとの本文・画像・公開状況の履歴。古い応答には無い。 */
  changes?: Record<string, ListingChanges> | undefined;
  perf: Map<string, HrhPerformanceCollection | undefined>;
  company: { id: string; name: string } | null;
  companyLookupFailed?: boolean;
}

/** 案件ひとつの 1 回の読み取りの待ち。サーバーの締め切り（40 秒）より少し長い。 */
const DEAL_STEP_TIMEOUT_MS = 60_000;
/** 事業所ぜんぶの読み込みの待ち。これを過ぎた案件は「読み込めなかった」として数える。 */
export const COMPANY_LOAD_TIMEOUT_MS = 120_000;
/** 事業所の案件を同時に読む数。HubSpot の呼び出しは関所が順番に通す。 */
const COMPANY_PARALLEL = 3;

function companyFields(response: DealCompanyResponse | null): Pick<DealData, 'company' | 'companyLookupFailed'> {
  const ref = response?.company;
  const name = ref?.name?.trim() ?? '';
  return {
    company: ref?.id ? { id: ref.id, name: name.length > 0 ? name : `事業所 ${ref.id}` } : null,
    companyLookupFailed: response === null || response.company_lookup_failed === true,
  };
}

/** 求人IDを送らず、案件と事業所の関連だけを照会する。 */
export async function readDealCompany(dealId: string, signal: AbortSignal) {
  const result = await apiGet<DealCompanyResponse>(`/api/job-copy/deal-applications?deal=${encodeURIComponent(dealId)}&ids=`, { signal, timeoutMs: DEAL_STEP_TIMEOUT_MS });
  return companyFields(result.ok ? result.data : null);
}

async function readRows(dealId: string, signal: AbortSignal, lookupWhenEmpty: boolean) {
  const params = new URLSearchParams(ownerParams(window.location.search));
  params.set('deal', dealId);
  params.set('sort', 'title');
  params.set('descending', 'false');
  const rows = new Map<string, HubSpotListing>();
  let generation: string | undefined;
  for (;;) {
    params.set('offset', String(rows.size));
    const path = `/api/job-copy/listings?${params.toString()}`;
    const options = { signal, timeoutMs: DEAL_STEP_TIMEOUT_MS };
    let page = await apiGet<HubSpotListingPage>(path, options);
    if (page.ok && page.data.status === 'preparing') {
      page = await pollJob<HubSpotListingPage>(path, { ...options, intervalMs: 2000, isDone: body => body.status === 'ready' });
    }
    if (signal.aborted) return null;
    if (!page.ok) {
      const error = page.error;
      if (lookupWhenEmpty && rows.size === 0 && error instanceof ApiHttpError && error.status === 400
        && typeof error.body === 'object' && error.body !== null && 'code' in error.body && error.body.code === 'listing_deal_not_found') {
        return { rows: [], generation: undefined, asOf: undefined };
      }
      return null;
    }
    if (page.data.status !== 'ready') return null;
    const { listings, next_offset: next, total, index_built_at: builtAt } = page.data;
    if (rows.size && builtAt !== generation) return null;
    generation = builtAt;
    for (const row of listings) {
      if (rows.has(row.id)) return null;
      rows.set(row.id, row);
    }
    if (next == null) return typeof total === 'number' && rows.size !== total ? null : { rows: [...rows.values()], generation, asOf: page.data.applications_as_of };
    if (!listings.length || next !== rows.size) return null;
  }
}

function groupedApplications(groups: Record<string, string[]>, signal: AbortSignal) {
  return apiPost<DealApplications>('/api/job-copy/deal-applications', { groups }, { signal, timeoutMs: COMPANY_LOAD_TIMEOUT_MS });
}

/** 応募の日別値と求人別の費用は同じ応答の基準日で読む。 */
function applyApplicationSummary(data: DealData, summary: ApplicationSummary, asOf: string | undefined, entries: ReadonlyMap<string, DealApplications['listings'][number]>) {
  if (asOf) data.asOf = asOf;
  data.applications = new Map();
  data.fetched = new Map();
  data.perf = new Map();
  data.missingDates = new Map();
  for (const row of data.rows) {
    const entry = entries.get(row.id);
    const cutoff = applicationsCutoffDate({ overallApplications: { asOf: data.asOf ?? entry?.applications_as_of, fetchedAt: entry?.fetched_at } });
    data.applications.set(row.id, cutoff && !entry?.error ? entry?.by_date ?? null : null);
    data.fetched.set(row.id, cutoff);
    if (entry?.missing_date != null) data.missingDates.set(row.id, entry.missing_date);
    data.perf.set(row.id, indeedWeeklyPerformance(weeklyPerfRaw(entry ?? {}, row.media), row.media, row.media_job_id));
  }
  if (summary.by_date !== undefined) data.scopeDates = summary.by_date;
  if (summary.missing_date !== undefined) data.scopeMissing = summary.missing_date;
  data.shared = summary.shared_applications ?? 0;
  data.overlap = summary.shared_by_date ?? {};
}

export async function loadDealData(dealId: string, name: string, signal: AbortSignal, lookupWhenEmpty = false): Promise<DealData | null> {
  const page = await readRows(dealId, signal, lookupWhenEmpty);
  if (!page) return null;
  const { rows } = page;
  const data: DealData = {
    id: dealId, name, rows, capped: false, ...(page.generation ? { indexBuiltAt: page.generation } : {}), ...(page.asOf ? { asOf: page.asOf } : {}),
    applications: new Map(), shared: 0, overlap: {}, fetched: new Map(), missingDates: new Map(), bodyDates: {}, changes: {}, perf: new Map(), company: null,
  };
  if (!rows.length) return lookupWhenEmpty ? { ...data, ...await readDealCompany(dealId, signal) } : data;
  const ids = rows.map(row => row.id);
  const readChanges = async () => {
    for (let offset = 0; offset < ids.length && !signal.aborted; offset += 50) {
      const dates = await fetchBodyDates(ids.slice(offset, offset + 50));
      if (dates.ok) {
        Object.assign(data.bodyDates, dates.data.dates);
        Object.assign(data.changes ??= {}, dates.data.changes);
      }
    }
  };
  const [apps] = await Promise.all([
    ids.length > 30 ? groupedApplications({ [dealId]: ids }, signal)
      : apiGet<DealApplications>(`/api/job-copy/deal-applications?deal=${encodeURIComponent(dealId)}&ids=${ids.map(encodeURIComponent).join(',')}`, { signal, timeoutMs: DEAL_STEP_TIMEOUT_MS }),
    readChanges(),
  ]);
  if (signal.aborted) return null;
  if (apps.ok) {
    const entries = new Map(apps.data.listings.map(entry => [entry.listing_id, entry]));
    applyApplicationSummary(data, apps.data.groups?.[dealId] ?? apps.data, apps.data.applications_as_of, entries);
  }
  return { ...data, ...companyFields(apps.ok ? apps.data : null) };
}

/** 計算に渡す求人。HRハッカーは HubSpot の週ごとの実績 (と取り込んだ課金CSV)、AirWork は HubSpot の週ごとの実績があるものだけ (無い求人は課金データなし)。 */
export function dealInputs(data: DealData, billingByJob: Readonly<Record<string, readonly BillingEntry[]>>): DealListingInput[] {
  return data.rows.map(row => ({
    id: row.id, title: row.title ?? '求人名なし', media: row.media, live: publicationLabel(row.publication_status) === '掲載中', ended: publicationLabel(row.publication_status) === '掲載終了',
    byDate: data.applications.get(row.id) ?? null,
    billing: row.media === 'airwork' ? perfBillingEntries(data.perf.get(row.id), row.media_job_id) : [...perfBillingEntries(data.perf.get(row.id), row.media_job_id), ...(billingByJob[`hubspot-history-${row.id}`] ?? [])],
    fetchedDate: data.fetched.get(row.id) ?? null,
    billingUnavailable: row.media === 'airwork' && data.perf.get(row.id) === undefined,
    inOtherDeals: (row.deal_ids?.length ?? 0) > 1,
  }));
}

export function dealGroup(data: DealData, billingByJob: Readonly<Record<string, readonly BillingEntry[]>>): DealGroup {
  return { id: data.id, name: data.name, inputs: dealInputs(data, billingByJob), overlap: data.overlap };
}

export interface ScopeResult { scope?: ApplicationSummary; incomplete?: boolean }

/** 案件・事業所・事業所の求人表は同じ母集団の28日間を表示する。 */
export function scopeSummary(datas: readonly DealData[], billing: Readonly<Record<string, readonly BillingEntry[]>>, result: ScopeResult) {
  const groups = datas.map(data => dealGroup(data, billing));
  const single = datas.length === 1 ? datas[0] : undefined;
  const { inputs, overlap } = companyRollup(groups, single?.overlap ?? result.scope?.shared_by_date ?? {});
  const scopeDates = result.incomplete ? null : single ? single.scopeDates : result.scope?.by_date ?? null;
  let missingDates = single ? single.scopeMissing : result.scope?.missing_date;
  if (single && missingDates === undefined && single.rows.length === 1) {
    missingDates = single.missingDates?.get(single.rows[0]?.id ?? '');
  }
  const cutoff = result.scope?.applications_as_of ?? single?.asOf ?? dealCutoff(inputs);
  const asOf = cutoff ?? todayJst();
  const totals = dealTotals(inputs, asOf, overlap, cutoff ? scopeDates : null);
  if (result.incomplete || !cutoff) {
    totals.billing = null;
    totals.perApplication = null;
  }
  return { inputs, overlap, scopeDates, missingDates: result.incomplete ? null : missingDates, cutoff, asOf, totals };
}

/** 顧客（事業所）の全部の案件の求人を集める。同じ求人は案件をまたいで 1 回だけ数える（合計は呼び出し側）。 */
export async function loadCompanyDatas(companyId: string, signal: AbortSignal, knownDeals?: CompanyDeal[], onProgress?: (datas: DealData[]) => void, knownDeal?: DealData): Promise<{ status: 'ready'; datas: DealData[]; notes: string[]; incomplete: boolean; scope?: ApplicationSummary } | { status: 'error'; message: string }> {
  const deals = knownDeals ? { ok: true as const, data: { deals: knownDeals } } : await loadCompanyDeals(companyId);
  if (!deals.ok) return { status: 'error', message: 'この事業所の案件を読み込めませんでした。' };
  const wanted = deals.data.deals.filter(deal => deal.listings_total !== 0);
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
      const data = knownDeal?.id === deal.id ? knownDeal : await loadDealData(deal.id, deal.name ?? '案件名なし', limit.signal).catch(() => null);
      results[index] = data;
      if (data?.rows.length && !signal.aborted) onProgress?.(results.filter((item): item is DealData => !!item?.rows.length));
    }
  };
  let scope: ApplicationSummary | undefined;
  try {
    await Promise.all(Array.from({ length: Math.min(COMPANY_PARALLEL, wanted.length) }, worker));
    const complete = results.filter((data): data is DealData => !!data?.rows.length);
    if (complete.length > 1 && results.every(Boolean) && !limit.signal.aborted) {
      const groups = Object.fromEntries(complete.map(data => [data.id, data.rows.map(row => row.id)]));
      const all = await groupedApplications(groups, limit.signal);
      if (all.ok) {
        scope = all.data;
        const entries = new Map(all.data.listings.map(entry => [entry.listing_id, entry]));
        results.forEach((data, index) => {
          if (!data) return;
          const group = all.data.groups?.[data.id];
          if (!group) return;
          const updated = { ...data };
          applyApplicationSummary(updated, group, all.data.applications_as_of, entries);
          results[index] = updated;
        });
      }
    }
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
  if (missing > 0) notes.push(`読み込めなかった案件が ${String(missing)}件あります${missingNames.length ? `（${missingNames.slice(0, 5).join('、')}${missingNames.length > 5 ? ' ほか' : ''}）` : ''}。事業所の合計は未取得です。`);
  if (loaded.length === 0 && missing > 0) return { status: 'error', message: 'この事業所の求人を読み込めませんでした。' };
  const inconsistent = new Set(loaded.map(data => data.indexBuiltAt).filter(Boolean)).size > 1;
  const incomplete = missing > 0 || inconsistent;
  if (inconsistent) notes.push('取得中に求人一覧が更新されました。再取得してください。');
  if (!incomplete && loaded.length > 1 && !scope?.by_date) notes.push('事業所全体の応募数を取得できませんでした。');
  return { status: 'ready', datas: loaded, notes, incomplete, ...(loaded.length > 1 ? { scope: scope ?? { by_date: null } } : {}) };
}
