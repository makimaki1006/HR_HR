// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDraft } from '../../../generated/FlowDraft';
import type { FlowDraftGroup } from '../../../generated/FlowDraftGroup';
import type { FlowDraftResponse } from '../../../generated/FlowDraftResponse';
import type { FlowRecordValue } from '../../../generated/FlowRecordValue';
import type { FlowTask } from '../../../generated/FlowTask';
import MeetingConfirm, { meetingDay } from './MeetingConfirm';

const task: FlowTask = {
  key: 'J07:9001:2026-12-14', junction: 'J07', junction_label: '申込書を作って送る', step_from: 'A ヨミになった',
  action: '申込書を作って送る', assignee_email: 'ops@example.test', assignee_name: '業務 一郎',
  assignee_missing: false, assignee_source: 'confirmed', has_draft: true, object_type: 'deal', object_id: '9001',
  title: '合成会社の案件', started_at: '2026-12-14T00:00:00+09:00', due_on: '2026-12-16', overdue_days: 0, count: null,
  carried_count: null, can_mark_done: false, hubspot_url: 'https://app.hubspot.com/contacts/1/record/0-3/9001/', app_url: null,
};
const draft: FlowDraft = {
  id: 'day:2027-01-05', kind: 'checklist', audience: 'owner', hidden_sources: 0, files: [], title: '1月5日 の商談の確認',
  body_text: '抜け・形の誤り・食い違いはありません（読んだ日 2026-12-15）', mail: null,
  fields: [], sources: [], warnings: [], would_write: [], would_send: [],
  choose: 'all', switch: null, built_at: '2026-12-15T01:00:00Z',
};
const group: FlowDraftGroup = {
  drafter: 'meeting_confirm', label: '申込書の準備', error: null, drafts: [draft], hidden_drafts: 0, actions: [],
};
const response = (records: FlowRecordValue[] = [], viewerIsOwner = true): FlowDraftResponse => ({
  key: task.key, built_at: '2026-12-15T01:00:00Z', groups: [], records, problems: [], viewer_is_owner: viewerIsOwner,
  viewer_can_settle: false,
});
const record: FlowRecordValue = {
  deal_id: '9001', kind: 'meeting_confirmed', sub_id: '', value: '2027-01-05', by: 'ops@example.test', at: '2026-12-11T06:00:00Z',
};
const act = () => vi.fn<(draft: FlowDraft, choice: number | null) => Promise<void>>();
const settle = () => vi.fn<(draftId: string, done: boolean, result: string) => Promise<void>>();
const saveRecord = () => vi.fn<(kind: string, value: string, subId?: string) => Promise<boolean>>();

afterEach(() => { cleanup(); vi.useRealTimers(); });

it('今の商談の日を記録に入れる', async () => {
  const save = saveRecord().mockResolvedValue(true);
  render(<MeetingConfirm task={task} group={group} response={response()} busy={false} act={act()} settle={settle()} saveRecord={save} />);
  fireEvent.click(screen.getByRole('button', { name: '確かめた' }));
  await waitFor(() => { expect(save).toHaveBeenCalledWith('meeting_confirmed', '2027-01-05'); });
  expect((await screen.findByRole('status')).textContent).toContain('確かめた記録を入れました');
});

it('今の商談の日の記録は取り消せる。前の商談の日の記録なら、もう一度確かめられる', async () => {
  const save = saveRecord().mockResolvedValue(true);
  const view = (r: FlowRecordValue) => (
    <MeetingConfirm task={task} group={group} response={response([r])} busy={false} act={act()} settle={settle()} saveRecord={save} />
  );
  const { rerender } = render(view(record));
  expect(screen.queryByRole('button', { name: '確かめた' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: '記録を取り消す' }));
  await waitFor(() => { expect(save).toHaveBeenCalledWith('meeting_confirmed', ''); });
  rerender(view({ ...record, value: '2026-12-20' }));
  expect(screen.getByText(/前の商談の日（2026-12-20）の記録です/)).toBeTruthy();
  expect(screen.getByRole('button', { name: '確かめた' })).toBeTruthy();
});

it('担当でない人には欄を出さない。日の無い名前は読まない', () => {
  render(<MeetingConfirm task={task} group={group} response={response([], false)} busy={false} act={act()} settle={settle()} saveRecord={saveRecord()} />);
  expect(screen.queryByRole('button', { name: '確かめた' })).toBeNull();
  expect(meetingDay('checklist')).toBeNull();
});
