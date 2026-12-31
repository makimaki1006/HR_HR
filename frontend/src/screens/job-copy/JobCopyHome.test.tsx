// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { JobCopyHome } from './JobCopyHome';
import { setSelfOwnerForTest } from './selfOwner';
import { demoOwnerTodo } from './demoOwnerTodo';
import { demoHome } from './demoHome';
import { demoApplicantReports } from './demoApplicantReports';
import { ConsultingTesterContext } from '../../shell/consultingTester';
import { Breadcrumbs } from './Breadcrumbs';
import { buildCrumbs } from './trail';
import type { HomeCard, HomeCustomer, HomeResponse } from './homeModel';

const api = vi.hoisted(() => vi.fn());
const recentApi = vi.hoisted(() => vi.fn());
vi.mock('../../api/client', async original => ({ ...await original<typeof import('../../api/client')>(), apiGet: (path: string, options: unknown) => path.startsWith('/api/job-copy/unlinked-mtg') ? Promise.resolve({ ok: true, data: { status: 'ready', rows: [] } }) : path.startsWith('/api/job-copy/recent-changes') ? recentApi(path, options) as Promise<unknown> : api(path, options) as Promise<unknown> }));
beforeEach(() => { sessionStorage.clear(); window.history.replaceState(null, '', '/app/job-copy'); recentApi.mockResolvedValue({ ok: true, data: { status: 'ready', report: { count: 0, listings: [] }, refresh_failed: false } }); });
afterEach(() => { cleanup(); vi.resetAllMocks(); vi.restoreAllMocks(); });

const row = (id: string, title: string, recent: number, prev: number) => ({ id, title, company: '合成運輸', media: 'hrh' as const, recent_apps: recent, prev_apps: prev, recent_cost: 12000, latest_week_end: '2026-10-04' });
const card = (key: HomeCard['key'], title: string, listings: HomeCard['listings'], count = listings.length): HomeCard => ({ key, title, rule: `${title}の数え方`, count, listings });
const customers: HomeCustomer[] = [
  { company_id: '11', name: '合成運輸', deals: 3, active_deals: 2, latest_deal: { name: '合成運輸 2026年案件', stage_label: '契約中', active: true, created_at: '2026-03-01' }, total_listings: 9, live_listings: 4, recent_apps: 58, prev_apps: 41, recent_cost: 439000, cost_per_app: 7569 },
  { company_id: '12', name: '合成介護', deals: 1, active_deals: 0, latest_deal: { name: '合成介護 案件', stage_label: '契約終了', active: false, created_at: '2025-06-01' }, total_listings: 5, live_listings: 2, recent_apps: 6, prev_apps: 9, recent_cost: 60000, cost_per_app: 10000 },
  { company_id: '13', name: '合成倉庫', deals: 2, active_deals: 1, latest_deal: { name: '合成倉庫 案件', stage_label: '契約中', active: true, created_at: '2026-09-01' }, total_listings: 1, live_listings: 1, recent_apps: 0, prev_apps: 0, recent_cost: 8000, cost_per_app: null },
];
const response: HomeResponse = {
  status: 'ready', index_built_at: '2026-10-14T01:00:00Z', today: '2026-10-14', companies_ok: true,
  rules: { trend_min_diff: 2, trend_min_percent: 20, cost_floor_yen: 10000, cost_per_app_times: 2, stale_days: 14, list_cap: 100 },
  home: {
    cards: [card('more', '直近4週の応募が、前の4週より多い求人', [row('1', '配送ドライバー・大分1', 20, 13)]), card('flat', '応募はあるが、前の4週とほぼ同じ求人', []), card('less', '直近4週の応募が、前の4週より少ない求人', [row('2', '介護スタッフ・熊本', 4, 5)], 130), card('costly', '課金が高いまま応募が少ない求人', []), card('stale', 'データが止まっている求人', [])],
    customers, live_without_company: 2, median_cost_per_app: 7000, media_weeks: [{ label: 'Indeed', week_end: '2026-10-11', listings: 98, newer: 12, older: 0, no_data: 10, total: 120 }, { label: 'AirWork', week_end: null, listings: 0, newer: 0, older: 0, no_data: 30, total: 30 }],
  },
};
const at = <T,>(items: T[], index: number): T => { const item = items[index]; if (item === undefined) throw new Error('missing'); return item; };
const open = vi.fn(); const openListing = vi.fn();
const renderHome = () => render(<JobCopyHome onOpenCompany={open} onOpenListing={openListing} onOpenDeal={vi.fn()} />);
/** 「ほかの見るもの」の札（0件も薄く残す）。 */
const moreChips = () => within(screen.getByRole('group', { name: 'ほかの見るもの' })).getAllByRole('button').map(button => `${button.textContent}${button.classList.contains('is-zero') ? '（薄）' : ''}`);

