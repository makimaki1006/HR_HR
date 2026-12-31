// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDraft } from '../../../generated/FlowDraft';
import type { FlowDraftGroup } from '../../../generated/FlowDraftGroup';
import type { FlowDraftResponse } from '../../../generated/FlowDraftResponse';
import type { FlowRecordValue } from '../../../generated/FlowRecordValue';
import type { FlowTask } from '../../../generated/FlowTask';
import OrderSent, { OrderReturned } from './OrderSent';

const task: FlowTask = {
  key: 'J10:9001:2026-12-14', junction: 'J10', junction_label: '申込書を作って送る', step_from: 'A ヨミになった',
  action: '申込書を作って送る', assignee_email: 'ops@example.test', assignee_name: '業務 一郎',
  assignee_missing: false, assignee_source: 'confirmed', has_draft: true, object_type: 'deal', object_id: '9001',
  title: '合成会社の案件', started_at: '2026-12-14T00:00:00+09:00', due_on: '2026-12-16', overdue_days: 0, count: null,
  carried_count: null, can_mark_done: false, hubspot_url: 'https://app.hubspot.com/contacts/1/record/0-3/9001/', app_url: null,
};
const draft: FlowDraft = {
  id: 'checklist', kind: 'checklist', audience: 'owner', hidden_sources: 0, files: [], title: '申込書の準備（読んだ日 2026-12-15）',
  body_text: '抜け・形の誤り・食い違いはありません（読んだ日 2026-12-15）', mail: null,
  fields: [], sources: [], warnings: [], would_write: [], would_send: [],
  choose: 'all', switch: null, built_at: '2026-12-15T01:00:00Z',
};
const group: FlowDraftGroup = {
  drafter: 'order_prep', label: '申込書の準備', error: null, drafts: [draft], hidden_drafts: 0, actions: [],
};
const response = (records: FlowRecordValue[] = [], viewerIsOwner = true): FlowDraftResponse => ({
  key: task.key, built_at: '2026-12-15T01:00:00Z', groups: [], records, problems: [], viewer_is_owner: viewerIsOwner,
  viewer_can_settle: false,
});
const record: FlowRecordValue = {
  deal_id: '9001', kind: 'order_sent', sub_id: '', value: '2026-12-11', by: 'ops@example.test', at: '2026-12-11T06:00:00Z',
};
const act = () => vi.fn<(draft: FlowDraft, choice: number | null) => Promise<void>>();
const settle = () => vi.fn<(draftId: string, done: boolean, result: string) => Promise<void>>();
const saveRecord = () => vi.fn<(kind: string, value: string, subId?: string) => Promise<boolean>>();

afterEach(() => { cleanup(); vi.useRealTimers(); });

it('送った日を記録に入れる（既定は今日）', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(new Date('2026-12-15T01:00:00Z'));
  const save = saveRecord().mockResolvedValue(true);
  render(<OrderSent task={task} group={group} response={response()} busy={false} act={act()} settle={settle()} saveRecord={save} />);
  expect(screen.getByText('申込書の準備（読んだ日 2026-12-15）')).toBeTruthy();
  expect(screen.getByLabelText<HTMLInputElement>('送った日').value).toBe('2026-12-15');
  expect(screen.queryByRole('button', { name: '記録を取り消す' })).toBeNull();
  fireEvent.change(screen.getByLabelText('送った日'), { target: { value: '2026-12-14' } });
  fireEvent.click(screen.getByRole('button', { name: '送った日を記録する' }));
  await waitFor(() => { expect(save).toHaveBeenCalledWith('order_sent', '2026-12-14'); });
  expect((await screen.findByRole('status')).textContent).toBe('送った日を入れました。');
});

it('いまの記録を人と時刻つきで出し、取り消せる', async () => {
  const save = saveRecord().mockResolvedValue(true);
  render(<OrderSent task={task} group={group} response={response([record])} busy={false} act={act()} settle={settle()} saveRecord={save} />);
  expect(screen.getByText(/いまの記録: 2026-12-11（ops@example\.test・2026\/12\/11 15:00）/)).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '記録を取り消す' }));
  await waitFor(() => { expect(save).toHaveBeenCalledWith('order_sent', ''); });
  expect((await screen.findByRole('status')).textContent).toBe('記録を取り消しました。');
});

it('担当でない人には記録の欄を出さない', () => {
  render(<OrderSent task={task} group={group} response={response([record], false)} busy={false} act={act()} settle={settle()} saveRecord={saveRecord()} />);
  expect(screen.queryByLabelText('送った日')).toBeNull();
});

it('返った日を入れて取り消せる。申込書が返ってきた行には、返った日の欄だけを出す', async () => {
  const save = saveRecord().mockResolvedValue(true);
  const props = { task, group, busy: false, act: act(), settle: settle(), saveRecord: save };
  const { unmount } = render(<OrderSent {...props} response={response([record])} />);
  fireEvent.change(screen.getByLabelText('返った日'), { target: { value: '2026-12-14' } });
  fireEvent.click(screen.getByRole('button', { name: '返った日を記録する' }));
  await waitFor(() => { expect(save).toHaveBeenCalledWith('order_returned', '2026-12-14'); });
  unmount();
  render(<OrderReturned {...props} response={response([record, { ...record, kind: 'order_returned' }])} />);
  expect(screen.queryByLabelText('送った日')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: '返った日の記録を取り消す' }));
  await waitFor(() => { expect(save).toHaveBeenCalledWith('order_returned', ''); });
});
