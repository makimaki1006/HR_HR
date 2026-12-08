#!/usr/bin/env node
// Load test driver for 案件管理 (/app/job-copy): N consultants keep opening 案件一覧 -> 案件ページ against the
// real rust_dashboard binary, with HubSpot / Google OIDC / Google Sheets replaced by fake_jobcopy.mjs.
// Records per-API latency / failures / response size, the fake's HubSpot calls and 429s, and the app's RSS
// every 2 s (`ps -o rss=`). No dependencies (Node >= 18). See scripts/loadtest/job_copy_README.md.

import { execFile, execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../..');

function parseArgs(argv) {
  const o = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith('--')) continue;
    const v = argv[i + 1] && !argv[i + 1].startsWith('--') ? argv[++i] : 'true';
    o[a.slice(2)] = v;
  }
  return o;
}
const A = parseArgs(process.argv.slice(2));
const num = (k, d) => (A[k] !== undefined ? Number(A[k]) : d);
const OPT = {
  users: num('users', 20),
  duration: num('duration', 600),
  rushSeconds: num('rush-seconds', 30),
  thinkMin: num('think-min', 5),
  thinkMax: num('think-max', 20),
  clientTimeoutMs: num('client-timeout-ms', 35_000),
  indexTimeoutS: num('index-timeout', 1800),
  rssIntervalMs: num('rss-interval-ms', 2000),
  appPort: num('app-port', 9428),
  fakePort: num('fake-port', 9500),
  listings: num('listings', 41000),
  deals: num('deals', 3900),
  bin: A.bin ?? path.join(process.env.CARGO_TARGET_DIR ?? path.join(ROOT, 'target-private'), 'debug', 'rust_dashboard'),
  db: A.db ?? null,
  indeedDb: A['indeed-db'] ?? null,
  label: A.label ?? 'jobcopy',
  outDir: A.out ?? path.join(HERE, 'results'),
  seed: num('seed', 42),
  preparingRetries: num('preparing-retries', 30),
  // 取引の詳細を「取引の項目だけ」で読むか（2026-12-08 の直しの後の画面）。false なら直す前の画面と同じ呼び方
  dealOnly: (A['deal-only'] ?? 'false') === 'true',
  appEnv: Object.fromEntries((A['app-env'] ?? '').split(',').filter(Boolean).map(kv => [kv.slice(0, kv.indexOf('=')), kv.slice(kv.indexOf('=') + 1)])),
  fake: ['latency-ms', 'jitter-ms', 'limit-10s', 'limit-1s', 'search-per-sec', 'sheets-latency-ms'].filter(k => A[k] !== undefined).flatMap(k => [`--${k}`, A[k]]),
};
const APP = `http://localhost:${OPT.appPort}`;
const FAKE = `http://127.0.0.1:${OPT.fakePort}`;

let rngState = OPT.seed >>> 0;
function rnd() {
  rngState = (rngState + 0x6d2b79f5) | 0;
  let t = Math.imul(rngState ^ (rngState >>> 15), 1 | rngState);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const uniform = (a, b) => a + (b - a) * rnd();
const sleep = ms => new Promise(r => setTimeout(r, Math.max(0, ms)));
const pct = (sorted, p) => (sorted.length ? sorted[Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1)] : NaN);
const fmt = v => (Number.isFinite(v) ? (Math.abs(v) >= 100 ? v.toFixed(0) : v.toFixed(1)) : '-');
const mb = kb => (Number.isFinite(kb) ? (kb / 1024).toFixed(0) : '-');
const log = (...xs) => console.log(`[job_copy_run ${new Date().toISOString().slice(11, 19)}]`, ...xs);

