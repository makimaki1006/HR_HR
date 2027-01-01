// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDealRecords } from '../../generated/FlowDealRecords';
import { DealRecords } from './DealRecords';
import { parseDealId } from './dealRecordsUrl';

const body: FlowDealRecords = {
  deal_id: '9001', deal_name: '合成会社の案件', hubspot_url: 'https://app.hubspot.com/contacts/1/record/0-3/9001/',
  kinds: [
    { kind: 'first_mtg_at', label: '初回 MTG の日時', input: 'date_time', per_listing: false },
    { kind: 'prepublish_ok', label: '掲載前の確認をした日', input: 'date', per_listing: true },
    { kind: 'cancel_approval', label: 'キャンセルの承認', input: 'approval', per_listing: false },
  ],
  records: [
    { deal_id: '9001', kind: 'first_mtg_at', sub_id: '', value: '2026-12-22T14:00', by: 'cs@example.test', at: '2026-12-16T01:00:00Z' },
    { deal_id: '9001', kind: 'cancel_approval', sub_id: '', value: '{"approver":"架空部長","approved_on":"2026-12-14","reason":"都合"}', by: 'cs@example.test', at: '2026-12-16T01:00:00Z' },
  ],
  history: [
    { kind: 'first_mtg_at', sub_id: '', before: '2026-12-20T14:00', after: '2026-12-22T14:00', by: 'cs@example.test', at: '2026-12-16T01:00:00Z' },
    { kind: 'prepublish_ok', sub_id: '88', before: '2026-12-15', after: '', by: 'cs2@example.test', at: '2026-12-16T01:00:00Z' },
  ],
  meetings: [
    { start: '2026-12-20T14:00', state: 'done', result: 'https://example.test/old', by: 'cs@example.test', at: '2026-12-15T01:00:00Z', current: false },
  ],
  listing_names: { '88': '合成の求人' },
  problems: ['前の会議が残っています（2026-12-20 14:00）。要らなければ Zoom で消してください'],
};
const json = (value: unknown, status = 200) =>
  new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('行が無くても案件の記録を開き、見ていた値を添えて直す', async () => {
  const puts: [string, unknown][] = [];
  vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
    if (init?.method === 'PUT') {
      puts.push([url, JSON.parse(init.body as string)]);
      return Promise.resolve(puts.length === 1 ? json({ ok: true }) : json({ message: '見ていた後で、ほかの人がこの記録を変えています。' }, 409));
    }
    return Promise.resolve(json(body));
  }));
  render(<DealRecords dealId="9001" />);
  expect(await screen.findByText('合成会社の案件')).toBeTruthy();
  expect(screen.getByRole('alert').textContent).toContain('前の会議が残っています');
  // 直した人・前の値
  expect(screen.getByText('2026-12-20 14:00')).toBeTruthy();
  expect(screen.getByText('cs2@example.test')).toBeTruthy();
  expect(screen.getByText(/架空部長・2026-12-14・都合/)).toBeTruthy();
  expect(screen.getByText(/いまの日時と違う/)).toBeTruthy();

  const at = screen.getByLabelText<HTMLInputElement>('初回 MTG の日時');
  expect(at.value).toBe('2026-12-22T14:00');
  fireEvent.change(at, { target: { value: '2026-12-25T10:30' } });
  fireEvent.click(screen.getByRole('button', { name: '初回 MTG の日時を保存する' }));
  await waitFor(() => { expect(screen.getByText('記録を直しました。')).toBeTruthy(); });
  expect(puts[0]).toEqual(['/api/flow/records/9001/first_mtg_at', { value: '2026-12-25T10:30', sub_id: '', base: '2026-12-22T14:00' }]);

  // 取り消した求人の記録も入れ直せる。先に変えられていたら、そう出す
  fireEvent.change(screen.getByLabelText('合成の求人 の掲載前の確認をした日'), { target: { value: '2026-12-16' } });
  fireEvent.click(screen.getByRole('button', { name: '合成の求人 の掲載前の確認をした日を保存する' }));
  expect(await screen.findByText(/ほかの人がこの記録を変えています/)).toBeTruthy();
  expect(puts[1]?.[1]).toEqual({ value: '2026-12-16', sub_id: '88', base: '' });
});

it('記録を直した後に返ってきた注意を、入れた欄の中に出す', async () => {
  vi.stubGlobal('fetch', vi.fn((_url: string, init?: RequestInit) =>
    Promise.resolve(init?.method === 'PUT' ? json({ ok: true, notice: 'この契約の分か確かめてください' }) : json(body))));
  render(<DealRecords dealId="9001" />);
  fireEvent.change(await screen.findByLabelText('初回 MTG の日時'), { target: { value: '2026-12-25T10:30' } });
  fireEvent.click(screen.getByRole('button', { name: '初回 MTG の日時を保存する' }));
  const caution = await screen.findByText('▲ この契約の分か確かめてください');
  expect(caution.closest('section')?.getAttribute('aria-label')).toBe('初回 MTG の日時の記録');
});

it('担当でない人には、断られた理由だけを出す', async () => {
  vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(json({ code: 'owner_only', message: '担当の人だけが使えます' }, 403))));
  render(<DealRecords dealId="9001" />);
  expect((await screen.findByRole('alert')).textContent).toBe('担当の人だけが使えます');
  expect(screen.queryByRole('button', { name: /保存/ })).toBeNull();
});

it('取引の番号は、番号か取引の URL からだけ読む', () => {
  expect(parseDealId(' 9001 ')).toBe('9001');
  expect(parseDealId('https://app.hubspot.com/contacts/1/record/0-3/9001/')).toBe('9001');
  expect(parseDealId('https://example.test/app/job-copy?deal=9001&x=1')).toBe('9001');
  expect(parseDealId('https://app.hubspot.com/contacts/1/record/0-1/9001/')).toBeNull();
  expect(parseDealId('')).toBeNull();
});
