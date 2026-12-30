// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { WinbackListResponse } from '../../generated/WinbackListResponse';
import { CallQueueScreen } from './CallQueueScreen';
import { modeUrl } from './CrmModeSwitch';
import { DEFAULT_FILTERS, scopeMatches } from './queueModel';
import { deferredFetcher, makeItem, makeResponse, okCatalogFetch, okMetadataFetch, okUserFetch, resetDockStorage } from './queueTestUtil';
import { WINBACK_NOTE, WINBACK_RESULT_NOTE, winbackFetch, winbackList } from './winbackList';

beforeEach(() => { resetDockStorage(); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('一覧の URL を見分け、取引・応募へ移ると外れる', () => {
  expect(winbackList('?list=winback')).toBe(true);
  expect(winbackList('?view=queue')).toBe(false);
  expect(modeUrl('?list=winback', false)).toBe('?');
  expect(modeUrl('?list=winback', true)).toBe('?crmMode=applicants');
});

it('応答を架電一覧の形に直し、続きと読み直しを渡す', async () => {
  const body: WinbackListResponse = {
    items: [makeItem('1')], next_after: 50, days: 90, excluded: { blocked: 2, newer_deal: 1, unread: 1, no_phone: 3 },
    partial: { missing_contacts: 0, missing_companies: 0, failed: [], excluded: { no_phone: 0, stop_reason: 0, out_of_scope: 0 }, unknown_stages: 0 },
    generated_at: '2026-10-05T03:00:00Z',
  };
  const urls: string[] = [];
  vi.stubGlobal('fetch', (url: string) => {
    urls.push(url);
    return Promise.resolve(new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } }));
  });
  const r = await winbackFetch(DEFAULT_FILTERS, '25', new AbortController().signal, true);
  expect(urls[0]).toContain('/api/crm/call-queue/winback?after=25&fresh=1');
  if (!r.ok) throw new Error('fetch');
  expect(r.data.next_cursor).toBe('50');
  expect(r.data.partial.excluded).toEqual({ no_phone: 3, stop_reason: 2, out_of_scope: 2 });
  expect(scopeMatches(r.data.scope, DEFAULT_FILTERS)).toBe(true);
});

it('別の一覧として出し、絞り込み・ステージの移動・架電結果の入力は出さない', async () => {
  const { calls, fetcher } = deferredFetcher();
  render(<CallQueueScreen winback catalogFetcher={okCatalogFetch} metadataFetcher={okMetadataFetch} userFetcher={okUserFetch} fetcher={fetcher} initialSearch="?list=winback" />);
  await act(async () => {
    calls[0]?.resolve({ ok: true, data: makeResponse(calls[0].filters, [
      makeItem('1', { winback: { churned_on: '2026-06-01', notices: ['かける前に確かめてください'] } }),
    ], { partial: { missing_contacts: 0, missing_companies: 0, failed: [], excluded: { no_phone: 0, stop_reason: 2, out_of_scope: 1 }, unknown_stages: 0 } }) });
    await Promise.resolve();
  });
  expect(screen.getByTestId('winback-note').textContent).toBe(WINBACK_NOTE);
  expect(screen.getByRole('link', { name: '再契約の先' }).getAttribute('aria-current')).toBe('page');
  expect(screen.queryByRole('form', { name: '絞り込みと並び替え' })).toBeNull();
  expect(screen.queryByTestId('open-stage-breakdown')).toBeNull();
  expect(screen.getByTestId('queue-row-winback').textContent).toContain('2026/06/01');
  expect(screen.getByText(/かける前に確かめてください/)).toBeTruthy();
  expect(screen.getByText('同じ会社に架電禁止・ブロックの取引があるため 2 件を除きました')).toBeTruthy();
  const row = document.querySelector('.cq-row-button');
  if (!row) throw new Error('row');
  fireEvent.click(row);
  await waitFor(() => { expect(screen.getByText(WINBACK_RESULT_NOTE)).toBeTruthy(); });
  expect(document.querySelector('form[aria-label="架電結果の入力"]')).toBeNull();
});