it('常に出すカードは2枚まで。残りは件数付きの札で、押すとその求人の一覧が開き、× 閉じるで閉じる', async () => {
  api.mockResolvedValue({ ok: true, data: response });
  renderHome();
  await screen.findByRole('button', { name: /課金が高いまま応募が少ない求人/ });
  await waitFor(() => { expect(screen.getByRole('button', { name: '直近7日に変更 0件' })).toBeTruthy(); });
  const cards = [...document.querySelectorAll('.jh-cards .jh-card')];
  expect(cards).toHaveLength(1);
  expect(within(at(cards, 0) as HTMLElement).getByText('0')).toBeTruthy();
  // 0件のカードは灰色の数字。
  expect(at(cards, 0).className).toBe('jh-card jh-zero');
  expect(document.querySelector('.jh-rule')).toBeNull();
  expect(moreChips()).toEqual(['直近4週の応募が、前の4週より多い求人 1件', '応募はあるが、前の4週とほぼ同じ求人 0件（薄）', '直近4週の応募が、前の4週より少ない求人 130件', 'データが止まっている求人 0件（薄）', '直近7日に変更 0件（薄）']);
  expect([...document.querySelectorAll('.jh-note')].map(el => el.textContent)).toContain('掲載中の求人の応募・課金を、媒体（HRハッカー（Indeed）・AirWork）の週ごとの実績で数えています。媒体の実績：HRハッカー（Indeed）：最新の週が 10/11 の求人が最も多い（98件）・それより新しい 12件・実績なし 10件 ／ AirWork：実績なし。増減は並べて見るためのもので、原因とは限りません。');
  // 求人の一覧を読み込んだ時刻は「ⓘ 数え方を見る」の中に置く（媒体の実績の時点とは別）。
  expect(document.querySelector('section[aria-labelledby="jh-look"] .jh-section-head .jc-infotip-body')?.textContent).toContain('求人の一覧を読み込んだ時刻：2026/10/14 10:00。媒体の実績はこの時刻ではなく、週ごとに届いた分までです。');
  expect(screen.queryByText(/効果あり|効果なし|成功|失敗/)).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: /より多い求人 1件/ }));
  const list = screen.getByRole('region', { name: '直近4週の応募が、前の4週より多い求人の一覧' });
  expect(within(list).getByText('13 → 20 件')).toBeTruthy();
  fireEvent.click(within(list).getByRole('button', { name: '配送ドライバー・大分1' }));
  expect(openListing).toHaveBeenCalledWith('1');
  // 一覧に出ている数より件数が多いときは、先頭だけだと伝える。
  fireEvent.click(screen.getByRole('button', { name: /より少ない求人 130件/ }));
  expect(screen.getByText('先頭の1件だけを表示しています。')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '直近4週の応募が、前の4週より少ない求人の一覧を閉じる' }));
  expect(screen.queryByRole('region', { name: '直近4週の応募が、前の4週より少ない求人の一覧' })).toBeNull();
  expect(new URLSearchParams(window.location.search).get('card')).toBeNull();
});

