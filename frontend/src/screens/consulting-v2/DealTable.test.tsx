// @vitest-environment happy-dom
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { DealTable } from './DealTable';
import type { DealRow } from './types';

afterEach(cleanup);

it.each([
  [{ contact_early: true, not_started: false }, '始まって30日未満', false],
  [{ contact_early: true, not_started: true }, '開始前', false],
  [{ contact_early: false, not_started: false }, '記録が見つからない', true],
] as const)('接触が無い案件は、始めて30日たったときだけ赤くする %#', (early, words, red) => {
  const row = { deal_id: '1', name: '架空の案件', flags: [], n_contact: 0, days_since_contact: null, ...early } as unknown as DealRow;
  render(<DealTable rows={[row]} columns={['contact']} onOpen={() => undefined} caption="一覧" />);
  expect(screen.getByText('最後の接触（契約期間内）')).toBeTruthy();
  expect(screen.getByText(words).classList.contains('cv2-red')).toBe(red);
});