// ---------------------------------------------------------------------------
// safety: never reach the real HubSpot / Google
// ---------------------------------------------------------------------------
function safetyChecks() {
  // dotenvy::dotenv() walks up from the app's cwd; a .env there could add real keys.
  for (let d = ROOT; ; d = path.dirname(d)) {
    if (fs.existsSync(path.join(d, '.env'))) throw new Error(`refusing to start: ${path.join(d, '.env')} exists (dotenv would load it)`);
    if (path.dirname(d) === d) break;
  }
  if (!fs.existsSync(OPT.bin)) throw new Error(`app binary not found: ${OPT.bin} (--bin)`);
  // the Sheets base URL override must be compiled in, otherwise values.get would go to sheets.googleapis.com
  const bin = fs.readFileSync(OPT.bin);
  if (!bin.includes(Buffer.from('SHEETS_API_BASE'))) {
    throw new Error('the binary does not read SHEETS_API_BASE: apply scripts/loadtest/sheets-base-url.patch and rebuild');
  }
  if (!bin.includes(Buffer.from('HUBSPOT_BASE_URL'))) throw new Error('the binary does not read HUBSPOT_BASE_URL');
  if (!bin.includes(Buffer.from('GOOGLE_OIDC_DISCOVERY_URL_DEBUG'))) throw new Error('not a debug build (GOOGLE_OIDC_DISCOVERY_URL_DEBUG is debug-only)');
}

// ---------------------------------------------------------------------------
// processes
// ---------------------------------------------------------------------------
const children = [];
function stopChildren() { for (const c of children) { try { c.kill('SIGTERM'); } catch { /* gone */ } } }
process.on('exit', stopChildren);
process.on('SIGINT', () => { stopChildren(); process.exit(130); });

async function waitFor(url, ms, what) {
  const deadline = Date.now() + ms;
  for (;;) {
    try { const r = await fetch(url); if (r.ok) return; } catch { /* starting */ }
    if (Date.now() > deadline) throw new Error(`${what} did not become ready: ${url}`);
    await sleep(300);
  }
}
const run = (cmd, argv) => new Promise((res, rej) => {
  const p = spawn(cmd, argv, { stdio: 'inherit' });
  p.on('exit', c => (c === 0 ? res() : rej(new Error(`${cmd} ${argv.join(' ')} exit ${c}`))));
});
const vuEmail = n => `lt-user${String(n).padStart(3, '0')}@f-a-c.co.jp`;

async function startProcesses(workDir) {
  const fakeLog = fs.openSync(path.join(workDir, 'fake_jobcopy.log'), 'w');
  const fake = spawn(process.execPath, [path.join(HERE, 'fake_jobcopy.mjs'), '--port', String(OPT.fakePort), '--listings', String(OPT.listings), '--deals', String(OPT.deals), ...OPT.fake], { stdio: ['ignore', fakeLog, fakeLog] });
  children.push(fake);
  await waitFor(`${FAKE}/_health`, 60_000, 'fake_jobcopy');

  let db = OPT.db;
  if (!db) { db = path.join(workDir, 'hellowork.db'); await run('python3', [path.join(ROOT, 'scripts/e2e/make_fixture_db.py'), db]); }
  let indeedDb = OPT.indeedDb;
  if (!indeedDb) {
    const local = path.join(ROOT, 'data/indeed_insights.db');
    if (fs.existsSync(local)) indeedDb = local;
    else { indeedDb = path.join(workDir, 'indeed_insights.db'); await run('python3', [path.join(HERE, 'make_indeed_min_db.py'), indeedDb]); }
  }
  const saJson = {
    type: 'service_account', project_id: 'loadtest-fake', private_key_id: 'loadtest', client_email: 'loadtest@example.invalid', client_id: '1',
    private_key: fs.readFileSync(path.join(ROOT, 'tests/fixtures/oidc/test_key_1.pem'), 'utf8'), token_uri: `${FAKE}/token`,
  };
  // Start from an empty environment: only what the test needs (no real keys can leak in from the shell).
  const env = {
    PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR ?? os.tmpdir(), LANG: process.env.LANG ?? 'en_US.UTF-8',
    PORT: String(OPT.appPort),
    ALLOWED_DOMAINS: 'f-a-c.co.jp',
    HELLOWORK_DB_PATH: db, // HELLOWORK_DB_ENABLED is left unset (off), as in production since 2026-10-23
    INDEED_DB_PATH: indeedDb,
    HUBSPOT_ACCESS_TOKEN: 'fake-loadtest-token',
    HUBSPOT_BASE_URL: FAKE,
    GOOGLE_OIDC_CLIENT_ID: 'test-client',
    GOOGLE_OIDC_CLIENT_SECRET: 'test-secret',
    GOOGLE_OIDC_REDIRECT_URL: `${APP}/auth/google/callback`,
    GOOGLE_OIDC_HOSTED_DOMAIN: 'f-a-c.co.jp',
    GOOGLE_OIDC_DISCOVERY_URL_DEBUG: `${FAKE}/oidc/.well-known/openid-configuration`,
    GOOGLE_SA_KEY_B64: Buffer.from(JSON.stringify(saJson)).toString('base64'),
    SPREADSHEET_ID: 'loadtest-fake-spreadsheet',
    SHEETS_API_BASE: `${FAKE}/v4/spreadsheets`,
    RUST_LOG: process.env.RUST_LOG ?? 'info',
    ...OPT.appEnv,
  };
  for (const k of ['HUBSPOT_BASE_URL', 'SHEETS_API_BASE', 'GOOGLE_OIDC_DISCOVERY_URL_DEBUG']) {
    if (!env[k].startsWith('http://127.0.0.1:')) throw new Error(`${k} must point at the local fake: ${env[k]}`);
  }
  if (!saJson.token_uri.startsWith('http://127.0.0.1:')) throw new Error('token_uri must point at the local fake');
  log(`endpoints: HUBSPOT_BASE_URL=${env.HUBSPOT_BASE_URL} SHEETS_API_BASE=${env.SHEETS_API_BASE} token_uri=${saJson.token_uri} OIDC=${env.GOOGLE_OIDC_DISCOVERY_URL_DEBUG}`);
  const appLogPath = path.join(workDir, 'app.log');
  const appLog = fs.openSync(appLogPath, 'w');
  const app = spawn(OPT.bin, [], { cwd: ROOT, stdio: ['ignore', appLog, appLog], env });
  children.push(app);
  return { app, appLogPath, appStartedAt: Date.now() };
}

