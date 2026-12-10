/**
 * 「週ごとの応募」の累計グラフに重ねる比べる線と、閲覧数からの予想応募数。
 * 数え方はユーザー未合意の案（サーバー側は src/handlers/job_copy_live/weekly_benchmark.rs）:
 *  - 起点: 案件の詳細は契約開始日、求人のページは掲載開始日を 0 日目にして、7 日ごとの経過週でそろえる。
 *  - 平均の単位: 求人 1 件あたりの累計応募数。案件の詳細では「この案件の求人数 × 1 件あたり平均」にして同じ軸に重ねる。
 *  - 平均はグラフの週数まで通して記録のある集まりだけで出す。足りなければ線を短くする。同じ職種の求人が 5 件未満なら線を出さない。
 *  - 同じ職種: 求人の職種（HRハッカーは Indeed表示職種名、AirWork は職種）を応募の分析と同じ区分に寄せる。案件はその求人で一番多い区分。
 *  - 予想応募数: 閲覧数の累計 × 応募 ÷ 閲覧（全求人の合計どうし。同じ職種が 5 件以上あればそちらを優先）。
 */
import { useEffect, useState } from 'react';
import { apiGet } from '../../api/client';
import { performanceBasis } from './hrhPerformanceModel';
import type { HrhPerformanceCollection, HrhPerformanceRow, PerformanceBasis } from './hrhPerformanceModel';
import { addDays, countApplications, daysBetween } from './timelineModel';

export interface BenchPoint { mean: number | null; n: number }
export interface BenchRate { apps: number; views: number; listings: number; per_view: number | null }
export interface WeeklyBenchmark {
  status: 'ready';
  min_n: number;
  /** 案件ごと（契約開始から）の、求人 1 件あたりの累計の平均。 */
  deals_all: BenchPoint[];
  /** 求人ごと（掲載開始から）の累計の平均。 */
  listings_all: BenchPoint[];
  /** 同じ職種（求人の職種から自動で決めた区分）。職種が分からなければ null。 */
  title: { name: string; listings: number; enough: boolean; line: BenchPoint[] | null; rate: BenchRate } | null;
  rate_all: BenchRate;
  /**
   * 案件の比べる線（2026-12-09 決定）: 契約の更新をまたいで通しで、この案件の求人それぞれの掲載開始からの日数に
   * 「ふつうの求人 1 件」の累計を当てはめて足したもの。expected[k] は通しの開始から 7×k 日目までの累計。
   * 案件で見ていない・出せないときは null（古いサーバーの応答には無い）。
   */
  deal_expected?: DealExpected | null;
}
export interface DealExpected {
  /** 通しの開始日（最初の契約の開始日）。 */
  start: string;
  deals: { id: string; start: string }[];
  expected: number[];
  listings: number;
  before_start: number;
  /** 「ふつうの求人 1 件」の線を作った求人の数と、その線（掲載から w 週の累計）。 */
  population: number;
  /** 線を作った求人の掲載開始の下限（YYYY-MM-DD）。古い応答では無い。 */
  population_from?: string;
  /** 6/10 以降の求人だけでは足りない週から先を延ばした内訳（延ばした最初の週・下限の日・求人の数）。 */
  tail?: { week: number; from: string; listings: number } | null;
  curve: number[];
}
export type BenchmarkState = { status: 'loading' } | { status: 'preparing' } | { status: 'failed' } | { status: 'off' } | { status: 'ready'; data: WeeklyBenchmark };

/** 比べる相手。案件の詳細は案件、求人のページは求人。 */
export type BenchTarget = { deal: string } | { listing: string };

/**
 * 比べる線をサーバーから読む。同じ職種はサーバーが求人の職種から自動で決める（案件は一番多い区分）。
 * weeks はグラフの週の数。平均は、その週数まで通して記録のある集まりだけで出す（週で母数が入れ替わらない）。
 */
export function useWeeklyBenchmark(target: BenchTarget | null, weeks: number, enabled: boolean): BenchmarkState {
  const [state, setState] = useState<{ key: string; value: BenchmarkState } | null>(null);
  const on = enabled && target !== null && weeks > 0;
  const params = target === null ? '' : new URLSearchParams({ ...('deal' in target ? { deal: target.deal } : { listing: target.listing }), weeks: String(weeks) }).toString();
  const key = `${on ? '1' : '0'}|${params}`;
  useEffect(() => {
    if (!on) return undefined;
    const controller = new AbortController();
    void apiGet<WeeklyBenchmark | { status: 'preparing' | 'failed' }>(`/api/job-copy/weekly-benchmark?${params}`, { signal: controller.signal, timeoutMs: 30_000 }).then(result => {
      if (controller.signal.aborted) return;
      const data = result.ok ? result.data : null;
      const valid = data !== null && data.status === 'ready' && 'deals_all' in data && Array.isArray(data.deals_all) && Array.isArray(data.listings_all) && typeof data.rate_all === 'object';
      const value: BenchmarkState = data === null ? { status: 'failed' } : valid ? { status: 'ready', data: data } : data.status === 'preparing' ? { status: 'preparing' } : { status: 'failed' };
      setState({ key, value });
    });
    return () => { controller.abort(); };
  }, [key, on, params]);
  if (!on) return { status: 'off' };
  return state?.key === key ? state.value : { status: 'loading' };
}

