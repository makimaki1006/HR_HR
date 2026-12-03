// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from 'vitest';
import { ApiHttpError, AuthRequiredError } from '../../api/client';
import { loadCompanyDatas, loadDealData } from './dealSummaryLoad';
import type { CompanyDeal } from './companyDeals';

const api = vi.hoisted(() => vi.fn());
const post = vi.hoisted(() => vi.fn());
const poll = vi.hoisted(() => vi.fn());
vi.mock('../../api/client', async original => ({ ...await original<typeof import('../../api/client')>(), apiGet: api, apiPost: post, pollJob: poll }));
vi.mock('./bodyDatesShared', () => ({ fetchBodyDates: () => Promise.resolve({ ok: true, data: { dates: {} } }) }));
afterEach(() => { vi.resetAllMocks(); });

const deals = (ids: string[]) => ids.map(id => ({ id, name: `案件${id}` })) as CompanyDeal[];
const listing = (id: string) => ({ id, title: `求人${id}`, media: 'hrh', publication_status: '掲載中', deal_ids: [] });
/** 案件ごとに求人 1 件、応募日ごとの件数 { '2026-10-01': 案件番号 } を返す。`broken` の案件は読み取りに失敗する。 */
function fake(broken: string[]) {
  post.mockResolvedValue({ ok: true, data: { listings: [], by_date: { '2026-10-01': 8 }, missing_date: 1 } });
  api.mockImplementation((url: string) => {
    const params = new URL(url, 'http://localhost').searchParams;
    const deal = params.get('deal') ?? '';
    if (broken.includes(deal)) return Promise.resolve({ ok: false, error: new Error('failed') });
    if (url.startsWith('/api/job-copy/listings')) return Promise.resolve({ ok: true, data: { status: 'ready', listings: [listing(`L${deal}`)], next_offset: null } });
    return Promise.resolve({ ok: true, data: { deal_id: deal, listings: [{ listing_id: `L${deal}`, total: Number(deal), by_date: { '2026-10-01': Number(deal) }, fetched_at: '2026-10-02T00:00:00Z' }], shared_applications: 0 } });
  });
}

it('案件を並べたまま読み、読めた順に途中経過を出して全部そろったら ready にする', async () => {
  fake([]);
  const seen: string[][] = [];
  const result = await loadCompanyDatas('1', new AbortController().signal, deals(['1', '2', '3', '4']), datas => { seen.push(datas.map(data => data.id)); });
  expect(result.status).toBe('ready');
  if (result.status !== 'ready') return;
  expect(result.datas.map(data => data.id)).toEqual(['1', '2', '3', '4']);
  expect(result.datas.map(data => data.applications.get(`L${data.id}`))).toEqual([{ '2026-10-01': 1 }, { '2026-10-01': 2 }, { '2026-10-01': 3 }, { '2026-10-01': 4 }]);
  expect(result.notes).toEqual([]);
  expect(seen.length).toBe(4);
  expect(seen.at(-1)).toEqual(['1', '2', '3', '4']);
});

it('1 つの案件が読めなくても、ほかの案件の数字は出して、読めなかった件数を伝える', async () => {
  fake(['2']);
  const result = await loadCompanyDatas('1', new AbortController().signal, deals(['1', '2', '3']));
  expect(result.status).toBe('ready');
  if (result.status !== 'ready') return;
  expect(result.datas.map(data => data.id)).toEqual(['1', '3']);
  expect(result.notes).toEqual(['読み込めなかった案件が 1件あります（案件2）。事業所の合計は未取得です。']);
});

it('全部の案件が読めないときは、読み込み中のまま止めず error を返す', async () => {
  fake(['1', '2']);
  const result = await loadCompanyDatas('1', new AbortController().signal, deals(['1', '2']));
  expect(result).toEqual({ status: 'error', message: 'この事業所の求人を読み込めませんでした。' });
});

it('全体の待ちを過ぎたら、まだ終わらない案件を待たずに結果を返す', async () => {
  vi.useFakeTimers();
  try {
    api.mockImplementation((url: string, options?: { signal?: AbortSignal }) => {
      const deal = new URL(url, 'http://localhost').searchParams.get('deal') ?? '';
      if (deal === '2') return new Promise(resolve => { options?.signal?.addEventListener('abort', () => { resolve({ ok: false, error: new Error('aborted') }); }); });
      if (url.startsWith('/api/job-copy/listings')) return Promise.resolve({ ok: true, data: { status: 'ready', listings: [listing(`L${deal}`)], next_offset: null } });
      return Promise.resolve({ ok: true, data: { deal_id: deal, listings: [{ listing_id: `L${deal}`, total: 1, by_date: { '2026-10-01': 1 }, fetched_at: '2026-10-02T00:00:00Z' }], shared_applications: 0 } });
    });
    const pending = loadCompanyDatas('1', new AbortController().signal, deals(['1', '2']));
    await vi.advanceTimersByTimeAsync(120_001);
    const result = await pending;
    expect(result.status).toBe('ready');
    if (result.status !== 'ready') return;
    expect(result.datas.map(data => data.id)).toEqual(['1']);
    expect(result.notes[0]).toContain('読み込めなかった案件が 1件');
  } finally { vi.useRealTimers(); }
});