// ---------------------------------------------------------------------------
// RSS sampler
// ---------------------------------------------------------------------------
const rss = []; // {t (ms since app start), kb, phase}
let phase = 'startup';
function startRss(pid, appStartedAt) {
  const tick = () => execFile('ps', ['-o', 'rss=', '-p', String(pid)], (err, out) => {
    const kb = Number(String(out).trim());
    if (!err && Number.isFinite(kb) && kb > 0) rss.push({ t: Date.now() - appStartedAt, kb, phase });
  });
  tick();
  return setInterval(tick, OPT.rssIntervalMs);
}

// ---------------------------------------------------------------------------
// HTTP with a per-user cookie jar
// ---------------------------------------------------------------------------
class Jar {
  constructor() { this.c = new Map(); }
  take(res) {
    for (const sc of res.headers.getSetCookie?.() ?? []) {
      const [pair, ...attrs] = sc.split(';');
      const i = pair.indexOf('=');
      const k = pair.slice(0, i).trim(), v = pair.slice(i + 1).trim();
      if (attrs.some(a => /max-age=0\b/i.test(a.trim())) || v === '') this.c.delete(k); else this.c.set(k, v);
    }
  }
  header() { return [...this.c].map(([k, v]) => `${k}=${v}`).join('; '); }
}
async function loginVu(n) {
  const jar = new Jar();
  const email = vuEmail(n);
  let r = await fetch(`${APP}/auth/google/login`, { redirect: 'manual' });
  jar.take(r);
  const authz = r.headers.get('location');
  if (r.status !== 303 && r.status !== 302) throw new Error(`login start ${r.status}`);
  if (!authz.startsWith(`${FAKE}/oidc/`)) throw new Error(`login redirected outside the fake: ${authz.slice(0, 60)}`);
  r = await fetch(`${authz}&login_hint=${encodeURIComponent(email)}`, { redirect: 'manual' });
  const cb = r.headers.get('location');
  r = await fetch(cb, { redirect: 'manual', headers: { cookie: jar.header() } });
  jar.take(r);
  if (r.status !== 200) throw new Error(`callback ${r.status}: ${(await r.text()).slice(0, 200)}`);
  await r.text();
  return { n, email, jar };
}

