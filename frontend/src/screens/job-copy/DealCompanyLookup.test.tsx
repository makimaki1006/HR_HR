// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DealSummary } from './DealSummary';
import { CompanyView } from './CompanyView';
import { clearCompanyDealsCache } from './companyDeals';

const api = vi.hoisted(() => vi.fn());
vi.mock('../../api/client', async original => ({ ...await original<typeof import('../../api/client')>(), apiGet: api }));
vi.mock('../../components/EChart', () => ({ EChart: () => null }));
vi.mock('./DealContract', () => ({ DealContract: () => null }));
vi.mock('./NextTodo', () => ({ DealNextTodo: () => null }));
vi.mock('./DealFirstGoals', () => ({ DealFirstGoals: () => null }));
vi.mock('./dealInteractions', async original => ({ ...await original<typeof import('./dealInteractions')>(), loadDealInteractions: () => Promise.resolve(null) }));
beforeEach(() => { window.history.replaceState(null, '', '/app/job-copy?deal=1'); clearCompanyDealsCache(); });
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const row = { id: '10', media: 'hrh', media_job_id: 'media-10', title: '配送担当', publication_status: '公開', deal_ids: ['1'] };
const counts = { applications_as_of: '2026-10-12', by_date: { '2026-10-12': 5 }, shared_applications: 0, listings: [{ listing_id: row.id, by_date: { '2026-10-12': 5 }, fetched_at: '2026-10-12' }] };
const ok = (data: object) => ({ ok: true, data });
const failed = { ok: false, error: new Error('unavailable') };
const missing = { company: null, company_lookup_failed: false };
const unknown = { company: null, company_lookup_failed: true };
const unnamed = { company: { id: '7', name: null }, company_lookup_failed: false };
const companies = ok({ company: { id: '7', name: null }, deals: [{ id: '1', name: '案件', current: true, active: true, listings_total: 1, created_at: null }] });
function setup(options: { initial?: object; known?: (company: { id: string; name: string } | null) => void; full?: () => unknown; retry?: () => unknown; companyDeals?: () => unknown; empty?: boolean } = {}) {
  api.mockImplementation((path: string) => {
    if (path.startsWith('/api/job-copy/listings?')) return Promise.resolve(ok({ status: 'ready', listings: options.empty ? [] : [row], next_offset: null }));
    if (path.startsWith('/api/job-copy/deal-applications?')) {
      if (new URLSearchParams(path.split('?')[1]).get('ids') === '') return Promise.resolve(options.retry?.() ?? ok(missing));
      return Promise.resolve(options.full?.() ?? ok({ ...counts, ...options.initial }));
    }
    if (path.includes('/company-deals?')) return Promise.resolve(options.companyDeals?.() ?? companies);
    return Promise.resolve(ok({ dates: {} }));
  });
  const onOpenCompany = vi.fn();
  render(<DealSummary deal={{ id: '1', name: '案件', prefecture: '', title: '', media: '' }} billingByJob={{}} onOpenListing={vi.fn()} onOpenCompany={onOpenCompany} onCompanyKnown={options.known} />);
  return onOpenCompany;
}
const retry = () => screen.getByRole('button', { name: '事業所を再取得' });
const count = async () => (await screen.findByRole('group', { name: /の合計$/ })).querySelector('strong')?.textContent;
const paths = (prefix: string) => api.mock.calls.map(([path]) => String(path)).filter(path => path.startsWith(prefix));

it('関連だけの再照会中・再失敗・復旧後も応募5件を保持し、事業所名が無い場合はIDで開く', async () => {
  let finish: ((reply: unknown) => void) | undefined;
  const onOpen = setup({ initial: unknown, retry: () => new Promise(resolve => { finish = resolve; }) });
  expect(await count()).toBe('5件');
  fireEvent.click(retry());
  await waitFor(() => { expect(finish).toBeTypeOf('function'); });
  expect(screen.getByRole('button', { name: '事業所を再取得中…' }).hasAttribute('disabled')).toBe(true);
  expect(await count()).toBe('5件');
  await act(async () => { finish?.(failed); await Promise.resolve(); });
  expect(await count()).toBe('5件');
  finish = undefined;
  fireEvent.click(retry());
  await waitFor(() => { expect(finish).toBeTypeOf('function'); });
  await act(async () => { finish?.(ok(unnamed)); await Promise.resolve(); });
  fireEvent.click(await screen.findByRole('button', { name: '事業所 7の合計を見る' }));
  expect(onOpen).toHaveBeenCalledWith({ id: '7', name: '事業所 7' });
  expect(screen.queryByRole('button', { name: /事業所を再取得/ })).toBeNull();
  expect(await count()).toBe('5件');
  expect(paths('/api/job-copy/listings?')).toHaveLength(1);
  expect(paths('/api/job-copy/deal-applications?')).toEqual([
    '/api/job-copy/deal-applications?deal=1&ids=10',
    '/api/job-copy/deal-applications?deal=1&ids=',
    '/api/job-copy/deal-applications?deal=1&ids=',
  ]);
});

