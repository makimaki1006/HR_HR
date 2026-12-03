import type { CompanyDeal } from './companyDeals';
import { scopeSummary } from './dealSummaryLoad';
import type { DealData, ScopeResult } from './dealSummaryLoad';
import { listingNumbers } from './dealSummaryModel';
import type { ListingNumbers } from './dealSummaryModel';
import type { Billing } from './DealSummary';
import { publicationLabel } from './hubspotListings';
import type { HubSpotListing } from './hubspotListings';
import { formatDateJst } from './format';

/** 求人は顧客内で1回。公開状況は kyuujin_status から正規化済みの索引の値を使う。 */
export function companyListingsModel(rows: readonly HubSpotListing[], datas: readonly DealData[], deals: readonly CompanyDeal[], billing: Billing, flags: ListingFlags = {}, sort: ListingSort = 'changed', scope: ScopeResult = {}) {
  const { inputs, cutoff: asOf, totals, missingDates } = scopeSummary(datas, billing, scope);
  const items = [...new Map(rows.map(row => [row.id, row])).values()].map(row => {
    const input = inputs.find(input => input.id === row.id);
    const changedAt = row.summary?.body_changed_at ?? datas.map(data => data.bodyDates[row.id]).find(Boolean) ?? null;
    return { row, changedAt, live: publicationLabel(row.publication_status) === '掲載中', missingDate: datas.find(data => data.missingDates?.has(row.id))?.missingDates?.get(row.id), numbers: input && asOf ? listingNumbers(input, asOf) : null, flags: shownFlags(flags[row.id]),
      deals: deals.filter(deal => row.deal_ids?.includes(deal.id) === true || datas.some(data => data.id === deal.id && data.rows.some(item => item.id === row.id))) };
  });
  const sorted = sortListingItems(items, sort);
  return { live: sorted.filter(item => item.live), past: sorted.filter(item => !item.live), asOf, totals, missingDates };
}

/** ホーム（listing_home.rs の classify）が求人ごとに付けた分類のキー。求人 ID → キーの並び。 */
export type ListingFlags = Readonly<Record<string, readonly string[]>>;
export interface ListingFlagCard { key: string; title: string; rule: string }
/** 分類の判定に使った数字（求人に付いた週ごとの実績の、最新の週までの4週とその前の4週）。実績が無い求人は null。 */
export interface FlagNumbers { prev_apps: number; recent_apps: number; recent_cost: number; latest_end: string }
export type ListingFlagNumbers = Readonly<Record<string, FlagNumbers | null>>;
export type ListingFlagsResponse = { status: 'preparing' | 'failed' } | { status: 'ready'; flags: ListingFlags; numbers: ListingFlagNumbers; cards: ListingFlagCard[] };

/** タグに添える「判定に使った数字」。例: 前4週 3件 → 直近4週 0件、課金 ¥20,000、〜11/02 の週まで */
export function flagNumbersLabel(numbers: FlagNumbers | null | undefined): string {
  if (!numbers) return '判定に使った数字: 週ごとの実績がありません';
  const [, month, day] = numbers.latest_end.split('-');
  return `判定に使った数字: 前4週 ${String(numbers.prev_apps)}件 → 直近4週 ${String(numbers.recent_apps)}件、課金 ¥${numbers.recent_cost.toLocaleString('ja-JP')}、〜${month ?? ''}/${day ?? ''} の週まで`;
}

/** 表に出す分類と、その短い名前。並びはホームのカードの順。対象外・判定できないは出さない。 */
export const FLAG_LABELS: Readonly<Record<string, string>> = {
  zero_stay: '応募がゼロのまま', to_zero: '応募がゼロになった', less: '応募が減った', more: '応募が増えた', flat: '応募はほぼ同じ',
  costly: '課金が高いまま応募が少ない', stale: 'データが止まっている',
};
const shownFlags = (keys: readonly string[] | undefined) => Object.keys(FLAG_LABELS).filter(key => keys?.includes(key) === true);

