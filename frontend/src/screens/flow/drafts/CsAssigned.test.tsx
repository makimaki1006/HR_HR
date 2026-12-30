// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDraft } from '../../../generated/FlowDraft';
import type { FlowDraftGroup } from '../../../generated/FlowDraftGroup';
import type { FlowDraftResponse } from '../../../generated/FlowDraftResponse';
import type { FlowRecordValue } from '../../../generated/FlowRecordValue';
import type { FlowTask } from '../../../generated/FlowTask';
import CsAssigned from './CsAssigned';

const task: FlowTask = {
  key: 'J17b:9001:1767225600', junction: 'J17b', junction_label: '担当決定の連絡', step_from: 'CS の担当が決まった',
  action: '顧客へ担当決定を知らせて初回 MTG の日を決める', assignee_email: 'cs@example.test', assignee_name: '担当 一郎',
  assignee_missing: false, assignee_source: 'deal_field', has_draft: true, object_type: 'deal', object_id: '9001',
  title: '合成会社の案件', started_at: '2026-12-14T00:00:00+09:00', due_on: '2026-12-15', overdue_days: 0, count: null,
  can_mark_done: false, hubspot_url: 'https://app.hubspot.com/contacts/1/record/0-3/9001/', app_url: '/app/job-copy?deal=9001',
};
const draft = (over: Partial<FlowDraft> = {}): FlowDraft => ({
  id: 'mail', kind: 'mail', audience: 'owner', hidden_sources: 0, files: [], title: '担当決定の知らせ（顧客あての下書き。表示とコピーだけ）',
  body_text: '合成会社 御中\n\nお世話になっております。', mail: { to: ['customer@example.test'], cc: [], subject: '担当のご挨拶' },
  fields: [], sources: [], warnings: ['空いている枠は Zoom の予定だけで見ています。'], would_write: [], would_send: [],
  choose: 'all', switch: null, built_at: '2026-12-15T01:00:00Z', ...over,
});
const group = (drafts: FlowDraft[]): FlowDraftGroup => ({
  drafter: 'cs_assigned', label: '担当決定の知らせと初回 MTG の候補日', error: null, drafts, hidden_drafts: 0, actions: [],
});
const response = (records: FlowRecordValue[] = [], viewerIsOwner = true): FlowDraftResponse => ({
  key: task.key, built_at: '2026-12-15T01:00:00Z', groups: [], records, problems: [], viewer_is_owner: viewerIsOwner,
  viewer_can_settle: false,
});
const record: FlowRecordValue = {
  deal_id: '9001', kind: 'first_mtg_date', sub_id: '', value: '2026-12-20', by: 'cs@example.test', at: '2026-12-20T01:00:00Z',
};
const saveRecord = () => vi.fn<(kind: string, value: string, subId?: string) => Promise<boolean>>();
const act = () => vi.fn<(draft: FlowDraft, choice: number | null) => Promise<void>>();
const settle = () => vi.fn<(draftId: string, done: boolean, result: string) => Promise<void>>();

afterEach(() => { cleanup(); });

it('下書きは表示とコピーだけで、予定日は記録になる', async () => {
  const save = saveRecord().mockResolvedValue(true);
  render(<CsAssigned task={task} group={group([draft()])} response={response()} busy={false} act={act()} settle={settle()} saveRecord={save} />);
  expect(screen.getByText('担当決定の知らせ（顧客あての下書き。表示とコピーだけ）')).toBeTruthy();
  expect(screen.getByText('customer@example.test')).toBeTruthy();
  expect(screen.getByText('空いている枠は Zoom の予定だけで見ています。')).toBeTruthy();
  expect(screen.getByRole('button', { name: '本文をコピー' })).toBeTruthy();
  // 顧客へ送るボタンは無い
  expect(screen.queryByRole('button', { name: /送る|送信/ })).toBeNull();

  const button = screen.getByRole<HTMLButtonElement>('button', { name: '記録する' });
  expect(button.disabled).toBe(true);
  fireEvent.change(screen.getByLabelText('予定日'), { target: { value: '2026-12-22' } });
  expect(button.disabled).toBe(false);
  fireEvent.click(button);
  await waitFor(() => { expect(save).toHaveBeenCalledWith('first_mtg_date', '2026-12-22'); });
  expect(save).toHaveBeenCalledTimes(1);
  expect((await screen.findByRole('status')).textContent).toBe('記録を入れました。');
  // 入れ直せる（押したあとの欄は空に戻る）
  expect(screen.getByLabelText<HTMLInputElement>('予定日').value).toBe('');
});

it('いまの記録を人と時刻つきで出す', () => {
  render(<CsAssigned task={task} group={group([draft()])} response={response([record])} busy={false} act={act()} settle={settle()} saveRecord={saveRecord()} />);
  expect(screen.getByText(/いまの記録: 2026-12-20（cs@example\.test・2026\/12\/20 10:00）/)).toBeTruthy();
});

it('記録を入れられなかったときは知らせない（親が理由を出す）', async () => {
  const save = saveRecord().mockResolvedValue(false);
  render(<CsAssigned task={task} group={group([draft()])} response={response()} busy={false} act={act()} settle={settle()} saveRecord={save} />);
  fireEvent.change(screen.getByLabelText('予定日'), { target: { value: '2026-12-22' } });
  fireEvent.click(screen.getByRole('button', { name: '記録する' }));
  await waitFor(() => { expect(save).toHaveBeenCalledTimes(1); });
  expect(screen.queryByRole('status')).toBeNull();
  // 入れた値は残す（押し直せる）
  expect(screen.getByLabelText<HTMLInputElement>('予定日').value).toBe('2026-12-22');
});

it('記録の欄は HubSpot に書かない説明を出す', () => {
  render(<CsAssigned task={task} group={group([draft({ id: 'record', kind: 'fields', title: '初回 MTG の予定日の記録', body_text: null, mail: null })])} response={response()} busy={false} act={act()} settle={settle()} saveRecord={saveRecord()} />);
  expect(screen.getByText('顧客と決めた日を入れてください（HR_HR の記録。HubSpot には書きません）。')).toBeTruthy();
});

it('担当でない人には予定日の欄を出さない', () => {
  render(<CsAssigned task={task} group={group([draft()])} response={response([], false)} busy={false} act={act()} settle={settle()} saveRecord={saveRecord()} />);
  expect(screen.queryByRole('button', { name: '記録する' })).toBeNull();
});
