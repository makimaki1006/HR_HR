// Local preview only (npx vite, then open /static/app/job-copy-preview.html). Not a build entry.
// Renders the job copy screen with the fictional demo data and demo market data, without the
// shared App Shell (which needs /api/nav from Rust). Sends no request to the backend.
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { demoPerformanceV2Job, jobs } from '../screens/job-copy/data';
import { JobCopyScreen } from '../screens/job-copy/JobCopyScreen';
import '../styles/app.css';

// 新しい形の実績を持つ架空の求人を足して、推移タブの見た目を確かめられるようにする
if (!jobs.includes(demoPerformanceV2Job)) jobs.push(demoPerformanceV2Job);
// 古い形（形式1）の AirWork（上の数は有料だけ）を確かめるため、架空の求人2に週ごとの実績を足す
const airwork = jobs.find(job => job.id === 'demo-job-002');
if (airwork && !airwork.hrhPerformance) airwork.hrhPerformance = { schema_version: 1, source: 'airwork', job_id: '98765', captured_at: '2026-10-12T00:00:00Z', rows: [
  { period_start: '2026-09-07', period_end: '2026-09-13', impressions: 900, clicks: 40, cost_yen: 7000, applications: 2 },
  { period_start: '2026-09-14', period_end: '2026-09-20', impressions: 950, clicks: 42, cost_yen: 7200, applications: 3 },
  { period_start: '2026-09-21', period_end: '2026-09-27', impressions: 870, clicks: 35, cost_yen: 6800, applications: 1 },
] };
const url = new URL(window.location.href);
if (url.searchParams.get('demo') !== '1') {
  url.searchParams.set('demo', '1');
  window.history.replaceState(null, '', url);
}
const root = document.getElementById('app-root');
if (root) createRoot(root).render(<StrictMode><div className="jc-shell"><JobCopyScreen /></div></StrictMode>);
