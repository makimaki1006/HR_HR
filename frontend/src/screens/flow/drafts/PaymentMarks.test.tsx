// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDraft } from '../../../generated/FlowDraft';
import type { FlowPaymentRow } from '../../../generated/FlowPaymentRow';
import type { FlowTask } from '../../../generated/FlowTask';
import type { PaymentMark } from '../draftParts';
import PaymentMarks from './PaymentMarks';

const row = (deal_id: string, more: Partial<FlowPaymentRow>): FlowPaymentRow => ({
  deal_id, company: `架空${deal_id}`, plan: '', amount: '110,000 円', booked_on: '2026-10-20', due_on: '2026-11-30',
  overdue: true, mark: '', mark_by: '', mark_at: '', sheet: null, conflict: false, hubspot_url: '', ...more,
});
const draft = (payments: FlowPaymentRow[]): FlowDraft => ({
  id: 'marks', kind: 'checklist', audience: 'owner', hidden_sources: 0, files: [], title: '請求ごとの入金の印',
  body_text: null, mail: null, fields: [], payments, sources: [], warnings: [], would_write: [], would_send: [],
  choose: 'all', switch: null, built_at: '2026-12-15T01:00:00Z',
});
const by = { mark_by: 'acct@example.test', mark_at: '2026-12-14T01:00:00Z' };
const rows = [
  row('1', {}),
  row('2', { mark: 'not_paid', ...by }),
  row('3', { mark: 'paid', ...by }),
];

const saveMarks = vi.fn((marks: PaymentMark[]) =>
  Promise.resolve({ saved: marks.map((m) => m.deal_id), changed: [] as string[] }),
);

function show(payments: FlowPaymentRow[], owner = true) {
  saveMarks.mockClear();
  const save = vi.fn<(id: string, kind: string, value: string, base: string) => Promise<boolean>>().mockResolvedValue(true);
  render(
    <PaymentMarks
      task={{ key: 'J16d:cal:2026-12-14' } as FlowTask}
      group={{ drafter: 'payments', label: '入金の確かめ', error: null, drafts: [draft(payments)], hidden_drafts: 0, actions: [] }}
      response={{ key: '', built_at: '', groups: [], records: [], problems: [], viewer_is_owner: owner, viewer_can_settle: false }}
      busy={false}
      act={() => Promise.resolve()}
      settle={() => Promise.resolve()}
      saveRecord={() => Promise.resolve(true)}
      saveDealRecord={save}
      savePaymentMarks={saveMarks}
    />,
  );
  return save;
}

afterEach(cleanup);

it('請求ごとに印を入れ、直し、取り消せる。見ていた値も渡す', () => {
  const save = show(rows);
  expect(screen.getByText('入金を見る請求 2 件')).toBeTruthy();
  expect(screen.getByText('確かめた請求 1 件')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '架空1（1）を「まだ入っていない」にする' }));
  fireEvent.click(screen.getByRole('button', { name: '架空2（2）を「確かめた」にする' }));
  fireEvent.click(screen.getByRole('button', { name: '架空3（3）の印を取り消す', hidden: true }));
  expect(save.mock.calls).toEqual([
    ['1', 'payment_check', 'not_paid', ''],
    ['2', 'payment_check', 'paid', 'not_paid'],
    ['3', 'payment_check', '', 'paid'],
  ]);
});

it('シートと食い違う請求は、確かめた分でも畳まない', () => {
  show([row('3', { mark: 'paid', sheet: '入金がまだ合っていない', conflict: true, ...by })]);
  expect(screen.getByText('入金を見る請求 1 件')).toBeTruthy();
  expect(screen.getByText('▲ 印と食い違っています')).toBeTruthy();
});

it('担当でない人には押す所を出さない', () => {
  show(rows, false);
  expect(screen.queryAllByRole('button', { hidden: true })).toHaveLength(0);
});

it('選んだ件数を見せて 1 回で「確かめた」にし、元の印に戻せる', async () => {
  show(rows);
  expect(screen.getByRole<HTMLButtonElement>('button', { name: '選んだ 0 件を「確かめた」にする' }).disabled).toBe(true);
  fireEvent.click(screen.getAllByRole('checkbox', { name: '全部選ぶ', hidden: true })[0] ?? document.body);
  fireEvent.click(screen.getByRole('button', { name: '選んだ 2 件を「確かめた」にする' }));
  expect(saveMarks).toHaveBeenLastCalledWith([
    { deal_id: '1', value: 'paid', base: '' },
    { deal_id: '2', value: 'paid', base: 'not_paid' },
  ]);
  fireEvent.click(await screen.findByRole('button', { name: 'この 2 件を元に戻す' }));
  expect(saveMarks).toHaveBeenLastCalledWith([
    { deal_id: '1', value: '', base: 'paid' },
    { deal_id: '2', value: 'not_paid', base: 'paid' },
  ]);
});

it('確かめた分は、後からでもまとめて取り消せる', () => {
  show(rows);
  fireEvent.click(screen.getByRole('checkbox', { name: '架空3（3）を選ぶ', hidden: true }));
  fireEvent.click(screen.getByRole('button', { name: '選んだ 1 件の印を取り消す', hidden: true }));
  expect(saveMarks).toHaveBeenLastCalledWith([{ deal_id: '3', value: '', base: 'paid' }]);
});
