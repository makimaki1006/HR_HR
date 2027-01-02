// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowPracticeHandover } from '../../generated/FlowPracticeHandover';
import { HANDOVER_FIXTURE, PracticeHandover } from './PracticeHandover';

const calls: { method: string; body: unknown }[] = [];
const done = vi.fn();

async function show(data: Partial<FlowPracticeHandover> = {}) {
  calls.length = 0;
  done.mockClear();
  vi.stubGlobal('fetch', vi.fn((_: string, init?: RequestInit) => {
    calls.push({ method: init?.method ?? 'GET', body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
    return Promise.resolve(new Response(JSON.stringify({ ...HANDOVER_FIXTURE, ...data }), { status: 200, headers: { 'content-type': 'application/json' } }));
  }));
  render(<PracticeHandover dealId="7001" dealName="【練習】架空運輸" refreshKey={0} fixture={false} onDone={done} />);
  await screen.findByText(/商談:/);
}

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('FS を選んで押すと、その人で 1 回送る。許していない人は選べない', async () => {
  await show({ needs_pick: true, can_run: false });
  const button = screen.getByRole<HTMLButtonElement>('button', { name: 'この FS に渡す' });
  expect(button.disabled).toBe(true);
  expect(screen.getByRole<HTMLOptionElement>('option', { name: /架空 花子/ }).disabled).toBe(true);
  fireEvent.change(screen.getByLabelText(/商談に出る FS/), { target: { value: '501' } });
  fireEvent.click(button);
  await vi.waitFor(() => { expect(done).toHaveBeenCalledTimes(1); });
  expect(calls.at(-1)).toEqual({ method: 'POST', body: { deal_id: '7001', owner_id: '501' } });
  expect(screen.queryByRole('button', { name: '続きを動かす' })).toBeNull();
});

it('段ごとの結果と前の会議を出し、止まった所から続ける', async () => {
  await show();
  const text = document.body.textContent;
  expect(text).toContain('取引の担当を FS に替える: ✓ できた');
  expect(text).toContain('FS の Zoom で会議を作る: × できなかった');
  expect(text).toContain('前の会議が残っています');
  fireEvent.click(screen.getByRole('button', { name: '続きを動かす' }));
  await vi.waitFor(() => { expect(done).toHaveBeenCalledTimes(1); });
  expect(calls.at(-1)?.body).toEqual({ deal_id: '7001' });
});

it('自分で取ったアポは、選ぶ欄を出さない', async () => {
  await show({ candidates: [], steps: HANDOVER_FIXTURE.steps.slice(1) });
  expect(screen.queryByLabelText(/商談に出る FS/)).toBeNull();
});

it('初回 MTG は、担当と日時が決まるまで出さず、決まったら段を出して続ける', async () => {
  let steps: FlowPracticeHandover['steps'] = [];
  const urls: string[] = [];
  const stub = (url: string) => {
    urls.push(url);
    return Promise.resolve(new Response(JSON.stringify({ ...HANDOVER_FIXTURE, candidates: [], needs_pick: true, steps }), { status: 200, headers: { 'content-type': 'application/json' } }));
  };
  vi.stubGlobal('fetch', vi.fn(stub));
  const props = { flow: 'first-mtg', dealId: '7001', dealName: '【練習】架空運輸', fixture: false, onDone: done } as const;
  const view = render(<PracticeHandover {...props} refreshKey={0} />);
  await vi.waitFor(() => { expect(urls).toHaveLength(1); });
  expect(urls[0]).toContain('/api/flow/practice/first-mtg?deal=7001');
  expect(document.body.textContent).toBe('');
  steps = HANDOVER_FIXTURE.steps;
  view.rerender(<PracticeHandover {...props} refreshKey={1} />);
  await screen.findByText('初回 MTG: 【練習】架空運輸');
  fireEvent.click(screen.getByRole('button', { name: '続きを動かす' }));
  await vi.waitFor(() => { expect(urls).toHaveLength(3); });
  expect(urls[2]).toMatch(/first-mtg$/);
});
