import { expect, it } from 'vitest';
import { AUTO_SAVED_BY, MAX_SAVED, readSaved, savedValue, type SavedReport } from './reportSaveModel';
import type { ReportDraft } from './reportSlidesModel';

const draft = { from: '2026-12-01', to: '2026-12-30', previousFrom: '2026-11-01', previousTo: '2026-11-30', mtg: null, addressee: '', subject: '', owner: '', meetingOn: '2026-12-30', off: [], texts: {} } as unknown as ReportDraft;
const item = (savedAt: string, savedBy: string | null): SavedReport => ({ savedAt, savedBy, draft });
const value = (items: SavedReport[]) => JSON.stringify({ version: 1, items });
const ats = (raw: string | null) => readSaved(raw).map(x => x.savedAt);

it('見張り役の下書きがあっても、人が保存すると人の分は直近3件が残る（D67）', () => {
  // 人2・人1 のあとに見張り役が保存した
  const now = [item('2026-12-03', AUTO_SAVED_BY), item('2026-12-02', '担当'), item('2026-12-01', null)];
  const next = savedValue(readSaved(value(now)), item('2026-12-04', '担当'));
  expect(ats(next)).toEqual(['2026-12-04', '2026-12-03', '2026-12-02', '2026-12-01']);
  const humans = readSaved(next).filter(x => x.savedBy !== AUTO_SAVED_BY);
  expect(humans).toHaveLength(MAX_SAVED);
});

it('人の分は3件まで、見張り役の分は枠の外に1件まで', () => {
  const now = [item('2026-12-05', AUTO_SAVED_BY), item('2026-12-04', '担当'), item('2026-12-03', '担当'), item('2026-12-02', '担当'), item('2026-12-01', AUTO_SAVED_BY)];
  expect(ats(value(now))).toEqual(['2026-12-05', '2026-12-04', '2026-12-03', '2026-12-02']);
  // 人が足すと、いちばん古い人の分だけが落ちる
  expect(ats(savedValue(readSaved(value(now)), item('2026-12-06', '担当')))).toEqual(['2026-12-06', '2026-12-05', '2026-12-04', '2026-12-03']);
  // 見張り役が足すと、前の見張り役の分と置き換わる
  expect(ats(savedValue(readSaved(value(now)), item('2026-12-06', AUTO_SAVED_BY)))).toEqual(['2026-12-06', '2026-12-04', '2026-12-03', '2026-12-02']);
});
