// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DealSummary } from './DealSummary';
import { HubSpotListingsPanel } from './HubSpotListingsPanel';
import { clearCompanyDealsCache } from './companyDeals';
import type { HubSpotListing } from './hubspotListings';

const api = vi.hoisted(() => vi.fn());
vi.mock('../../api/client', async original => ({ ...await original<typeof import('../../api/client')>(), apiGet: api }));
vi.mock('../../components/EChart', () => ({ EChart: ({ testId }: { testId: string }) => <div data-testid={testId} /> }));
beforeEach(() => { window.history.replaceState(null, '', '/app/job-copy?status=all'); clearCompanyDealsCache(); });
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const row = (id: string, deals: string[], status: string): HubSpotListing => ({ id, media: 'hrh', media_job_id: `m${id}`, account_id: null, title: `求人${id}`, prefecture: null, municipality: null, category: null, publication_status: status, last_csv_detected_at: null, application_count: null, deal_ids: deals });
// 今の案件 d1 には求人 1 と 2、過去の案件 d2（契約終了）には求人 2 と 3。求人 3 は過去の案件にだけ結び付いている。
const byDeal: Record<string, HubSpotListing[]> = { d1: [row('1', ['d1'], '公開中'), row('2', ['d1', 'd2'], '公開中')], d2: [row('2', ['d1', 'd2'], '公開中'), row('3', ['d2'], '公開終了')] };
const dealRow = (id: string, name: string, current: boolean, active: boolean) => ({ id, name, current, active, pipeline_id: '21596025', pipeline_label: 'リクロジ_納品管理', stage_label: active ? '契約中' : '契約終了', created_at: current ? '2026-09-01' : '2025-01-01', contract_start: null, contract_end: null, listings_total: 2, listings_live: 2, recent_apps: 0, recent_cost: null });
function mock(currentIsD1: boolean) {
  api.mockImplementation((url: string) => {
    if (url.includes('company-deals')) return Promise.resolve({ ok: true, data: { company: { id: 'c', name: '会社' }, deals: [dealRow('d1', '今の案件', currentIsD1, true), dealRow('d2', '過去の案件', !currentIsD1, false)] } });
    if (url.includes('deal-applications')) { const deal = /deal=(d\d)/.exec(url)?.[1] ?? ''; return Promise.resolve({ ok: true, data: { shared_applications: 0, company: { id: 'c', name: '会社' }, listings: (byDeal[deal] ?? []).map(l => ({ listing_id: l.id, by_date: {} })) } }); }
    if (url.includes('listing-body-dates')) return Promise.resolve({ ok: true, data: { dates: {} } });
    const deal = new URL(url, 'http://x').searchParams.get('deal') ?? '';
    return Promise.resolve({ ok: true, data: { status: 'ready', total: 2, listings: byDeal[deal] ?? [], titles: [], offset: 0, next_offset: null, refreshing: false, refresh_failed: false, index_built_at: '2026-10-12T00:00:00Z' } });
  });
}
const titles = () => screen.queryAllByRole('button', { name: /^求人\d$/ }).map(b => b.textContent);

it('今の案件の画面も、その案件の求人だけを出して数える（顧客の全案件は「合計を見る」の画面）', async () => {
  mock(true);
  render(<DealSummary deal={{ id: 'd1', name: '今の案件', prefecture: '', title: '', media: '' }} billingByJob={{}} onOpenListing={vi.fn()} />);
  fireEvent.click(await screen.findByRole('tab', { name: '求人' }));
  await waitFor(() => { expect(titles()).toEqual(['求人1', '求人2']); });
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(titles()).toEqual(['求人1', '求人2']);
  const band = screen.getByRole('group', { name: '案件の合計' });
  // 過去の案件にだけ結び付いた求人 3 は入れない。案件の数も出さない。
  expect(band.textContent).toContain('求人 2 件');
  expect(band.textContent).not.toContain('案件 2 件');
  expect(band.textContent).toContain('掲載中 2 ・ 終了 0');
  // 案件の軸（契約中か）は、求人の軸（掲載中か）とは別に出る。
  await waitFor(() => { expect(document.querySelector('.ds-contract')?.textContent).toContain('案件の状態：契約中（契約中） ・ この顧客の今の案件 ・ 作成 2026/09/01'); });
});

it('今の案件でない古い案件の画面は、その案件の求人だけを出す', async () => {
  mock(true);
  render(<DealSummary deal={{ id: 'd2', name: '過去の案件', prefecture: '', title: '', media: '' }} billingByJob={{}} onOpenListing={vi.fn()} />);
  fireEvent.click(await screen.findByRole('tab', { name: '求人' }));
  await waitFor(() => { expect(titles()).toEqual(['求人2', '求人3']); });
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(titles()).toEqual(['求人2', '求人3']);
  expect(document.querySelector('.ds-contract')?.textContent).toContain('案件の状態：契約終了（契約終了） ・ この顧客には新しい案件があります');
});

it('契約中の案件が無い顧客でも、最新の案件（current）の画面はその案件の求人だけを出す', async () => {
  mock(false); // d2 が current（契約中が無いので最新の案件）
  render(<DealSummary deal={{ id: 'd2', name: '過去の案件', prefecture: '', title: '', media: '' }} billingByJob={{}} onOpenListing={vi.fn()} />);
  fireEvent.click(await screen.findByRole('tab', { name: '求人' }));
  await waitFor(() => { expect(titles()).toEqual(['求人2', '求人3']); });
});

it('今の案件でも左の一覧はその案件の求人を読み、掲載状況のボタンは本文の表だけに出る。課金が無い列には理由が出る', async () => {
  mock(true);
  const urls: string[] = [];
  const base = api.getMockImplementation();
  api.mockImplementation((url: string, ...rest: unknown[]) => { if (url.startsWith('/api/job-copy/listings?')) urls.push(url); return (base as (u: string, ...r: unknown[]) => Promise<unknown>)(url, ...rest); });
  render(<><DealSummary deal={{ id: 'd1', name: '今の案件', prefecture: '', title: '', media: '' }} billingByJob={{}} onOpenListing={vi.fn()} /><HubSpotListingsPanel onOpen={vi.fn()} scopeDeal={{ id: 'd1', name: '今の案件' }} /></>);
  fireEvent.click(await screen.findByRole('tab', { name: '求人' }));
  await waitFor(() => { expect(urls.some(url => new URLSearchParams(url.split('?')[1]).get('deal') === 'd1')).toBe(true); });
  expect(urls.some(url => new URLSearchParams(url.split('?')[1]).get('deal') === 'd1,d2')).toBe(false);
  // 掲載状況の切り替えは本文の表の 1 つだけ（左は件数の文だけ）。
  expect(screen.getAllByRole('group', { name: '掲載状況で絞り込む' })).toHaveLength(1);
  // 課金の記録が無い求人の「—」には理由を添える。
  expect(screen.getAllByText('直近4週の課金の記録なし').length).toBeGreaterThan(0);
});
