/**
 * 求人のライフライン: 掲載開始から掲載終了まで（掲載中なら今日まで）を、1週1列で並べる。
 * 週は月曜はじまり。行は 課金・閲覧数・クリック数・応募数（HubSpot に記録された応募日）・応募数（媒体の集計）。
 * 0 は 0 として出す。データの元が無い行だけ null（画面では「—」か「データなし」）。
 */
import type { JobCopyRecord } from './data';
import { applicationsCutoffDate, billingInWindow } from './detailBandModel';
import type { ListingEvent } from './listingEventsModel';
import { addDays, countApplications, daysBetween, todayJst } from './timelineModel';
import type { BillingEntry } from './timelineModel';

export interface LifelineWeek {
  /** 月曜の日付。 */
  start: string;
  /** この週の本文・給与・画像の変更（連携開始は除く）。 */
  changes: ListingEvent[];
  billing: number | null;
  impressions: number | null;
  clicks: number | null;
  /** HubSpot に記録された応募（応募日がこの週のもの）。応募の日別データが無いとき null。 */
  hubspotApplications: number | null;
  /** 媒体（Indeed / AirWork）の集計の応募数。 */
  mediaApplications: number | null;
}
export interface Lifeline {
  weeks: LifelineWeek[];
  applicationCutoff?: string | null;
  /** 掲載開始・掲載終了・今日の列（無ければ null）。 */
  startIndex: number | null;
  endIndex: number | null;
  todayIndex: number | null;
  /** 週ごとの実績（閲覧数・クリック数・媒体の応募数）の元データがあるか。 */
  hasPerformance: boolean;
  /** HRハッカーの求人は Indeed に出ているので、実績は「HRハッカー（Indeed）」と書く。 */
  mediaLabel: 'HRハッカー（Indeed）' | 'AirWork' | 'リクロジ';
}

export const mondayOf = (date: string) => addDays(date, -((new Date(`${date}T00:00:00Z`).getUTCDay() + 6) % 7));

/** 日付が入る列の番号。範囲の外は null。 */
export function weekIndex(lifeline: Pick<Lifeline, 'weeks'>, date: string): number | null {
  const first = lifeline.weeks[0]?.start;
  if (!first) return null;
  const index = Math.floor(daysBetween(first, date) / 7);
  return index >= 0 && index < lifeline.weeks.length ? index : null;
}

export function buildLifeline(job: JobCopyRecord, events: readonly ListingEvent[], billing: readonly BillingEntry[], now: Date = new Date()): Lifeline | null {
  const today = todayJst(now);
  const mediaLabel = job.media === 'リクロジ' ? 'リクロジ' : job.media === 'AirWork' || job.media === 'Airワーク' ? 'AirWork' : 'HRハッカー（Indeed）';
  const startEvent = events.find(event => event.kind === 'start');
  const first = startEvent?.date ?? events.map(event => event.date).sort()[0];
  if (!first || first > today) return null;
  const lastState = [...events].reverse().find(event => event.date <= today && (event.kind === 'end' || event.kind === 'revive'));
  const endDate = lastState?.kind === 'end' ? lastState.date : today;
  const lastDay = endDate < first ? first : endDate;
  const firstMonday = mondayOf(first);
  const weeks: LifelineWeek[] = [];
  const perf = job.hrhPerformance?.rows ?? [];
  const byDate = job.overallApplications?.byDate;
  const applicationCutoff = applicationsCutoffDate(job);
  for (let monday = firstMonday; monday <= lastDay; monday = addDays(monday, 7)) {
    const sunday = addDays(monday, 6);
    const through = sunday < lastDay ? sunday : lastDay;
    const appEnd = applicationCutoff && applicationCutoff < through ? applicationCutoff : through;
    const row = perf.find(item => item.period_start <= monday && monday <= item.period_end && item.period_end <= today);
    weeks.push({
      start: monday,
      changes: events.filter(event => (event.kind === 'content' || event.kind === 'image') && event.previousVersionId !== null && event.date >= monday && event.date <= through),
      billing: billingInWindow(billing, monday, through),
      impressions: row ? row.impressions : null,
      clicks: row ? row.clicks : null,
      hubspotApplications: byDate && applicationCutoff && monday <= appEnd ? countApplications(byDate, monday, addDays(appEnd, 1)) : null,
      mediaApplications: row ? row.applications : null,
    });
  }
  const lifeline: Lifeline = { weeks, applicationCutoff, startIndex: null, endIndex: null, todayIndex: null, hasPerformance: perf.length > 0, mediaLabel };
  lifeline.startIndex = startEvent ? weekIndex(lifeline, startEvent.date) : null;
  lifeline.endIndex = lastState?.kind === 'end' ? weekIndex(lifeline, lastState.date) : null;
  lifeline.todayIndex = lastState?.kind === 'end' ? null : weekIndex(lifeline, today);
  return lifeline;
}