it.each(['api', 'cache'] as const)('%s の古い職種カードと未知のキーを無視する', async source => {
  const old = { ...response, home: { ...response.home, cards: [...response.home.cards,
    { key: 'occupation', title: '市場の職種が未指定の求人', rule: '古いカード', count: 4, listings: [] },
    { key: 'toString', title: '未知のカード', rule: '未知の数え方', count: 9, listings: [] },
  ] } };
  window.history.replaceState({}, '', '?card=occupation');
  api.mockResolvedValue({ ok: true, data: old });
  // 実行時に受け取る旧形式は、現在の型の外にある。
  const cache = { current: source === 'cache' ? old as HomeResponse : null };
  render(<JobCopyHome cache={cache} onOpenCompany={open} onOpenListing={openListing} onOpenDeal={vi.fn()} />);
  await screen.findByRole('button', { name: /課金が高いまま応募が少ない求人/ });
  expect(document.querySelectorAll('.jh-cards .jh-card')).toHaveLength(1);
  expect(document.querySelector('.jh-more')?.textContent).not.toContain('未指定');
  expect(screen.queryByText('市場の職種が未指定の求人')).toBeNull();
  expect(screen.queryByText('未知のカード')).toBeNull();
  expect(screen.queryByRole('region', { name: /未指定/ })).toBeNull();
  expect(screen.queryByRole('link', { name: '職種をまとめて指定する' })).toBeNull();
  expect(screen.queryByText('合成運輸')).toBeNull();
  expect(api).toHaveBeenCalledTimes(source === 'cache' ? 0 : 1);
  fireEvent.click(screen.getByRole('button', { name: /直近4週の応募が、前の4週より多い求人 1件/ }));
  expect(screen.getByRole('region', { name: '直近4週の応募が、前の4週より多い求人の一覧' })).toBeTruthy();
});

it('顧客の表は応募の多い順で、並べ替え・絞り込み・顧客を開くができる', async () => {
  api.mockResolvedValue({ ok: true, data: response });
  renderHome();
  await screen.findByLabelText('顧客名で探す');
  // 検索前・「顧客の一覧を開く」前は表を出さない。
  expect(screen.queryByRole('table')).toBeNull();
  expect(screen.queryByText('合成運輸')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: '顧客の一覧を開く ▾' }));
  expect(screen.getByRole('button', { name: '顧客の一覧を閉じる ▴' })).toBeTruthy();
  const names = () => screen.getAllByRole('rowheader').map(cell => cell.textContent);
  // 既定は「契約中の案件がある顧客」だけ。合成介護（契約終了だけ）は外れる。
  expect(names()).toEqual(['合成運輸', '合成倉庫']);
  expect(screen.getByRole('button', { name: /契約中の案件がある顧客/ }).getAttribute('aria-pressed')).toBe('true');
  expect(screen.getByText('2 ／ 全 3')).toBeTruthy();
  expect(screen.getByText('合成運輸 2026年案件')).toBeTruthy();
  expect(screen.getByText(/契約中 ・ 作成 2026\/03\/01/)).toBeTruthy();
  expect(screen.getByText('4 ／ 全 9')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: /^すべて/ }));
  expect(names()).toEqual(['合成運輸', '合成介護', '合成倉庫']);
  expect(screen.getByText('合成介護 案件')).toBeTruthy();
  expect(screen.getByText('41 → 58 件')).toBeTruthy();
  expect(screen.getByText('¥439,000')).toBeTruthy();
  expect(screen.getByText('¥7,569')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: /応募 1 件あたり/ }));
  expect(names()).toEqual(['合成介護', '合成運輸', '合成倉庫']); // 高い順。出ない行は最後
  fireEvent.click(screen.getByRole('button', { name: /応募 1 件あたり/ }));
  expect(names()).toEqual(['合成運輸', '合成介護', '合成倉庫']); // 安い順。出ない行は最後
  fireEvent.change(screen.getByLabelText('顧客名で探す'), { target: { value: '介護' } });
  expect(names()).toEqual(['合成介護']);
  fireEvent.click(screen.getByRole('button', { name: '合成介護を開く' }));
  expect(open).toHaveBeenCalledWith({ id: '12', name: '合成介護' });
  // 顧客名そのものも同じ顧客のページへの入口。
  open.mockClear();
  fireEvent.click(screen.getByRole('button', { name: '合成介護' }));
  expect(open).toHaveBeenCalledWith({ id: '12', name: '合成介護' });
  expect(screen.getByText(/納品管理の案件に結び付いていない掲載中の求人が 2 件/)).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '顧客の一覧を閉じる ▴' }));
  expect(screen.getByRole('table')).toBeTruthy(); // 検索語が残っている間は表を出す
  fireEvent.change(screen.getByLabelText('顧客名で探す'), { target: { value: '' } });
  expect(screen.queryByRole('table')).toBeNull();
});

