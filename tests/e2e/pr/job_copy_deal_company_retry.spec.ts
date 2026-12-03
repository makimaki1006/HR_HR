import { expect, test } from '@playwright/test';
import { login } from './helpers/login';

test('案件直リンクで応募5件を保って事業所を再取得し、名前未取得の事業所を開く', async ({ page }) => {
  const day = '2026-10-12';
  const deal = { id: '901', name: '照合案件', current: false, active: true, listings_total: 1 };
  const listing = { id: '701', media: 'hrh', media_job_id: '701', title: '照合求人', publication_status: '掲載中', deal_ids: [deal.id] };
  let retries = 0;
  let reads = 0;
  await page.clock.setFixedTime(new Date(day + 'T12:00:00+09:00'));
  await page.route('**/api/job-copy/listings?*', route => route.fulfill({ json: {
    status: 'ready', listings: [listing], total: 1, next_offset: null, titles: [], deals: [deal], index_built_at: day,
  } }));
  await page.route('**/api/job-copy/deal-applications?*', route => {
    const params = new URL(route.request().url()).searchParams;
    expect(params.get('deal')).toBe(deal.id);
    if (params.get('ids') === '') {
      retries += 1;
      return retries === 1 ? route.fulfill({ status: 503, json: { error: 'temporarily_unavailable' } })
        : route.fulfill({ json: { company: { id: '801', name: null }, company_lookup_failed: false } });
    }
    expect(params.get('ids')).toBe(listing.id);
    reads += 1;
    return route.fulfill({ json: {
      applications_as_of: day, by_date: { [day]: 5 }, missing_date: 0, shared_applications: 0, shared_by_date: {},
      company: null, company_lookup_failed: true,
      listings: [{ listing_id: listing.id, fetched_at: day, by_date: { [day]: 5 }, missing_date: 0 }],
    } });
  });
  await page.route('**/api/job-copy/company-deals?*', route => route.fulfill({ json: { company: { id: '801', name: null }, deals: [deal] } }));
  await page.route('**/api/job-copy/listing-body-dates?*', route => route.fulfill({ json: { dates: {} } }));

  await login(page);
  await page.goto('/app/job-copy?deal=901&owner=11');
  const applications = page.getByRole('group', { name: '案件の合計' }).locator('strong').first();
  const retry = page.getByRole('button', { name: '事業所を再取得', exact: true });
  await expect(applications).toHaveText('5件');
  await retry.click();
  await expect.poll(() => retries).toBe(1);
  await expect(retry).toBeEnabled();
  await expect(applications).toHaveText('5件');
  await retry.click();
  const company = page.getByRole('button', { name: '事業所 801の合計を見る' });
  await expect(company).toBeVisible();
  await expect(retry).toHaveCount(0);
  await expect(applications).toHaveText('5件');
  expect(retries).toBe(2);
  expect(reads).toBe(1);
  await company.click();
  await expect(page).toHaveURL(url => url.searchParams.get('company') === '801' && !url.searchParams.has('deal') && url.searchParams.get('owner') === '11');
  await expect(page.getByRole('heading', { name: '事業所 801', exact: true })).toBeVisible();
});
