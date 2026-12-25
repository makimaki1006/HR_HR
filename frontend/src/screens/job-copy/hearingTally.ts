/**
 * 応募理由（応募動機・勤務条件の優先順位）と電話ヒアリングの選択式の答えを、項目ごとに数える（純関数）。
 * 1 件の応募は、1 項目につき 1 回だけ数える。複数選べる項目は、選んだ選択肢ごとに 1 件ずつ数える。
 */
import type { PhoneHearingTally } from '../../generated/PhoneHearingTally';
import { UNCATEGORIZED_OCCUPATION } from './applyReasonCrosstabModel';
import type { ApplyReasonReport, ApplyReasonRow } from './applyReasonCrosstabModel';

export const MOTIVE_FIELD = '応募動機';
export const PRIORITY_FIELD = '勤務条件の優先順位（①〜③のどれか）';

function answersOf(row: ApplyReasonRow): { field: string; options: string[] }[] {
  const motive = [...new Set(row.selections.filter(s => s.source_property === 'oubodouki_1').map(s => s.label))];
  const priority = [...new Set(row.selections.filter(s => s.source_property.startsWith('kinmujoukennoyuusenjuni_')).map(s => s.label))];
  return [
    ...(motive.length ? [{ field: MOTIVE_FIELD, options: motive }] : []),
    ...(priority.length ? [{ field: PRIORITY_FIELD, options: priority }] : []),
    ...(row.hearing ?? []),
  ];
}

const countOrder = (label: string) => Number(label.replace(/社(以上)?$/, ''));

export function tallyRows(rows: readonly ApplyReasonRow[], fieldOrder: readonly string[]): { answeredRows: number; tallies: PhoneHearingTally[] } {
  const byField = new Map<string, { answered: number; multiple: boolean; counts: Map<string, number> }>();
  let answeredRows = 0;
  for (const row of rows) {
    const answers = answersOf(row);
    if (answers.length) answeredRows += 1;
    for (const answer of answers) {
      const entry = byField.get(answer.field) ?? { answered: 0, multiple: false, counts: new Map<string, number>() };
      entry.answered += 1;
      entry.multiple ||= answer.options.length > 1;
      for (const option of answer.options) entry.counts.set(option, (entry.counts.get(option) ?? 0) + 1);
      byField.set(answer.field, entry);
    }
  }
  const order = [MOTIVE_FIELD, PRIORITY_FIELD, ...fieldOrder];
  const tallies = [...byField.entries()]
    .sort(([a], [b]) => (order.indexOf(a) + 1 || order.length + 1) - (order.indexOf(b) + 1 || order.length + 1))
    .map(([label, entry]) => {
      const options = [...entry.counts.entries()].map(([option, count]) => ({ label: option, count }));
      if (label.endsWith('社数')) options.sort((a, b) => countOrder(a.label) - countOrder(b.label));
      else options.sort((a, b) => b.count - a.count || a.label.localeCompare(b.label, 'ja'));
      return { label, answered: entry.answered, multiple: entry.multiple, options };
    });
  return { answeredRows, tallies };
}

/** 期間（と職種）で絞った応募を数える。 */
/** 電話ヒアリングの答えだけがある応募の読み方（画面に添える）。 */
export const HEARING_SCOPE_NOTE = '電話ヒアリングの答えだけがある応募は、就業状況・保有資格（選択）・業務経験・経験社数のどれかが記録されている応募から数えています。同じ求人への同じ方の2回目以降は数えません。';
export const HEARING_UNAVAILABLE_NOTE = '電話ヒアリングの選択肢を読めなかったため、いまは応募理由だけを数えています。電話ヒアリングの項目は出していません。';

export function tallyReport(report: ApplyReasonReport, opts: { months: number; occupation?: string | null }) {
  const since = report.periods.find(p => p.months === opts.months)?.since ?? '';
  const rows = report.rows.filter(row => row.date >= since && (!opts.occupation || (row.occupation ?? UNCATEGORIZED_OCCUPATION) === opts.occupation));
  return { since, rows: rows.length, hearingUnavailable: report.hearing_unavailable === true, ...tallyRows(rows, report.hearing_fields ?? []) };
}