it('顧客名で探すと、すべて表示を押さなくても表が出て、契約が終わった顧客も見つかる', async () => {
  api.mockResolvedValue({ ok: true, data: response });
  renderHome();
  await screen.findByLabelText('顧客名で探す');
  expect(screen.queryByRole('table')).toBeNull();
  fireEvent.change(screen.getByLabelText('顧客名で探す'), { target: { value: '介護' } });
  expect(screen.getAllByRole('rowheader').map(cell => cell.textContent)).toEqual(['合成介護']);
});

it('一覧を準備中のときは待ち、読めなかったときは理由を出す', async () => {
  api.mockResolvedValue({ ok: true, data: { status: 'preparing' } });
  renderHome();
  expect(await screen.findByText('求人の一覧を準備しています')).toBeTruthy();
  cleanup();
  api.mockResolvedValue({ ok: false, error: new Error('x') });
  renderHome();
  await waitFor(() => { expect(screen.getByRole('alert').textContent).toContain('読み込めませんでした'); });
});

it('パンくずは現在地だけがリンクにならず、上の階層を押すと戻る', () => {
  const select = vi.fn();
  render(<Breadcrumbs crumbs={buildCrumbs({ company: '1', deal: '2', listing: '3' }, { company: '合成運輸', deal: '配送案件', listing: '配送ドライバー' })} onSelect={select} />);
  const nav = screen.getByRole('navigation', { name: '現在地' });
  expect(within(nav).getAllByRole('listitem').map(item => item.textContent)).toEqual(['案件管理', '合成運輸', '配送案件', '配送ドライバー']);
  expect(within(nav).getByText('配送ドライバー').getAttribute('aria-current')).toBe('page');
  fireEvent.click(within(nav).getByRole('button', { name: '合成運輸' }));
  expect(select).toHaveBeenCalledWith('company');
});

it('demo: 常に2枚のカード、残り5枚と直近7日の変更は件数だけの1行。ゼロのままの求人の課金を出す', async () => {
  api.mockResolvedValue({ ok: true, data: demoHome });
  renderHome();
  await screen.findByRole('button', { name: /応募がゼロのままの求人 2件/ });
  await waitFor(() => { expect(screen.getByRole('button', { name: '直近7日に変更 0件' })).toBeTruthy(); });
  const cards = [...document.querySelectorAll<HTMLElement>('.jh-cards .jh-card')];
  expect(cards.map(button => button.querySelector('.jh-card-title')?.textContent)).toEqual(['応募がゼロになった求人', '課金が高いまま応募が少ない求人']);
  expect(cards.map(button => button.querySelector('.jh-count')?.textContent)).toEqual(['1件', '2件']);
  // 応募・課金のカードは注意（橙）。急ぐもの（赤）は無い。
  expect(cards.map(button => button.className)).toEqual(['jh-card jh-warn', 'jh-card jh-warn']);
  expect(cards.map(button => button.querySelector('.jh-card-cue')?.textContent)).toEqual(['一覧を見る ▾', '一覧を見る ▾']);
  expect(moreChips()).toEqual(['応募がゼロのままの求人 2件', '直近4週の応募が、前の4週より少ない求人 1件', '直近4週の応募が、前の4週より多い求人 1件', '応募はあるが、前の4週とほぼ同じ求人 1件', 'データが止まっている求人 1件', '直近7日に変更 0件（薄）']);
  // 数え方は押すと開く説明の中にある。
  expect(screen.getByText(/2件以上、または20%以上の差を増減/).closest('details')?.hasAttribute('open')).toBe(false);
  expect(screen.getByText(/掲載中で、週ごとの実績の最新の週が14日より前に終わっている求人/)).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: /応募がゼロのままの求人 2件/ }));
  const list = screen.getByRole('region', { name: '応募がゼロのままの求人の一覧' });
  expect(within(list).getByRole('columnheader', { name: '課金（直近 4 週）' })).toBeTruthy();
  const rows = within(list).getAllByRole('row').slice(1);
  expect(rows.map(row => row.textContent)).toEqual([
    '合成求人・配送合成事業所HRハッカー（Indeed）0 → 0 件¥24,0002026/10/11',
    '合成求人・清掃合成事業所HRハッカー（Indeed）0 → 0 件¥02026/10/11',
  ]);
});