it('事業所の11件すべてを読み、全案件を指定した応募集計で重複を除く', async () => {
  const ids = Array.from({ length: 11 }, (_, i) => String(i + 1));
  fake([]);
  const result = await loadCompanyDatas('1', new AbortController().signal, deals(ids));
  expect(result).toMatchObject({ status: 'ready', scope: { by_date: { '2026-10-01': 8 }, missing_date: 1 }, incomplete: false });
  if (result.status === 'ready') expect(result.datas.map(data => data.id)).toEqual(ids);
  expect(post.mock.calls[0]?.[1]).toEqual({ groups: Object.fromEntries(ids.map(id => [id, [`L${id}`]])) });
});

it.each([31, 51])('%i 求人を全ページ取得し、末尾の応募・日付不明も渡す', async count => {
  const ids = Array.from({ length: count }, (_, i) => String(i + 100));
  const day = '2026-10-11';
  const page = (offset: number) => ({ ok: true, data: { status: 'ready', total: count, index_built_at: day,
    listings: ids.slice(offset, offset + 50).map(listing), next_offset: count > offset + 50 ? offset + 50 : null } });
  api.mockImplementation((url: string) => {
    const offset = Number(new URL(url, 'http://localhost').searchParams.get('offset'));
    return Promise.resolve(offset === 0 ? { ok: true, data: { status: 'preparing' } } : page(offset));
  });
  poll.mockResolvedValue(page(0));
  post.mockResolvedValue({ ok: true, data: { applications_as_of: day, groups: { '7': { by_date: { [day]: 5 }, missing_date: 1 } },
    listings: ids.map((id, i) => ({ listing_id: id, by_date: i === count - 1 ? { [day]: 5 } : {}, missing_date: i === count - 1 ? 1 : 0, fetched_at: '2026-10-12T00:00:00Z' })) } });
  const data = await loadDealData('7', '案件', new AbortController().signal);
  expect(data?.rows).toHaveLength(count);
  expect(post.mock.calls[0]?.[1]).toEqual({ groups: { '7': ids } });
  const last = String(100 + count - 1);
  expect(data?.applications.get(last)).toEqual({ [day]: 5 });
  expect(data?.scopeMissing).toBe(1);
  expect(data?.fetched.get(last)).toBe(day);
});

it('ページ間で索引が更新されたら不完全な案件を返さない', async () => {
  api.mockResolvedValueOnce({ ok: true, data: { status: 'ready', total: 2, listings: [listing('1')], next_offset: 1, index_built_at: 'a' } })
    .mockResolvedValueOnce({ ok: true, data: { status: 'ready', total: 2, listings: [listing('2')], next_offset: null, index_built_at: 'b' } });
  expect(await loadDealData('7', '案件', new AbortController().signal)).toBeNull();
  expect(post).not.toHaveBeenCalled();
});

it('直リンクで求人索引に案件が無い400は空として、その案件の事業所だけを照会する', async () => {
  api.mockResolvedValueOnce({ ok: false, error: new ApiHttpError(400, { code: 'listing_deal_not_found' }) })
    .mockResolvedValueOnce({ ok: true, data: { company: { id: '9', name: '事業所' }, company_lookup_failed: false } });
  const result = await loadDealData('7', '案件', new AbortController().signal, true);
  expect(result).toMatchObject({ rows: [], company: { id: '9', name: '事業所' }, companyLookupFailed: false });
  expect(api.mock.calls[1]?.[0]).toBe('/api/job-copy/deal-applications?deal=7&ids=');
});

it.each([
  new ApiHttpError(400, { code: 'listing_filter_invalid' }),
  new ApiHttpError(503, { code: 'listing_deal_not_found' }),
  new AuthRequiredError('login required'),
])('認証・他の400・503は求人なしとして扱わない', async error => {
  api.mockResolvedValueOnce({ ok: false, error });
  expect(await loadDealData('7', '案件', new AbortController().signal, true)).toBeNull();
  expect(api).toHaveBeenCalledTimes(1);
});