const records = []; // {vu, ep, start, dur, status, kind, bytes, appStatus}
// 求人が 1 件も無い案件の listings?deal は 400 listing_deal_not_found。画面は「求人 0 件」として扱う（失敗ではない）。
const expected = r => r.status === 400 && r.kind === 'listing_deal_not_found';
const failed = r => r.status !== 200 && !expected(r);
let T0 = 0;
async function call(vu, ep, urlPath, timeoutMs = OPT.clientTimeoutMs) {
  const start = Date.now();
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeoutMs);
  let status, body = null, bytes = 0;
  try {
    const r = await fetch(`${APP}${urlPath}`, { headers: { cookie: vu.jar.header(), accept: 'application/json', 'x-requested-with': 'fetch' }, signal: ctl.signal, redirect: 'manual' });
    status = r.status;
    const buf = Buffer.from(await r.arrayBuffer());
    bytes = buf.length;
    if (bytes && (r.headers.get('content-type') ?? '').includes('json')) { try { body = JSON.parse(buf.toString('utf8')); } catch { /* keep null */ } }
  } catch (e) {
    status = e.name === 'AbortError' ? 'client_timeout' : 'net_error';
  } finally {
    clearTimeout(timer);
  }
  const appStatus = body && typeof body.status === 'string' ? body.status : null;
  records.push({ vu: vu.n, ep, start: start - T0, dur: Date.now() - start, status, kind: body?.error_kind ?? body?.code ?? null, bytes, appStatus });
  return { status, body };
}
/** The screen polls while the server says "preparing" (2–3 s backoff). Returns the last answer. */
async function callReady(vu, ep, urlPath, waitMs, timeoutMs) {
  for (let k = 0; ; k++) {
    const r = await call(vu, ep, urlPath, timeoutMs);
    const preparing = r.status === 200 && r.body && (r.body.status === 'preparing' || r.body.status === 'loading');
    if (!preparing || k >= OPT.preparingRetries) return r;
    await sleep(waitMs);
  }
}

// ---------------------------------------------------------------------------
// scenario
// ---------------------------------------------------------------------------
const OWNER_Q = 'owner=all&owner_field=consultant';
async function openApp(vu) {
  await Promise.all([
    call(vu, 'nav', '/api/nav'),
    callReady(vu, 'consultant-scope', `/api/job-copy/consultant-scope?${OWNER_Q}`, 2000),
  ]);
}
async function dealList(vu) {
  const r = await callReady(vu, 'deals', `/api/job-copy/deals?${OWNER_Q}`, 2000);
  const rows = r.status === 200 && Array.isArray(r.body?.rows) ? r.body.rows : [];
  // consultant-good runs after the board is ready (120 s timeout on the screen)
  void callReady(vu, 'consultant-good', `/api/job-copy/consultant-good?${OWNER_Q}`, 3000, 120_000);
  return rows.map(x => x.id).filter(Boolean);
}
const chunk = (xs, n) => Array.from({ length: Math.ceil(xs.length / n) }, (_, k) => xs.slice(k * n, k * n + n));
async function bodyDates(vu, ids, ep) {
  await Promise.all(chunk([...ids].sort(), 50).map(c => call(vu, ep, `/api/job-copy/listing-body-dates?ids=${c.join(',')}`, 120_000)));
}
async function openDeal(vu, id) {
  const e = encodeURIComponent(id);
  // panels that mount together on the deal page
  const panels = Promise.all([
    call(vu, 'deal-todo', `/api/job-copy/deals/${e}/todo`),
    // 本番の画面と同じ呼び方: 契約・成果（最新を読む）、初回MTGの目標、次の予定（最新を読む）×2
    ...[['crm-workspace-contract', 'contract_start_date,contract_expiration_date,amount', true],
      ['crm-workspace-goals', 'teian', false],
      ['crm-workspace-todo', 'actionyotei,actionnaiyou', true],
      ['crm-workspace-todo2', 'actionyotei,actionnaiyou,contract_expiration_date', true]].map(([ep, props, fresh]) =>
      call(vu, ep, `/api/crm/workspace/deals/${e}?deal_props=${props}${fresh ? '&fresh=1' : ''}${OPT.dealOnly ? '&deal_only=1' : ''}`)),
    call(vu, 'crm-edit-schema', `/api/crm/edit-schema?deal_id=${e}`),
    call(vu, 'crm-property-catalog', '/api/crm/property-catalog'),
    call(vu, 'consulting-deal-detail', `/api/consulting/deal-detail?deal_id=${e}`),
    // useWeeklyBenchmark does not poll: a 'preparing' answer is shown as is (no retry)
    call(vu, 'weekly-benchmark', `/api/job-copy/weekly-benchmark?deal=${e}&weeks=12`, 30_000),
  ]);
  // loadDealData: listings pages (50 each) -> deal-applications + body dates -> company names / company deals
  const listingIds = [];
  let offset = 0;
  for (let guard = 0; offset !== null && guard < 60; guard++) {
    const r = await call(vu, 'listings?deal', `/api/job-copy/listings?deal=${e}&offset=${offset}&sort=title&descending=false`);
    if (r.status !== 200 || !r.body) break;
    for (const l of r.body.listings ?? []) listingIds.push(l.id);
    offset = Number.isFinite(r.body.next_offset) && r.body.next_offset > offset ? r.body.next_offset : null;
  }
  if (listingIds.length) {
    const [apps] = await Promise.all([
      call(vu, 'deal-applications', `/api/job-copy/deal-applications?deal=${e}`, 120_000),
      bodyDates(vu, listingIds, 'listing-body-dates'),
    ]);
    const company = apps.body?.company?.id;
    await Promise.all([
      ...chunk(listingIds, 50).map(c => call(vu, 'listings/companies', `/api/job-copy/listings/companies?ids=${c.join(',')}`, 60_000)),
      company ? call(vu, 'company-deals', `/api/job-copy/company-deals?company=${encodeURIComponent(company)}&${OWNER_Q}`, 120_000) : null,
    ]);
  }
  await panels;
  return listingIds;
}
async function runVu(vu, endAt) {
  await sleep(uniform(0, OPT.rushSeconds * 1000));
  await openApp(vu);
  while (Date.now() < endAt) {
    const ids = await dealList(vu);
    if (!ids.length) { await sleep(5000); continue; }
    const id = ids[Math.floor(rnd() * ids.length)];
    const listingIds = await openDeal(vu, id);
    const think = uniform(OPT.thinkMin, OPT.thinkMax) * 1000;
    if (Date.now() + think >= endAt) break;
    await sleep(think);
    if (rnd() < 0.3 && listingIds.length) await bodyDates(vu, listingIds, 'listing-body-dates(tab2)');
  }
}

