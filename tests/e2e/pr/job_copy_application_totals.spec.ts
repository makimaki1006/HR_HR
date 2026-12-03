import { expect, test } from '@playwright/test';
import { demoHome } from '../../../frontend/src/screens/job-copy/demoHome';
import { demoOwnerTodo } from '../../../frontend/src/screens/job-copy/demoOwnerTodo';
import { boardFixture, boardRows } from '../../../frontend/src/screens/job-copy/dealBoard.testFixtures';
import { login } from './helpers/login';

test('同じ担当・期間で今日、事業所、案件一覧、案件・求人詳細のHubSpot応募は5件、Indeed週次は3件', async ({ page }) => {
  const day = '2026-10-11';
  const at = day + 'T10:00:00+09:00';
  await page.clock.setFixedTime(new Date(at));

  const company = { id: '801', name: '照合事業所' };
  const deal = { id: '901', name: '照合案件' };
  // 翌日取得した2件を含む。10月11日基準の画面では直近28日に入らない。
  const applied = {
    listing_id: '701', fetched_at: '2026-10-12T09:00:00+09:00', applications_as_of: day,
    total: 7, missing_date: 0, by_date: { [day]: 5, '2026-10-12': 2 },
  };
  const perf = {
    schema_version: 1, source: 'hrhacker', job_id: '1234567', captured_at: at,
    rows: [{ period_start: '2026-10-05', period_end: day, impressions: 100, clicks: 20, applications: 3, cost_yen: 2500 }],
  };
  const listing = {
    id: applied.listing_id, title: '照合求人', media: 'hrh', media_job_id: perf.job_id, deal_ids: [deal.id],
    account_id: null, prefecture: null, municipality: null, category: null,
    publication_status: '掲載中', last_csv_detected_at: at, application_count: applied.total,
  };
  const customer = {
    company_id: company.id, name: company.name, deals: 1, active_deals: 1,
    latest_deal: { ...deal, active: true }, live_listings: 1, total_listings: 1,
    recent_apps: 5, prev_apps: 0, recent_cost: null, cost_per_app: null,
  };
  const boardRow = {
    ...boardRows[0], ...deal, company: company.name,
    recent_applications: 5, previous_applications: 0, applications_change: 5, applications: 17,
  };

  let applicantsAvailable = false;
  let applicantReads = 0;
  let versionReads = 0;
  await page.route('**/api/job-copy/**', route => {
    const url = new URL(route.request().url());
    const end = url.pathname.split('/').at(-1);
    if (end === 'home' || end === 'deals') expect(url.searchParams.get('owner')).toBe('11');
    switch (end) {
      case 'home': return route.fulfill({ json: {
        ...demoHome, today: day, index_built_at: at, work: demoOwnerTodo,
        home: { ...demoHome.home, customers: [customer] },
      } });
      case 'deals': return route.fulfill({ json: { ...boardFixture, applications_as_of: day, rows: [boardRow] } });
      case 'recent-changes': return route.fulfill({ json: { status: 'ready', report: { count: 0, listings: [] } } });
      case 'consultant-good': return route.fulfill({ json: { status: 'ready', rows: [] } });
      case 'company-deals': return route.fulfill({ json: {
        company, index_ready: true, deals: [{ ...deal, current: false, active: true, listings_total: 1 }],
      } });
      case 'listings': return route.fulfill({ json: {
        status: 'ready', listings: [listing], total: 1, offset: 0, next_offset: null, titles: [], deals: [deal], index_built_at: at,
      } });
      case 'deal-applications': return route.fulfill({ json: {
        applications_as_of: day, by_date: applied.by_date, missing_date: 0, shared_applications: 0, shared_by_date: {},
        listings: [{ ...applied, indeed_weekly_perf: perf }], company_lookup_failed: false, company,
      } });
      case 'listing-body-dates': return route.fulfill({ json: { dates: {} } });
      case 'applicants':
        applicantReads++;
        return applicantsAvailable
          ? route.fulfill({ json: applied })
          : route.fulfill({ status: 503, json: { code: 'temporarily_unavailable' } });
      case 'versions':
        versionReads++;
        return route.fulfill({ json: {
          listing, company_name: company.name, listing_started_on: '2026-10-05', indeed_weekly_perf: perf,
          versions: [{ written_at: '2026-10-05T12:00:00+09:00', body: '仕事内容：照合用の作業', image_urls: [] }],
          history_counts: {}, history_may_be_incomplete: false,
        } });
      default: return route.fulfill({ status: 503, json: {} });
    }
  });

  await login(page);
  await page.goto('/app/job-copy?owner_field=consultant&owner=11');
  await page.getByRole('button', { name: /顧客の一覧を開く/ }).click();
  await expect(page.getByText(/HubSpot応募と媒体の課金.*集計基準日 2026\/10\/11/)).toBeVisible();
  const home = page.getByRole('row', { name: /照合事業所/ });
  await expect(home.getByRole('cell', { name: '0 → 5 件' })).toBeVisible();
  await home.getByRole('button', { name: company.name, exact: true }).click();
  const companyTotal = page.getByRole('group', { name: '事業所の合計' });
  await expect(companyTotal.locator('strong').first()).toHaveText('5件');

  await page.getByRole('button', { name: '案件一覧', exact: true }).click();
  await expect(page.getByText(/HubSpotの応募レコード件数です。集計基準日 2026\/10\/11/)).toBeVisible();
  const board = page.getByRole('row', { name: /照合案件/ });
  await expect(board.getByRole('cell', { name: /前の4週/ })).toHaveText(/^5前の4週 0件差 [＋+]5件$/);
  await board.getByRole('link', { name: deal.name, exact: true }).click();

  const summary = page.getByRole('group', { name: '案件の合計' });
  await expect(summary.locator('strong').first()).toHaveText('5件');
  await page.getByRole('table', { name: '案件の求人一覧表' }).getByRole('button', { name: listing.title, exact: true }).click();
  const retry = page.getByTestId('band-application-state').getByRole('button', { name: 'もう一度読み込む' });
  await expect(retry).toBeVisible();
  expect(applicantReads).toBe(1);
  const readsBeforeRetry = versionReads;
  applicantsAvailable = true;
  await retry.click();

  await expect(page.getByTestId('rail-fetched')).toHaveText(/集計基準日 10\/11/);
  expect(applicantReads).toBe(2);
  expect(versionReads).toBe(readsBeforeRetry);
  const recent = page.getByTestId('band-recent');
  await expect(recent).toHaveText(/^5件.*前の4週は0件/);

  await page.getByRole('tab', { name: '推移', exact: true }).click();
  await page.getByRole('button', { name: '表', exact: true }).click();
  const weeks = page.getByRole('table', { name: '週ごとの応募・閲覧・クリック・課金' });
  await expect(weeks.getByRole('row', { name: /応募.*HubSpot|HubSpot.*応募/ }).getByRole('cell', { name: '5', exact: true })).toBeVisible();
  await expect(weeks.getByRole('row', { name: /応募.*Indeed|Indeed.*応募/ }).getByRole('cell', { name: '3', exact: true })).toBeVisible();
});