it('関連なしと確認できた場合は、初回も再照会後も案内を出さない', async () => {
  const known = vi.fn();
  setup({ initial: missing, known });
  expect(await count()).toBe('5件');
  expect(screen.queryByRole('button', { name: /事業所を再取得/ })).toBeNull();
  expect(known).toHaveBeenLastCalledWith(null);
  cleanup();
  setup({ initial: unknown });
  expect(await count()).toBe('5件');
  fireEvent.click(retry());
  await waitFor(() => { expect(screen.queryByRole('button', { name: /事業所を再取得/ })).toBeNull(); });
  expect(await count()).toBe('5件');
  expect(paths('/api/job-copy/company-deals?')).toHaveLength(0);
});

it('求人が0件でも案件の直接リンクでは事業所の関連を確認する', async () => {
  setup({ empty: true, retry: () => failed });
  expect(await screen.findByText('この案件の求人はありません。')).toBeTruthy();
  expect(retry()).toBeTruthy();
  expect(paths('/api/job-copy/deal-applications?')).toEqual(['/api/job-copy/deal-applications?deal=1&ids=']);
});

it('事業所の案件一覧だけが失敗した場合、分かった事業所IDを保ち、失敗した一覧だけを再取得する', async () => {
  const companyDeals = vi.fn().mockResolvedValueOnce(failed).mockResolvedValueOnce(companies);
  setup({ initial: unnamed, companyDeals });
  expect(await count()).toBe('5件');
  fireEvent.click(retry());
  await waitFor(() => { expect(companyDeals).toHaveBeenCalledTimes(2); });
  await waitFor(() => { expect(screen.queryByRole('button', { name: /事業所を再取得/ })).toBeNull(); });
  expect(await count()).toBe('5件');
  expect(paths('/api/job-copy/deal-applications?')).toHaveLength(1);
});

it('URLに事業所IDがある場合はその案件一覧を確認し、関連の再取得は案内しない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?company=7&deal=1');
  setup({ initial: unknown });
  expect(await count()).toBe('5件');
  expect(paths('/api/job-copy/company-deals?company=7')).toHaveLength(1);
  expect(screen.queryByRole('button', { name: /事業所を再取得/ })).toBeNull();
});


it('応募自体も取得できなかった場合は集計も読み直して5件に復旧する', async () => {
  const full = vi.fn().mockResolvedValueOnce(failed).mockResolvedValueOnce(ok({ ...counts, ...missing }));
  setup({ full });
  fireEvent.click(await screen.findByRole('button', { name: '事業所を再取得' }));
  await waitFor(() => { expect(full).toHaveBeenCalledTimes(2); });
  expect(await count()).toBe('5件');
  expect(screen.queryByRole('button', { name: /事業所を再取得/ })).toBeNull();
});

it('IDで開いた事業所は取得できた正式名を表示し、別の事業所の照会失敗時に前の名前を残さない', async () => {
  api.mockImplementation((path: string) => Promise.resolve(path.includes('company=7')
    ? ok({ company: { id: '7', name: '運送事業所' }, deals: [] }) : failed));
  const props = { billingByJob: {}, onName: vi.fn(), onOpenDeal: vi.fn(), onOpenListing: vi.fn() };
  const { rerender } = render(<CompanyView company={{ id: '7', name: '事業所 7' }} {...props} />);
  expect(await screen.findByRole('heading', { name: '運送事業所' })).toBeTruthy();
  expect(props.onName).toHaveBeenCalledWith('運送事業所');
  rerender(<CompanyView company={{ id: '8', name: '' }} {...props} />);
  expect(await screen.findByRole('alert')).toBeTruthy();
  expect(screen.getByRole('heading', { name: '事業所 8' })).toBeTruthy();
  expect(screen.queryByText('運送事業所')).toBeNull();
});