it('初回の準備中は2秒後に取り直し、表示できたら自動取得を止める', async () => {
  vi.useFakeTimers();
  try {
    api.mockResolvedValueOnce({ ok: true, data: { status: 'preparing' } }).mockResolvedValue({ ok: true, data: response });
    renderHome();
    await act(() => Promise.resolve());
    expect(screen.getByText('求人の一覧を準備しています')).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(1_999); });
    expect(api).toHaveBeenCalledTimes(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(api).toHaveBeenCalledTimes(2);
    expect(screen.getByText('気になる求人')).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(3_600_000); });
    expect(api).toHaveBeenCalledTimes(2);
    cleanup();
    await act(async () => { await vi.advanceTimersByTimeAsync(3_600_000); });
    expect(api).toHaveBeenCalledTimes(2);
  } finally { vi.useRealTimers(); }
});

it('準備中に読み終わった件数と見込み件数を表示する', async () => {
  api.mockResolvedValue({ ok: true, data: { status: 'preparing', progress: { read_count: 12300, estimated_total: 41000, retry_after_seconds: null } } });
  renderHome();
  expect(await screen.findByText('約 41,000 件中 12,300 件まで読みました')).toBeTruthy();
});

it('読み込み失敗後は次に読み直すまでの時間を表示する', async () => {
  api.mockResolvedValue({ ok: true, data: { status: 'preparing', progress: { read_count: 41000, estimated_total: 41000, retry_after_seconds: 60 } } });
  renderHome();
  expect(await screen.findByText('読み込みに失敗したため、1 分後にもう一度読み込みます。')).toBeTruthy();
  expect(screen.getByText('約 41,000 件中 41,000 件まで読みました')).toBeTruthy();
});

it('ほかの人から自分に戻すとき、取得前の担当者でURLを上書きしない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=22');
  let resolveSelf: ((value: unknown) => void) | undefined;
  api.mockImplementation((path: string) => path.includes('owner=me') ? new Promise(resolve => { resolveSelf = resolve; }) : Promise.resolve({ ok: true, data: { ...response, work: { ...demoOwnerTodo, owner: path.includes('owner=11') ? '11' : '22' } } }));
  renderHome();
  await screen.findByRole('combobox', { name: '担当者' });
  fireEvent.click(screen.getByRole('button', { name: '自分' }));
  await waitFor(() => { expect(resolveSelf).toBeDefined(); });
  expect(new URLSearchParams(window.location.search).get('owner')).toBe('me');
  await act(async () => { resolveSelf?.({ ok: true, data: { ...response, work: demoOwnerTodo } }); await Promise.resolve(); });
  await waitFor(() => { expect(new URLSearchParams(window.location.search).get('owner')).toBe('11'); });
  expect(screen.getByRole<HTMLInputElement>('combobox', { name: '担当者' }).value).toBe('合成担当A');
});

it('初期URLではコンサル担当と解決済み本人を選び、全員への注記は出さない', async () => {
  api.mockResolvedValue({ ok: true, data: { ...response, work: demoOwnerTodo } });
  renderHome();
  await screen.findByRole('combobox', { name: '担当者' });
  expect(screen.getByRole<HTMLSelectElement>('combobox', { name: '担当の種類' }).value).toBe('consultant');
  expect(screen.getByRole<HTMLInputElement>('combobox', { name: '担当者' }).value).toBe('合成担当A');
  await waitFor(() => { expect(new URLSearchParams(window.location.search).get('owner')).toBe('11'); });
  expect(new URLSearchParams(window.location.search).get('owner_field')).toBe('consultant');
  expect(screen.queryByText(/全員を表示しています/)).toBeNull();
  expect(screen.queryByRole('region', { name: '期限切れの一覧' })).toBeNull();
});

it('やることの一覧を開くと取得を確認し、閉じるだけでは再取得しない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=11');
  api.mockResolvedValue({ ok: true, data: { ...response, work: demoOwnerTodo } });
  renderHome();
  const card = await screen.findByRole('button', { name: /接触が空いている/ });
  expect(api).toHaveBeenCalledTimes(1);
  fireEvent.click(card);
  await waitFor(() => { expect(api).toHaveBeenCalledTimes(2); });
  fireEvent.click(card);
  await act(() => Promise.resolve());
  expect(api).toHaveBeenCalledTimes(2);
});