/** 「分類」の並べ替えで先に出す分類と、その順。同じ分類の中は今の課金が多い順 → 変更日の新しい順（ホームのカードと同じく課金の多い順）。
 * ほかの分類（増えた・ほぼ同じ）は、この後に変更日の新しい順。 */
export const ATTENTION_ORDER = ['to_zero', 'zero_stay', 'costly', 'less', 'stale'] as const;

export type ListingSort = 'attention' | 'cpa' | 'apps' | 'billing' | 'changed';
export const LISTING_SORTS: readonly { key: ListingSort; label: string }[] = [
  { key: 'attention', label: '応募ゼロ・課金が高い求人を先に' },
  { key: 'cpa', label: '応募1件あたりが高い順' },
  { key: 'apps', label: '直近4週の応募が多い順' },
  { key: 'billing', label: '今の課金（4週）が多い順' },
  { key: 'changed', label: '最後に変えた日が新しい順' },
];

interface SortItem { row: HubSpotListing; changedAt: string | null; numbers: ListingNumbers | null; flags: readonly string[] }
const NO_APPLICATION_RANK = 1e13;
/** 大きいほど先。値がない行は向きによらず最後。応募1件あたりは、課金があり応募が0件の求人をいちばん高いものとして先に置く。 */
function sortValue(item: SortItem, sort: ListingSort): number | null {
  const n = item.numbers;
  switch (sort) {
    case 'attention': { const rank = ATTENTION_ORDER.findIndex(key => item.flags.includes(key)); return rank < 0 ? null : -rank; }
    case 'cpa': return n?.perApplication ?? (n?.billing && n.recent === 0 ? NO_APPLICATION_RANK + n.billing : null);
    case 'apps': return n?.recent ?? null;
    case 'billing': return n?.billing ?? null;
    case 'changed': return null;
  }
}
/** 大きい順。値がない行は最後。 */
function descending(left: number | null, right: number | null): number {
  if (left === right) return 0;
  if (left === null) return 1;
  if (right === null) return -1;
  return right - left;
}
/** 同じ値の中は、最後に本文を変えた日が新しい順 → 求人名 → ID。「分類」の並びだけ、その前に今の課金が多い順を挟む。 */
export function sortListingItems<T extends SortItem>(items: readonly T[], sort: ListingSort): T[] {
  const byChange = (a: T, b: T) => (b.changedAt ?? '').localeCompare(a.changedAt ?? '') || (a.row.title ?? '').localeCompare(b.row.title ?? '', 'ja') || a.row.id.localeCompare(b.row.id);
  return [...items].sort((a, b) => descending(sortValue(a, sort), sortValue(b, sort))
    || (sort === 'attention' && sortValue(a, sort) !== null ? descending(a.numbers?.billing ?? null, b.numbers?.billing ?? null) : 0)
    || byChange(a, b));
}

/** 応募1件あたり。課金があって応募が0件なら「応募0件」と書き、0円と区別する。 */
export function perApplicationLabel(numbers: { recent: number | null; billing: number | null; perApplication: number | null } | null, yen: (value: number | null) => string): string {
  if (numbers?.perApplication != null) return yen(numbers.perApplication);
  if (numbers?.billing == null) return '課金実績未取得';
  return numbers.recent === null ? '応募実績未取得' : '算出不可（応募0件）';
}

/** 掲載終了日を優先。終了予定日時は予定と明記し、実際の終了日と区別する。 */
export function companyListingPeriod(row: HubSpotListing): string {
  const start = formatDateJst(row.listing_started_on, '開始日不明');
  if (publicationLabel(row.publication_status) === '掲載中') return `${start} 〜 今日`;
  const ended = formatDateJst(row.listing_ended_on);
  if (ended) return `${start} 〜 ${ended}`;
  const end = formatDateJst(row.listing_planned_end_on);
  return `${start} 〜 ${end ? `${end}（終了予定）` : '終了日不明'}`;
}
