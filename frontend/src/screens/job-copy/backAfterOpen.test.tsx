// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { JobCopyScreen } from './JobCopyScreen';

vi.mock('../../components/EChart', () => ({ EChart: () => <div>グラフ</div> }));
/** 会社名の返事は、テストが指示するまで届かない。 */
let releaseCompany: () => void = () => undefined;
const row = { id: '2', title: '合成求人02', media: 'hrh', media_job_id: '2', account_id: null, prefecture: null, municipality: null, category: null, publication_status: '掲載中', deals: [{ id: '10', name: '合成案件A' }], summary: null };
const reply = (path: string): unknown => path.includes('/company-deals') ? { company: { id: '100', name: '合成事業所' }, deals: [{ id: '10', name: '合成案件A', active: true, current: true, listing_count: 1, created_at: '2026-01-01T00:00:00Z' }] }
  : path.includes('/versions') ? { listing: row, versions: [{ written_at: '2026-10-10T00:00:00Z', body: '仕事内容：合成の作業です。', image_urls: [] }], history_limited: false }
    : path.includes('/deal-applications') ? { shared_applications: 0, listings: [] }
      : path.includes('/listing-body-dates') ? { dates: {} }
        : path.includes('/listings') ? { status: 'ready', listings: [row], total: 1, offset: 0, next_offset: null, titles: [], deals: [], index_built_at: '2026-10-16T00:00:00Z', refreshing: false, refresh_failed: false } : null;
vi.mock('../../api/client', async original => ({ ...await original<typeof import('../../api/client')>(), apiGet: (path: string) => { if (path.includes('/company') && !path.includes('/company-deals')) return new Promise(done => { releaseCompany = () => { done({ ok: true, data: { company_name: '合成事業所' } }); }; }); const data = reply(path); return Promise.resolve(data === null ? { ok: false, error: new Error('x') } : { ok: true, data }); } }));
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

/**
 * ブラウザが「戻る」を知らせるときの順番をまねる。受け手を 1 つずつ呼び、その間に画面の描き直しが入る。
 * 途中で外された受け手は呼ばれず、途中で足された受け手は今回の知らせでは呼ばれない。
 */
async function back(listeners: Set<EventListener>, url: string, between: () => void) {
  window.history.replaceState(null, '', url);
  const event = new PopStateEvent('popstate');
  for (const listener of [...listeners]) {
    if (!listeners.has(listener)) continue;
    await act(async () => { listener(event); between(); await Promise.resolve(); });
  }
}

it('求人を開いた直後に戻ったとき、知らせの途中で画面が描き直されても、顧客のページに戻る', async () => {
  const listeners = new Set<EventListener>();
  const add = window.addEventListener.bind(window); const remove = window.removeEventListener.bind(window);
  vi.spyOn(window, 'addEventListener').mockImplementation((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => { if (type === 'popstate') listeners.add(listener as EventListener); add(type, listener, options); });
  vi.spyOn(window, 'removeEventListener').mockImplementation((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | EventListenerOptions) => { if (type === 'popstate') listeners.delete(listener as EventListener); remove(type, listener, options); });
  window.history.replaceState(null, '', '/app/job-copy?company=100');
  render(<JobCopyScreen />);
  const cell = (await screen.findByRole('table', { name: '掲載中の求人' })).querySelector('tbody td');
  if (!cell) throw new Error('求人の行がありません');
  fireEvent.click(cell);
  await waitFor(() => { expect(screen.queryByRole('table', { name: '掲載中の求人' })).toBeNull(); });
  // 会社名の返事が、知らせの途中で届く。
  await back(listeners, '/app/job-copy?company=100', () => { releaseCompany(); });
  expect(await screen.findByRole('table', { name: '掲載中の求人' })).toBeTruthy();
});
