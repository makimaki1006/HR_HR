// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { FlowUnitsPanel, UNITS_FIXTURE } from './FlowUnits';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it('チームで絞って選んだ人だけを、読んだときの版つきで保存する', async () => {
  const bodies: unknown[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((_url: string, init?: RequestInit) => {
      if (typeof init?.body === 'string') bodies.push(JSON.parse(init.body));
      return Promise.resolve(
        new Response(JSON.stringify(UNITS_FIXTURE), { status: 200, headers: { 'content-type': 'application/json' } }),
      );
    }),
  );
  render(<FlowUnitsPanel />);
  await waitFor(() => { expect(screen.getByTestId('flow-units-people')).toBeTruthy(); });
  expect(screen.getByTestId('flow-units-recheck').textContent).toContain('1 人います');
  // 絞る前に選んだ、チームの違う人は保存に入らない
  fireEvent.click(screen.getByLabelText('架空 五郎 を選ぶ'));
  fireEvent.change(screen.getByLabelText('HubSpot のチームで絞る'), { target: { value: '架空チーム A' } });
  fireEvent.click(screen.getByLabelText('架空 二郎 を選ぶ'));
  fireEvent.change(screen.getByLabelText('ユニットの名前'), { target: { value: '第1ユニット' } });
  fireEvent.click(screen.getByText('選んだ 1 人をこのユニットで確かめる'));
  await waitFor(() => { expect(screen.getByText('1 人分を保存しました。')).toBeTruthy(); });
  expect(bodies).toEqual([{ version: 't1', changes: [{ email: 'b@example.com', unit: '第1ユニット' }] }]);
});