export interface BenchLines {
  /** 弊社の全案件（求人）の平均。経過週ごと。 */
  all: (number | null)[];
  /** 同じ職種の平均。出せないとき null。 */
  same: (number | null)[] | null;
  /** 同じ職種の線を出していない理由（線を出しているときは null）。 */
  sameNote: string | null;
  /** all が「この案件の求人がふつうに応募を集めた場合」の線のとき true（無ければ平均の線）。 */
  expected?: boolean;
}

/** グラフの週にそろえる。線の終わりに値を添えるため、後ろの空きは詰める。 */
const align = (points: readonly BenchPoint[], length: number, scale: number): (number | null)[] => {
  const out = Array.from({ length }, (_, week) => { const mean = points[week]?.mean; return mean === null || mean === undefined ? null : Math.round(mean * scale * 100) / 100; });
  while (out.length > 0 && out.at(-1) === null) out.pop();
  return out;
};

/**
 * 案件の比べる線を、グラフの週にそろえる。グラフの i 番目の点は通しの開始から 7×(i+1) 日目までの累計なので、
 * expected の i+1 番目を使う。scale は 1 件あたりで見るときの割る数。
 */
export function expectedLines(expected: DealExpected, length: number, divide: number): BenchLines {
  const all = Array.from({ length }, (_, index) => { const value = expected.expected[index + 1]; return value === undefined ? null : Math.round(value / divide * 100) / 100; });
  while (all.length > 0 && all.at(-1) === null) all.pop();
  return { all, same: null, sameNote: null, expected: true };
}

/**
 * 比べる線を、グラフの週（先頭が起点の週）にそろえる。
 * kind: 'deal' は契約開始から・求人 1 件あたり × scale（この案件の求人数）、'listing' は掲載開始から・そのまま。
 */
export function benchLines(data: WeeklyBenchmark, kind: 'deal' | 'listing', length: number, scale: number): BenchLines {
  const factor = kind === 'deal' ? scale : 1;
  const all = align(kind === 'deal' ? data.deals_all : data.listings_all, length, factor);
  const title = data.title;
  if (!title) return { all, same: null, sameNote: '求人の職種が分からないため、同じ職種の線は出していません。' };
  if (!title.enough || !title.line) return { all, same: null, sameNote: `同じ職種（${title.name}）で比べられる${kind === 'deal' ? '案件' : '求人'}が少ないため、同じ職種の線は出していません。` };
  return { all, same: align(title.line, length, factor), sameNote: null };
}

/** 閲覧数。合計の記録はそのまま、有料だけの記録は有料と無料の内訳が両方あるときだけ足す（サーバーと同じ決まり）。 */
export function rowViews(row: Pick<HrhPerformanceRow, 'impressions' | 'sponsored' | 'organic'>, basis: PerformanceBasis): number | null {
  if (basis === 'total') return row.impressions;
  const sponsored = row.sponsored?.impressions ?? null;
  const organic = row.organic?.impressions ?? null;
  return sponsored === null || organic === null ? null : sponsored + organic;
}

export interface ExpectedView {
  /** 閲覧数の累計 × 率（閲覧数のある週だけ積み上げる）。 */
  expected: number[];
  /** 同じ週だけの実際の応募の累計。 */
  actual: number[];
  perView: number;
  /** 使った率の名前。 */
  basis: string;
  weeksWithViews: number;
  views: number;
}

/** 使う率。同じ職種で閲覧数のある求人が 5 件以上あればそちら、無ければ全体。 */
export function pickRate(data: WeeklyBenchmark): { perView: number; label: string; listings: number } | null {
  const own = data.title?.rate;
  if (data.title && own?.per_view != null && own.listings >= data.min_n) return { perView: own.per_view, label: `同じ職種（${data.title.name}）`, listings: own.listings };
  const all = data.rate_all;
  return all.per_view != null && all.per_view > 0 ? { perView: all.per_view, label: '弊社の全求人', listings: all.listings } : null;
}

