// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ListingCheckScreen } from './ListingCheckScreen';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('更新時に残った区分を保持し、消えた区分は解除する。空・取得失敗・再試行も区別する', async () => {
  let categories = ['A', 'B'];
  let status = 200;
  const fetcher = vi.fn((url: string) => Promise.resolve(url.startsWith('/api/listing-check/checks')
    ? new Response(JSON.stringify({ checks: [], warning: null }), { headers: { 'Content-Type': 'application/json' } })
    : new Response(JSON.stringify({
    hrh_listings: categories.length, airwork_listings: 0, airwork_pending: 0, checked_at: '2026-12-01T00:00:00Z', total_listings: categories.length, flagged_listings: categories.length,
    ended_listings: 0, unconfirmed_listings: 0, min_wage_source: 'fixture',
    counts: categories.map(category => ({ category, label: `区分${category}`, count: 1, severity: 'strong' })),
    findings: categories.map(category => ({ media_label: 'HRハッカー', category, category_label: `区分${category}`, severity: 'strong',
      listing_id: category, hrh_id: category, name: `求人${category}`, detail: `指摘${category}`, prefecture: '東京都', hrh_url: null, hubspot_url: '' })),
  }), { status, headers: { 'Content-Type': 'application/json' } })));
  vi.stubGlobal('fetch', fetcher);
  window.history.replaceState(null, '', '/app/listing-check?view=now');
  render(<ListingCheckScreen />);
  fireEvent.click(await screen.findByRole('button', { name: /区分A/ }));
  const reload = () => fireEvent.click(screen.getByRole('button', { name: '最新にする' }));
  categories = ['A', 'C'];
  reload();
  await screen.findByRole('button', { name: /区分C/ });
  expect(screen.getByRole('button', { name: /区分A/ }).getAttribute('aria-pressed')).toBe('true');
  expect(screen.queryByText('求人C')).toBeNull();
  categories = ['B'];
  reload();
  expect(await screen.findByText('求人B')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'すべて' }).getAttribute('aria-pressed')).toBe('true');
  status = 503;
  reload();
  expect((await screen.findByRole('alert')).textContent).toContain('HubSpot');
  status = 200;
  categories = [];
  reload();
  expect(await screen.findByText('指摘はありません。')).toBeTruthy();
  await waitFor(() => { expect(screen.queryByRole('alert')).toBeNull(); });
});