// ---------------------------------------------------------------------------
// report
// ---------------------------------------------------------------------------
function epTable(recs) {
  const eps = [...new Set(recs.map(r => r.ep))].sort();
  const rows = ['| API | 件数 | 失敗 | 失敗の内訳 | 想定内の 400（求人 0 件） | preparing | p50 ms | p95 ms | 最大 ms | 応答 p50 KB | 応答 最大 KB |', '|---|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|'];
  for (const ep of [...eps, '(全体)']) {
    const rs = ep === '(全体)' ? recs : recs.filter(r => r.ep === ep);
    const durs = rs.map(r => r.dur).sort((a, b) => a - b);
    const sizes = rs.filter(r => r.status === 200).map(r => r.bytes / 1024).sort((a, b) => a - b);
    const bad = rs.filter(failed);
    const by = {};
    for (const r of bad) { const k = `${r.status}${r.kind ? ` ${r.kind}` : ''}`; by[k] = (by[k] ?? 0) + 1; }
    const prep = rs.filter(r => r.appStatus === 'preparing' || r.appStatus === 'loading').length;
    rows.push(`| ${ep} | ${rs.length} | ${bad.length} | ${Object.entries(by).map(([k, v]) => `${k}: ${v}`).join(', ') || '-'} | ${rs.filter(expected).length} | ${prep} | ${fmt(pct(durs, 50))} | ${fmt(pct(durs, 95))} | ${fmt(durs[durs.length - 1])} | ${fmt(pct(sizes, 50))} | ${fmt(sizes[sizes.length - 1])} |`);
  }
  return rows.join('\n');
}
function rssSummary(samples) {
  if (!samples.length) return { n: 0 };
  const kbs = samples.map(s => s.kb);
  const max = Math.max(...kbs);
  return { n: samples.length, first: kbs[0], last: kbs[kbs.length - 1], max, maxAt: samples[kbs.indexOf(max)].t, p50: pct([...kbs].sort((a, b) => a - b), 50) };
}
function hubspotTable(fakeStats) {
  const rows = Object.entries(fakeStats.byType).sort((a, b) => (b[1].ok + b[1].r429 + b[1].other) - (a[1].ok + a[1].r429 + a[1].other))
    .map(([t, v]) => `| ${t} | ${v.ok} | ${v.r429} | ${v.other} |`);
  return ['| 呼び出しの種類 | 成功 | 429 | その他 |', '|---|---:|---:|---:|', ...rows].join('\n');
}
function perSecPeaks(perSec, fromS, toS) {
  let total = 0, total429 = 0, peak1 = 0, search = 0, peak10 = 0;
  const secs = [];
  for (let s = Math.max(0, fromS); s < Math.min(toS, perSec.length); s++) {
    let ok = 0;
    for (const [k, v] of Object.entries(perSec[s] ?? {})) {
      const [type, outcome] = k.split('|');
      if (type.startsWith('sheets:') || type === 'google_sa_token') continue;
      if (outcome === '429') total429 += v; else { ok += v; if (type.startsWith('search:')) search += v; }
    }
    total += ok; peak1 = Math.max(peak1, ok); secs.push(ok);
  }
  for (let i = 0; i < secs.length; i++) peak10 = Math.max(peak10, secs.slice(i, i + 10).reduce((a, b) => a + b, 0));
  const n = secs.length || 1;
  return { seconds: secs.length, total, total429, avg: total / n, peak1, peak10, searchAvg: search / n };
}
function report(ctx) {
  const { fakeStats, appLog, loginErrors, vus, runId, idx, shape, scenarioStart, scenarioEnd, appStartedAt, fakeT0 } = ctx;
  const rStart = rssSummary(rss.filter(s => s.phase === 'startup'));
  const rScen = rssSummary(rss.filter(s => s.phase === 'scenario'));
  const rAll = rssSummary(rss);
  const toS = ms => (ms / 1000);
  // RSS timeline (every 30 s: max within bucket)
  const tl = ['| 起動からの秒 | 局面 | RSS 最大 MB |', '|---:|---|---:|'];
  for (let s = 0; s * 1000 <= (rss[rss.length - 1]?.t ?? 0); s += 30) {
    const b = rss.filter(x => x.t >= s * 1000 && x.t < (s + 30) * 1000);
    if (b.length) tl.push(`| ${s} | ${[...new Set(b.map(x => x.phase))].join('/')} | ${mb(Math.max(...b.map(x => x.kb)))} |`);
  }
  const appStartS = Math.floor((appStartedAt - fakeT0) / 1000);
  const scenFromS = Math.floor((scenarioStart - fakeT0) / 1000);
  const scenToS = Math.ceil((scenarioEnd - fakeT0) / 1000);
  const hsStartup = perSecPeaks(fakeStats.perSec, appStartS, scenFromS);
  const hsScen = perSecPeaks(fakeStats.perSec, scenFromS, scenToS);
  const hsRow = (name, w) => `| ${name} | ${w.seconds} | ${w.total} | ${fmt(w.avg)} | ${w.peak1} | ${w.peak10} | ${fmt(w.searchAvg)} | ${w.total429} |`;
  const logLines = appLog.replace(/\x1b\[[0-9;]*m/g, '').split('\n');
  const grep = re => logLines.filter(l => re.test(l)).length;
  const warnKinds = {};
  for (const l of logLines) {
    const m = l.match(/ (WARN|ERROR) ([\w:]+): (.{0,80})/);
    if (m) { const k = `${m[1]} ${m[2]}: ${m[3].replace(/\d+/g, 'N')}`; warnKinds[k] = (warnKinds[k] ?? 0) + 1; }
  }
  const warnTop = Object.entries(warnKinds).sort((a, b) => b[1] - a[1]).slice(0, 15).map(([k, v]) => `- ${v} × \`${k}\``).join('\n') || '- なし';
  const builds = logLines.filter(l => /job-copy index build"?$|job-copy index build\b/.test(l) && /elapsed_ms/.test(l)).slice(-2).map(l => `\`${l.slice(0, 220)}\``).join('\n- ');
  const o = fakeStats.options;
  const scen = records.filter(r => r.start >= 0);
  return `# 案件管理の負荷試験 — ${OPT.label} (${runId})

- git: \`${gitHead()}\` / バイナリ: \`${path.relative(ROOT, OPT.bin)}\`（debug ビルド。偽 Google ログインが debug 限定のため）
- 利用者: ${OPT.users} 人（ログインできた ${vus.length} 人、失敗 ${loginErrors.length}${loginErrors.length ? `: ${loginErrors.slice(0, 2).join('; ')}` : ''}）、開始を ${OPT.rushSeconds} 秒に散らす、考える時間 ${OPT.thinkMin}〜${OPT.thinkMax} 秒、長さ ${OPT.duration} 秒、打ち切り ${OPT.clientTimeoutMs} ms（一部の API は画面と同じ 60〜120 秒）
- 偽 HubSpot: 応答 ${o.latencyMs} ± ${o.jitterMs} ms、上限 ${o.limit10s}/10 秒・${o.limit1s}/秒、Search ${o.searchPerSec}/秒。偽シートの応答 ${o.sheetsLatencyMs} ms + 大きさ分
- データ: 求人 ${shape.listings}（取引に付いた ${shape.listings_linked}）、取引 ${shape.deals}（求人のある ${shape.deals_with_listings}）、会社 ${shape.companies}、応募 ${shape.applications}、シート ${Object.entries(shape.sheets).map(([k, v]) => `${k} ${v.rows}行`).join('・')}

## 結果の要約

- 求人の索引ができるまで: ${idx.readyS !== null ? `${fmt(idx.readyS)} 秒（アプリ起動から）` : `できず（${OPT.indexTimeoutS} 秒で打ち切り）`}。案件一覧（/api/job-copy/deals）が ready になったのは ${idx.dealsReadyS !== null ? `${fmt(idx.dealsReadyS)} 秒` : '待っている間には無し'}。
- アプリの RSS: 起動〜索引作り ${mb(rStart.max)} MB（最大、起動 ${fmt(toS(rStart.maxAt ?? NaN))} 秒）、シナリオ中 最大 ${mb(rScen.max)} MB（開始時 ${mb(rScen.first)} → 終了時 ${mb(rScen.last)} MB）、全体の最大 ${mb(rAll.max)} MB。2GB に対し ${fmt((rAll.max / 1024 / 2048) * 100)} %、4GB に対し ${fmt((rAll.max / 1024 / 4096) * 100)} %。
- シナリオ中の要求 ${scen.length} 件、失敗 ${scen.filter(failed).length} 件（求人 0 件の案件の 400 ${scen.filter(expected).length} 件は除く。うち打ち切り ${scen.filter(r => r.status === 'client_timeout').length}）。
- 偽 HubSpot: シナリオ中 ${hsScen.total} 回（429 ${hsScen.total429}）、起動〜索引 ${hsStartup.total} 回（429 ${hsStartup.total429}）。同時処理の最大 ${fakeStats.peakInFlight}。

## API ごと（シナリオ中）

${epTable(scen)}

## RSS の推移（30 秒ごとの最大）

${tl.join('\n')}

## 偽 HubSpot 側（シートと Google のトークンは除く）

| 区間 | 秒 | 呼び出し | 平均/秒 | 1 秒の最大 | 10 秒の最大 | Search 平均/秒 | 429 |
|---|---:|---:|---:|---:|---:|---:|---:|
${hsRow('起動〜索引ができるまで（+ログイン）', hsStartup)}
${hsRow('シナリオ', hsScen)}

429 の内訳（全体）: ${Object.entries(fakeStats.policy429 ?? {}).map(([k, v]) => `${k} ${v}`).join(', ') || 'なし'}。偽物が返した量: ${fmt(fakeStats.bytesOut / 1024 / 1024)} MB。

${hubspotTable(fakeStats)}

## アプリのログ

- 索引作りの記録: ${builds ? `\n- ${builds}` : 'なし'}
- \`HubSpot API を retry します\`: ${grep(/HubSpot API を retry します/)}、\`hubspot_busy\`: ${grep(/hubspot_busy/)}、WARN ${grep(/ WARN /)} 行、ERROR ${grep(/ ERROR /)} 行
- 多い WARN / ERROR（数字は N に置換）:
${warnTop}
`;
}
function gitHead() {
  try {
    const sha = execFileSync('git', ['-C', ROOT, 'rev-parse', '--short', 'HEAD']).toString().trim();
    const dirty = execFileSync('git', ['-C', ROOT, 'status', '--porcelain', '--', 'src']).toString().trim();
    return `${sha}${dirty ? ' + 未コミットの src/ の変更（sheets-base-url.patch）' : ''}`;
  } catch { return 'unknown'; }
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------
async function main() {
  safetyChecks();
  const runId = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jobcopy_loadtest_'));
  log(`workdir ${workDir}`);
  const { app, appLogPath, appStartedAt } = await startProcesses(workDir);
  const fakeT0 = (await (await fetch(`${FAKE}/_stats`)).json()).t0;
  const rssTimer = startRss(app.pid, appStartedAt);
  app.on('exit', code => log(`app exited (${code})`));
  await waitFor(`${APP}/health`, 180_000, 'rust_dashboard');
  log(`app healthy after ${fmt((Date.now() - appStartedAt) / 1000)} s`);

  // wait for the listing index (and note when the deal board becomes ready)
  const probe = await loginVu(OPT.users + 1);
  const idx = { readyS: null, dealsReadyS: null, lastProgress: null };
  const deadline = Date.now() + OPT.indexTimeoutS * 1000;
  for (let k = 0; Date.now() < deadline; k++) {
    const r = await fetch(`${APP}/api/job-copy/listings?offset=0`, { headers: { cookie: probe.jar.header(), accept: 'application/json' } }).then(x => x.json()).catch(() => null);
    if (idx.dealsReadyS === null) {
      const d = await fetch(`${APP}/api/job-copy/deals?${OWNER_Q}`, { headers: { cookie: probe.jar.header(), accept: 'application/json' } }).then(x => x.json()).catch(() => null);
      if (d?.status === 'ready') idx.dealsReadyS = (Date.now() - appStartedAt) / 1000;
    }
    if (r && r.status !== 'preparing') { idx.readyS = (Date.now() - appStartedAt) / 1000; break; }
    idx.lastProgress = r?.progress ?? null;
    if (k % 10 === 0) log(`index preparing: ${JSON.stringify(r?.progress ?? r)?.slice(0, 160)} RSS ${mb(rss[rss.length - 1]?.kb)} MB`);
    await sleep(3000);
  }
  log(idx.readyS !== null ? `index ready after ${fmt(idx.readyS)} s` : 'index not ready before --index-timeout; running the scenario anyway');
  const shape = await (await fetch(`${FAKE}/_shape`)).json();

  phase = 'login';
  log(`logging in ${OPT.users} users`);
  const vus = [], loginErrors = [];
  for (let i = 0; i < OPT.users; i += 10) {
    const batch = await Promise.allSettled(Array.from({ length: Math.min(10, OPT.users - i) }, (_, k) => loginVu(i + k)));
    for (const b of batch) (b.status === 'fulfilled' ? vus.push(b.value) : loginErrors.push(String(b.reason?.message ?? b.reason)));
  }
  if (!vus.length) throw new Error(`no user could log in: ${loginErrors[0]}`);

  phase = 'scenario';
  T0 = Date.now();
  const scenarioStart = T0;
  const endAt = T0 + OPT.duration * 1000;
  const progress = setInterval(() => {
    log(`t=${Math.round((Date.now() - T0) / 1000)}s requests=${records.length} failed=${records.filter(failed).length} RSS ${mb(rss[rss.length - 1]?.kb)} MB`);
  }, 30_000);
  await Promise.all(vus.map(vu => runVu(vu, endAt)));
  clearInterval(progress);
  const scenarioEnd = Date.now();
  await sleep(2000);
  phase = 'after';
  clearInterval(rssTimer);
  const fakeStats = await (await fetch(`${FAKE}/_stats`)).json();
  const appLog = fs.readFileSync(appLogPath, 'utf8');

  fs.mkdirSync(OPT.outDir, { recursive: true });
  const md = report({ fakeStats, appLog, loginErrors, vus, runId, idx, shape, scenarioStart, scenarioEnd, appStartedAt, fakeT0 });
  const base = path.join(OPT.outDir, `${runId}-${OPT.label}`);
  fs.writeFileSync(`${base}.md`, md);
  fs.writeFileSync(`${base}.json`, JSON.stringify({ options: OPT, meta: { runId, appStartedAt, fakeT0, scenarioStart, scenarioEnd, idx, shape, loginErrors, vus: vus.length, git: gitHead() }, rss, records, fakeStats }));
  fs.copyFileSync(appLogPath, `${base}.app.log`);
  log(`report: ${base}.md`);
  console.log(md);
  stopChildren();
}

main().catch(e => { console.error(e); stopChildren(); process.exit(1); });