it('集計が続く60秒間は6回、その次の60秒間は2回読み、ホームの更新で直近7日の変更を取り直さない', async () => {
  vi.useFakeTimers();
  try {
    window.history.replaceState(null, '', '?owner_field=consultant&owner=11');
    api.mockResolvedValue({ ok: true, data: { ...response, work: { ...demoOwnerTodo, todos_status: 'preparing', refreshing: true } } });
    renderHome();
    await act(() => Promise.resolve());
    expect(screen.getByText('次のアクションの予定を集計しています…')).toBeTruthy();
    expect(within(screen.getByRole('region', { name: '担当者で絞る' })).queryByRole('status')).toBeNull();
    expect(screen.getByText('気になる求人')).toBeTruthy();
    expect(screen.getByLabelText('顧客名で探す')).toBeTruthy();
    for (const [seconds, calls] of [[2, 2], [4, 3], [8, 4], [16, 5], [30, 6]] as const) {
      await act(async () => { await vi.advanceTimersByTimeAsync(seconds * 1_000); });
      expect(api).toHaveBeenCalledTimes(calls);
      expect(recentApi).toHaveBeenCalledTimes(1);
    }
    for (let i = 0; i < 2; i++) await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
    expect(api).toHaveBeenCalledTimes(8);
    fireEvent.click(screen.getByRole('button', { name: /に読み込み。読み込み直す$/ }));
    await act(() => Promise.resolve());
    expect(api).toHaveBeenCalledTimes(9);
    expect(recentApi).toHaveBeenCalledTimes(1);
  } finally { vi.useRealTimers(); }
});

it('owner=meを担当者に置き換えてもホームは1回だけ読み、別の担当者を選ぶと読み直す', async () => {
  window.history.replaceState(null, '', '?owner=me');
  api.mockResolvedValue({ ok: true, data: { ...response, work: demoOwnerTodo } });
  renderHome();
  await waitFor(() => { expect(new URLSearchParams(window.location.search).get('owner')).toBe('11'); });
  expect(api).toHaveBeenCalledTimes(1);
  expect(recentApi).toHaveBeenCalledTimes(1);
  fireEvent.change(screen.getByRole('combobox', { name: '担当者' }), { target: { value: '合成担当B（退職）' } });
  await waitFor(() => { expect(api).toHaveBeenCalledTimes(2); });
  expect(api.mock.calls[1]?.[0]).toContain('owner=22');
});

it('タブが隠れている間はホームと直近7日の変更を取り直さず、戻ると続ける', async () => {
  vi.useFakeTimers();
  let hidden = false;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  try {
    window.history.replaceState(null, '', '?owner=11');
    api.mockResolvedValue({ ok: true, data: { ...response, work: { ...demoOwnerTodo, todos_status: 'preparing' } } });
    recentApi.mockResolvedValue({ ok: true, data: { status: 'preparing' } });
    renderHome();
    await act(() => Promise.resolve());
    expect(api).toHaveBeenCalledTimes(1);
    expect(recentApi).toHaveBeenCalledTimes(1);
    hidden = true; document.dispatchEvent(new Event('visibilitychange'));
    await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
    expect(api).toHaveBeenCalledTimes(1); expect(recentApi).toHaveBeenCalledTimes(1);
    hidden = false; document.dispatchEvent(new Event('visibilitychange'));
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(api).toHaveBeenCalledTimes(2); expect(recentApi).toHaveBeenCalledTimes(2);
  } finally { vi.useRealTimers(); }
});

it('担当者を集計している間もカードと顧客の検索欄を表示する', async () => {
  api.mockResolvedValue({ ok: true, data: { ...response, work: { status: 'preparing' } } });
  renderHome();
  expect(await screen.findByText('担当者と次のアクションの予定を集計しています…')).toBeTruthy();
  expect(screen.getByText('気になる求人')).toBeTruthy();
  expect(screen.getByLabelText('顧客名で探す')).toBeTruthy();
});

it('サマリーは、ホームが準備中で担当者の一覧が無い間、選択欄の代わりに準備中の 1 行を出す', async () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=314000001&owner_field=consultant');
  api.mockResolvedValue({ ok: true, data: { status: 'preparing' } });
  renderHome();
  await act(() => Promise.resolve());
  expect(screen.getByText('担当者の一覧を準備しています。準備ができると、担当で絞れます。')).toBeTruthy();
  expect(screen.queryByRole('combobox', { name: '担当者' })).toBeNull();
});

