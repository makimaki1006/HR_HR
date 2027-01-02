// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowPracticeDates } from '../../generated/FlowPracticeDates';
import { DATES_FIXTURE, PracticeFirstDates } from './PracticeFirstDates';

const calls: { url: string; method: string; body: unknown }[] = [];
const done = vi.fn();

function show(data: Partial<FlowPracticeDates> = {}) {
  calls.length = 0;
  done.mockClear();
  vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
    calls.push({ url, method: init?.method ?? 'GET', body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
    return Promise.resolve(new Response(JSON.stringify({ ...DATES_FIXTURE, ...data }), { status: 200, headers: { 'content-type': 'application/json' } }));
  }));
  render(<PracticeFirstDates dealId="7001" dealName="【練習】架空運輸" refreshKey={0} fixture={false} onDone={done} />);
}

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('担当の CS と空いている候補日を 1 つ選ぶと、後半の口を 1 回だけ呼ぶ', async () => {
  show();
  const button = await screen.findByRole<HTMLButtonElement>('button', { name: 'この担当と日時に決める' });
  expect(button.disabled).toBe(true);
  const radios = screen.getAllByRole<HTMLInputElement>('radio');
  expect(radios.map((r) => r.disabled)).toEqual([true, false, false]);
  const last = radios.at(-1);
  if (last === undefined) throw new Error('選ぶ欄がありません');
  fireEvent.click(last);
  fireEvent.click(button);
  await vi.waitFor(() => { expect(done).toHaveBeenCalledTimes(1); });
  expect(calls.slice(1)).toEqual([{ url: '/api/flow/practice/first-mtg', method: 'POST', body: { deal_id: '7001', cs_id: '501', at: '2027-01-21T14:00' } }]);
});

it('候補日を足して保存すると、全部をまとめて送る。直している間は選べない', async () => {
  show();
  fireEvent.click(await screen.findByRole('button', { name: '候補日を足す' }));
  expect(screen.queryByRole('button', { name: 'この担当と日時に決める' })).toBeNull();
  fireEvent.change(screen.getByLabelText('候補日 3'), { target: { value: '2027-01-22T09:00' } });
  fireEvent.click(screen.getByRole('button', { name: '候補日を保存する' }));
  await vi.waitFor(() => { expect(done).toHaveBeenCalledTimes(1); });
  expect(calls.at(-1)).toEqual({ url: '/api/flow/practice/first-dates', method: 'PUT', body: { deal_id: '7001', dates: ['2027-01-20T10:00', '2027-01-21T14:00', '2027-01-22T09:00'] } });
});

it('合う CS がいなければ、FS に別の候補日を聞いてもらう。出す時でなければ何も出さない', async () => {
  show({ step: 'ask_again', candidates: [] });
  await screen.findByText('次は FS: 別の候補日を聞いてください');
  expect(document.body.textContent).toContain('架空 四郎: Zoom の予定を読めませんでした');
  cleanup();
  show({ step: 'none' });
  await vi.waitFor(() => { expect(document.body.textContent).toBe(''); });
});