/** 週ごとの閲覧数と応募（閲覧数のある週だけ値を持つ）から、予想と実際の累計を作る。 */
export function expectedFrom(views: readonly (number | null)[], apps: readonly (number | null)[], perView: number, basis: string): ExpectedView | null {
  let expected = 0; let actual = 0; let withViews = 0; let total = 0;
  const e: number[] = []; const a: number[] = [];
  views.forEach((view, index) => {
    const app = apps[index];
    if (view !== null && view > 0 && app !== null && app !== undefined) { expected += view * perView; actual += app; withViews += 1; total += view; }
    e.push(Math.round(expected * 10) / 10); a.push(actual);
  });
  return withViews === 0 ? null : { expected: e, actual: a, perView, basis, weeksWithViews: withViews, views: total };
}

/** 予想より多い・少ないの言い方。差が 1 件未満・2 割未満のときは「ほぼ同じ」。 */
export function expectedVerdict(view: ExpectedView): string {
  const last = view.expected.at(-1) ?? 0;
  const actual = view.actual.at(-1) ?? 0;
  const diff = actual - last;
  if (Math.abs(diff) < 1 || Math.abs(diff) < last * 0.2) return 'ほぼ予想どおりです';
  return diff > 0 ? '予想より多く応募が来ています' : '予想より応募が少なめです';
}

/**
 * 案件の累計の週ごとに、閲覧数と応募を求人ごとに突き合わせて足す。
 * 閲覧数が記録されている求人・週だけ数える（その求人のその週の応募を、その週の閲覧数と対にする）。
 */
export interface DealViewPairs {
  views: (number | null)[];
  apps: (number | null)[];
  /** 媒体ごとの、累計の期間の応募すべて（all）と、閲覧数と対にできた応募（counted）。 */
  byMedia: { media: string; all: number; counted: number }[];
}

export function dealViewPairs(weeks: readonly string[], contractStart: string | null, inputs: readonly { id: string; media?: string; byDate: Record<string, number> | null }[], perf: ReadonlyMap<string, HrhPerformanceCollection | undefined>): DealViewPairs {
  const views: (number | null)[] = weeks.map(() => null);
  const apps: (number | null)[] = weeks.map(() => null);
  const media = new Map<string, { all: number; counted: number }>();
  const first = weeks[0];
  const last = weeks.at(-1);
  for (const input of inputs) {
    if (!input.byDate || first === undefined || last === undefined) continue;
    const own = media.get(input.media ?? '') ?? { all: 0, counted: 0 };
    media.set(input.media ?? '', own);
    own.all += countApplications(input.byDate, contractStart !== null && contractStart > first ? contractStart : first, addDays(last, 7));
    const collection = perf.get(input.id);
    if (!collection) continue;
    const basis = performanceBasis(collection);
    // 累計の区切り（契約開始から 7 日ごと、または月曜始まり）のうち、実績の週の始まりが入る区切りに置く。
    // 応募はその実績の週と同じ 7 日で数える（閲覧数と応募の期間をそろえる）。
    for (const row of collection.rows) {
      const view = rowViews(row, basis);
      if (view === null || row.period_start < first) continue;
      const index = Math.floor(daysBetween(first, row.period_start) / 7);
      if (index >= weeks.length) continue;
      const from = contractStart !== null && contractStart > row.period_start ? contractStart : row.period_start;
      const counted = countApplications(input.byDate, from, addDays(row.period_start, 7));
      views[index] = (views[index] ?? 0) + view;
      apps[index] = (apps[index] ?? 0) + counted;
      if (view > 0) own.counted += counted;
    }
  }
  return { views, apps, byMedia: [...media].map(([key, value]) => ({ media: key, ...value })) };
}

const GAP_LABELS: Record<string, string> = { hrh: 'HRハッカー', airwork: 'AirWork', reclogi: 'リクロジ' };

/**
 * 予想と比べていない応募（missing = 応募すべて − 比べた応募）の媒体ごとの内訳。
 * 媒体ごとの差の合計が missing と合うときだけ返す（合わなければ内訳を出さず件数だけにする）。
 */
export function expectedGap(byMedia: readonly { media: string; all: number; counted: number }[], missing: number): { label: string; count: number }[] | undefined {
  if (missing <= 0) return undefined;
  const parts = byMedia.map(item => ({ label: GAP_LABELS[item.media] ?? 'その他', count: item.all - item.counted })).filter(item => item.count > 0);
  return parts.reduce((sum, item) => sum + item.count, 0) === missing ? parts : undefined;
}