it.each(['ready', 'preparing', 'failed'] as const)('その他が0件で変更が%sのときの札', async status => {
  api.mockResolvedValue({ ok: true, data: { ...response, home: { ...response.home, cards: response.home.cards.map(item => ({ ...item, count: 0, listings: [] })) } } });
  recentApi.mockResolvedValue({ ok: true, data: status === 'ready' ? { status, report: { count: 0, listings: [] }, refresh_failed: false } : { status } });
  renderHome();
  await screen.findByRole('button', { name: /課金が高いまま応募が少ない求人/ });
  await waitFor(() => {
    // 0件の札も薄く残す。集計中・取得失敗は0件と見せない。
    expect(moreChips()).toEqual(['直近4週の応募が、前の4週より多い求人 0件（薄）', '応募はあるが、前の4週とほぼ同じ求人 0件（薄）', '直近4週の応募が、前の4週より少ない求人 0件（薄）', 'データが止まっている求人 0件（薄）', `直近7日に変更 ${status === 'ready' ? '0件（薄）' : status === 'preparing' ? '集計中' : '取得できませんでした'}`]);
  });
});

it.each([
  { refreshing: true, refresh_failed: false },
  { refreshing: false, refresh_failed: true },
  { refreshing: true, refresh_failed: true },
])('前回の集計が0件なら、作り直し中・作り直しの失敗の間も変更の入口を0件で出す（%#）', async ({ refreshing, refresh_failed }) => {
  api.mockResolvedValue({ ok: true, data: { ...response, home: { ...response.home, cards: response.home.cards.map(item => ({ ...item, count: 0, listings: [] })) } } });
  recentApi.mockResolvedValue({ ok: true, data: { status: 'ready', report: { count: 0, listings: [] }, refreshing, refresh_failed } });
  renderHome();
  await screen.findByRole('button', { name: /課金が高いまま応募が少ない求人/ });
  await waitFor(() => {
    expect(moreChips().at(-1)).toBe('直近7日に変更 0件（薄）');
  });
  fireEvent.click(screen.getByRole('button', { name: /^直近7日に変更/ }));
  expect(screen.getByRole('region', { name: '直近7日に変更の一覧' }).querySelector('h3')?.textContent).toBe('直近7日に変更（0件）');
  if (refresh_failed) expect(screen.getByText('最新の情報を読み込めなかったため、前回取得した件数を表示しています。時間を置いて再読み込みしてください。').textContent).toContain('前回取得した件数');
});

it('見出しに今だれの担当分かを出し、自分以外を見ている間だけ黄色の帯と「自分の担当分に戻す」を出す', async () => {
  setSelfOwnerForTest('11');
  window.history.replaceState(null, '', '/app/job-copy?owner=me');
  api.mockImplementation((path: string) => Promise.resolve({ ok: true, data: { ...response, work: { ...demoOwnerTodo, owner: path.includes('owner=22') ? '22' : path.includes('owner=all') ? 'all' : '11' } } }));
  renderHome();
  await waitFor(() => { expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('サマリー — あなたの担当分'); });
  expect(screen.queryByText(/担当分を表示中です/)).toBeNull();
  // 自分を見ている間は「自分」が押された状態（目立たせない）。
  expect(screen.getByRole('button', { name: '自分' }).getAttribute('aria-pressed')).toBe('true');
  // この画面が取りに行った時刻を小さく出す。
  expect(screen.getByRole('button', { name: /^\d{2}:\d{2} に読み込み。読み込み直す$/ }).textContent).toMatch(/^\d{2}:\d{2} に読み込み ⟳$/);
  fireEvent.change(screen.getByRole('combobox', { name: '担当者' }), { target: { value: '合成担当B（退職）' } });
  await waitFor(() => { expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('サマリー — 合成担当B（退職）さんの担当分'); });
  const banner = document.querySelector('.jh-scope-banner');
  expect(banner?.textContent).toBe('ほかの人の担当分を表示中です（合成担当B（退職））自分の担当分に戻す');
  expect(screen.getByRole('button', { name: '自分' }).getAttribute('aria-pressed')).toBe('false');
  fireEvent.click(screen.getByRole('button', { name: '全員' }));
  await waitFor(() => { expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('サマリー — 全員の担当分'); });
  expect(document.querySelector('.jh-scope-banner')?.textContent).toBe('全員の担当分を表示中です自分の担当分に戻す');
  fireEvent.click(screen.getByRole('button', { name: '自分の担当分に戻す' }));
  await waitFor(() => { expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('サマリー — あなたの担当分'); });
  expect(document.querySelector('.jh-scope-banner')).toBeNull();
});

