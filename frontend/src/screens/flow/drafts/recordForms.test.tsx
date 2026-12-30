// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDraftResponse } from '../../../generated/FlowDraftResponse';
import type { FlowRecordValue } from '../../../generated/FlowRecordValue';
import type { FlowTask } from '../../../generated/FlowTask';
import type { DraftViewProps } from '../draftParts';
import CancelApproval from './CancelApproval';
import FirstMeeting from './FirstMeeting';

const record = (kind: string, value: string): FlowRecordValue => ({
  deal_id: '9001', kind, sub_id: '', value, by: 'cs@example.test', at: '2026-12-20T01:00:00Z',
});
function props(records: FlowRecordValue[], owner = true, ok = true) {
  const saveRecord = vi.fn<DraftViewProps['saveRecord']>().mockResolvedValue(ok);
  const response: FlowDraftResponse = {
    key: 'k', built_at: '', groups: [], records, problems: [], viewer_is_owner: owner, viewer_can_settle: false,
  };
  return {
    task: { key: 'k', object_id: '9001' } as FlowTask, response, busy: false, saveRecord, act: vi.fn(), settle: vi.fn(),
    group: { drafter: 'x', label: '', error: null, drafts: [], hidden_drafts: 0, actions: [] },
  };
}

afterEach(() => { cleanup(); });

it('日時を先に入れ、その日を予定日として記録する', async () => {
  const p = props([]);
  const { rerender } = render(<FirstMeeting {...p} />);
  expect(screen.getByRole<HTMLButtonElement>('button', { name: '予定日を記録する' }).disabled).toBe(true);
  fireEvent.change(screen.getByLabelText('決まった日時'), { target: { value: '2026-12-22T14:00' } });
  fireEvent.click(screen.getByRole('button', { name: '日時を入れる' }));
  expect(p.saveRecord).toHaveBeenLastCalledWith('first_mtg_at', '2026-12-22T14:00');
  expect((await screen.findByRole('status')).textContent).toBe('日時を入れました。');

  const q = props([record('first_mtg_at', '2026-12-22T14:00')]);
  rerender(<FirstMeeting {...q} />);
  fireEvent.click(screen.getByRole('button', { name: '2026-12-22 を予定日として記録する' }));
  expect(q.saveRecord).toHaveBeenLastCalledWith('first_mtg_date', '2026-12-22');
});

it('承認は 3 つそろってから記録でき、入れられなければ欄を残す', () => {
  const p = props([], true, false);
  render(<CancelApproval {...p} />);
  const button = screen.getByRole<HTMLButtonElement>('button', { name: '承認を記録する' });
  fireEvent.change(screen.getByLabelText('承認した人'), { target: { value: ' 架空部長 ' } });
  fireEvent.change(screen.getByLabelText('承認した日'), { target: { value: '2026-12-14' } });
  expect(button.disabled).toBe(true);
  fireEvent.change(screen.getByLabelText('理由'), { target: { value: '取り消し' } });
  fireEvent.click(button);
  expect(p.saveRecord).toHaveBeenLastCalledWith(
    'cancel_approval',
    '{"approver":"架空部長","approved_on":"2026-12-14","reason":"取り消し"}',
  );
  expect(screen.getByLabelText<HTMLInputElement>('理由').value).toBe('取り消し');
  expect(screen.queryByRole('status')).toBeNull();
});

it('担当でない人には記録の欄を出さない', () => {
  render(<><FirstMeeting {...props([], false)} /><CancelApproval {...props([], false)} /></>);
  expect(screen.queryAllByRole('button')).toHaveLength(0);
});