it('本人の担当者情報が無い人（notice あり）には黄色の帯を出さない', async () => {
  setSelfOwnerForTest(null);
  window.history.replaceState(null, '', '/app/job-copy?owner=all');
  api.mockResolvedValue({ ok: true, data: { ...response, work: { ...demoOwnerTodo, owner: 'all', notice: 'ログインした方の担当者情報が見つからないため、全員を表示しています。' } } });
  renderHome();
  await waitFor(() => { expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('サマリー — 全員の担当分'); });
  expect(document.querySelector('.jh-scope-banner')).toBeNull();
  expect(screen.getByText('ログインした方の担当者情報が見つからないため、全員を表示しています。').className).toBe('jh-owner-notice');
});

it('本人の判定が作り直し中（preparing）のあいだは担当者名の見出しで、ホームが揃ったらすぐ確かめ直して「あなたの担当分」に切り替える', async () => {
  setSelfOwnerForTest(undefined);
  window.history.replaceState(null, '', '/app/job-copy?owner=11&owner_field=consultant');
  let scopeReady = false;
  let releaseHome: (() => void) | undefined;
  api.mockImplementation((path: string) => path.startsWith('/api/job-copy/consultant-scope')
    ? Promise.resolve(scopeReady ? { ok: true, data: { status: 'ready', owner: '11', owner_field: 'consultant', notice: null, owners: [] } } : { ok: true, data: { status: 'preparing' } })
    : new Promise(resolve => { releaseHome = () => { resolve({ ok: true, data: { ...response, work: demoOwnerTodo } }); }; }));
  renderHome();
  await waitFor(() => { expect(api.mock.calls.some(([path]) => String(path).startsWith('/api/job-copy/consultant-scope'))).toBe(true); });
  await act(() => Promise.resolve());
  // 索引ができてホームが届く。本人の判定はまだ preparing の待ちの途中だが、待たずに確かめ直す。
  scopeReady = true;
  await act(async () => { releaseHome?.(); await Promise.resolve(); });
  await waitFor(() => { expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('サマリー — あなたの担当分'); }, { timeout: 2_000 });
  expect(screen.getByRole('button', { name: '自分' }).getAttribute('aria-pressed')).toBe('true');
  expect(document.querySelector('.jh-scope-banner')).toBeNull();
});

it.each([true, false])('応募の報告の行と掲載の動きは、テスターには両方出し、テスターでない人にはどちらも出さない (%s)', async tester => {
  api.mockImplementation((path: string) => Promise.resolve({ ok: true, data: path.includes('applicant-reports') ? demoApplicantReports : { ...response, work: demoOwnerTodo } }));
  const moves = { confirm_hours: 48, unseen_days: 7, published: [], returned: [], ended: [], zero_deals: [], zero_unknown: false, sources: [] };
  recentApi.mockResolvedValue({ ok: true, data: { status: 'ready', report: { count: 0, listings: [] }, refresh_failed: false, moves } });
  render(<ConsultingTesterContext.Provider value={tester}><JobCopyHome onOpenCompany={vi.fn()} onOpenDeal={vi.fn()} onOpenListing={vi.fn()} /></ConsultingTesterContext.Provider>);
  await screen.findByRole('combobox', { name: '担当者' });
  if (tester) {
    expect(await screen.findByText(/直近7日に応募があった案件/)).toBeTruthy();
    expect(await screen.findByRole('group', { name: '掲載の確認（直近7日）' })).toBeTruthy();
    expect(screen.getByText(/^掲載の動き（直近7日）：/)).toBeTruthy();
  } else {
    await screen.findByRole('button', { name: /直近7日に変更/ });
    expect(screen.queryByText(/直近7日に応募があった案件/)).toBeNull();
    expect(screen.queryByRole('group', { name: '掲載の確認（直近7日）' })).toBeNull();
    expect(screen.queryByText(/^掲載の動き（直近7日）：/)).toBeNull();
    expect(api.mock.calls.some(([path]) => String(path).includes('applicant-reports'))).toBe(false);
  }
});
