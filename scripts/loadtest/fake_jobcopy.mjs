#!/usr/bin/env node
// Fake HubSpot + Google (OIDC / service-account token / Sheets values.get) for the job-copy
// (案件管理 /app/job-copy) load test. No dependencies (Node >= 18). Never talks to the real services.
//
// HubSpot side: a generic, deterministic object store for the objects the job-copy screens and their
// background workers read: 0-420 (求人), 0-421 (応募), deals, companies, contacts, calls / notes / emails /
// meetings. Supports list (GET /crm/v3/objects/{t}), get, batch read (+ propertiesWithHistory), search
// (filters / sorts / after, 10k window), v3 / v4 associations (batch + paged GET), owners, pipelines,
// properties (+ batch read, groups, single), association labels, access-token-info.
// Emulated latency and HubSpot-like limits (general 190 / 10 s and 19 / s, Search 5 / s; 429 + Retry-After).
// Associations with no targets are answered as HubSpot does (207, NO_ASSOCIATIONS_FOUND per source).
//
// Google side: /oidc/* (same as fake_hubspot.mjs; debug build only), POST /token (service-account JWT
// grant: always returns a token), GET /v4/spreadsheets/{id}/values/{range} (the CS_* sheets, generated
// from the same deals). Unknown sheets answer 400 like the real API.
//
// Control: GET /_stats, POST /_reset, GET /_health, GET /_shape (data sizes).
//
// Usage: node scripts/loadtest/fake_jobcopy.mjs [--port 9500] [--latency-ms 300] [--jitter-ms 100]
//   [--limit-10s 190] [--limit-1s 19] [--search-per-sec 5] [--listings 41000] [--deals 3900]
//   [--sheets-latency-ms 400] [--seed 1]

import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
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
const args = parseArgs(process.argv.slice(2));
const num = (k, d) => (args[k] !== undefined ? Number(args[k]) : d);
const OPT = {
  port: num('port', 9500),
  latencyMs: num('latency-ms', 300),
  jitterMs: num('jitter-ms', 100),
  limit10s: num('limit-10s', 190),
  limit1s: num('limit-1s', 19),
  searchPerSec: num('search-per-sec', 5),
  rateLimitedLatencyMs: num('429-latency-ms', 40),
  sheetsLatencyMs: num('sheets-latency-ms', 400),
  listings: num('listings', 41000),
  deals: num('deals', 3900),
  owners: num('owners', 60),
  consultants: num('consultants', 40),
  seed: num('seed', 1),
};
const BASE = `http://127.0.0.1:${OPT.port}`;

// ---------------------------------------------------------------------------
// deterministic pseudo-random
// ---------------------------------------------------------------------------
function mulberry32(a) {
  return function () {
    a |= 0; a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
function h01(...xs) {
  let a = OPT.seed * 2654435761;
  for (const x of xs) a = Math.imul(a ^ (x >>> 0), 2246822519) ^ Math.floor(x / 4294967296);
  return mulberry32(a)();
}
const pick = (arr, r) => arr[Math.floor(r * arr.length) % arr.length];
const range = (n, f) => Array.from({ length: n }, (_, k) => f(k));

const DAY = 86_400_000;
const NOW = Date.now();
const jstDay = ms => new Date(ms + 9 * 3600_000).toISOString().slice(0, 10);
const iso = ms => new Date(ms).toISOString();
const TODAY_MS = Date.UTC(...jstDay(NOW).split('-').map((v, k) => (k === 1 ? Number(v) - 1 : Number(v))));

// ---------------------------------------------------------------------------
// shape of the synthetic account
// ---------------------------------------------------------------------------
const OWNER_BASE = 80_000_000;
const DEAL_BASE = 9_000_000_000;
const COMPANY_BASE = 8_000_000_000;
const CONTACT_BASE = 7_000_000_000;
const LISTING_BASE = 30_000_000_000; // listing j -> LISTING_BASE + 2*j (gaps like real IDs)
const APP_BASE = 40_000_000_000;
const CALL_BASE = 5_000_000_000; // deal i: + i*8 + k
const NOTE_BASE = 5_100_000_000;
const EMAIL_BASE = 5_200_000_000;
const MEETING_BASE = 5_300_000_000;

const D = OPT.deals;
const L = OPT.listings;
const C = Math.max(1, Math.round(D / 2.5)); // one company per 2–3 deals
const PIPE_A = '21596025'; // リクロジ_納品管理
const PIPE_B = '743961896'; // 請負契約_納品管理
const STAGES = {
  [PIPE_A]: { active: ['52016155', '52016156', '52016157'], ended: ['66848546', '90598807', '52016159', '52016158', '1016664339'] },
  [PIPE_B]: { active: ['1080000001', '1080000002'], ended: ['1082007429'] },
};
const PREFS = ['東京都', '大阪府', '愛知県', '福岡県', '北海道', '宮城県', '広島県', '神奈川県', '埼玉県', '千葉県'];
const CITIES = ['中央区', '北区', '南区', '西区', '東区', '港区', '緑区', '青葉区'];
const KINDS = ['介護職', '看護師', '倉庫作業', '製造オペレーター', '警備員', '清掃スタッフ', 'ドライバー', '調理補助', '事務', '営業'];
const SALARY_KINDS = ['月給', '時給', '日給'];

const owners = range(OPT.owners + 5, n => ({
  id: String(OWNER_BASE + n),
  email: `lt-user${String(n).padStart(3, '0')}@f-a-c.co.jp`,
  firstName: `担当${n}`,
  lastName: '架空',
  userId: 1_000_000 + n,
  archived: n >= OPT.owners,
  teams: [{ id: String(500 + (n % 4)), name: `架空チーム${(n % 4) + 1}`, primary: true }],
  createdAt: '2024-01-01T00:00:00Z',
  updatedAt: '2026-01-01T00:00:00Z',
}));
const ownerName = n => `架空 担当${n}`;

// deals
const dealPipe = new Array(D), dealStage = new Array(D), dealConsultant = new Int32Array(D), dealStart = new Float64Array(D);
const dealListStart = new Int32Array(D), dealListCount = new Int32Array(D);
let nextListing = 0;
for (let i = 0; i < D; i++) {
  const p = h01(i, 1) < 0.8 ? PIPE_A : PIPE_B;
  const active = h01(i, 2) < 0.6;
  dealPipe[i] = p;
  dealStage[i] = pick(active ? STAGES[p].active : STAGES[p].ended, h01(i, 3));
  dealConsultant[i] = i % OPT.consultants;
  dealStart[i] = TODAY_MS - Math.floor(h01(i, 4) * 720) * DAY;
  // listings per deal: 25% none, otherwise 1..25 (mean ~13), so ~10 per deal overall; at most 40
  const n = h01(i, 5) < 0.25 ? 0 : 1 + Math.floor(h01(i, 6) * (h01(i, 7) < 0.05 ? 40 : 25));
  const take = Math.max(0, Math.min(n, L - nextListing));
  dealListStart[i] = nextListing;
  dealListCount[i] = take;
  nextListing += take;
}
const listingDeal = new Int32Array(L).fill(-1);
for (let i = 0; i < D; i++) for (let k = 0; k < dealListCount[i]; k++) listingDeal[dealListStart[i] + k] = i;
// applications per listing: 0..8 (mean ~1.5)
const appStart = new Int32Array(L + 1);
for (let j = 0; j < L; j++) {
  const linked = listingDeal[j] >= 0;
  const n = Math.min(8, Math.floor(-Math.log(1 - h01(j, 20) * 0.999) * (linked ? 1.5 : 0.6)));
  appStart[j + 1] = appStart[j] + n;
}
const A = appStart[L];
function appListing(k) { // binary search: listing index of application k
  let lo = 0, hi = L;
  while (lo < hi) { const m = (lo + hi) >> 1; if (appStart[m + 1] <= k) lo = m + 1; else hi = m; }
  return lo;
}
const companyOfDeal = i => Math.floor((i * C) / D);
const dealsOfCompany = c => { const out = []; for (let i = Math.floor((c * D) / C) - 1; i < D && i <= Math.ceil(((c + 1) * D) / C); i++) if (i >= 0 && companyOfDeal(i) === c) out.push(i); return out; };
const listingMedia = j => { const r = h01(j, 21); return r < 0.5 ? 'hrh' : r < 0.9 ? 'airwork' : r < 0.97 ? 'reclogi' : 'none'; };
const nCalls = i => Math.floor(h01(i, 30) * 6);
const nNotes = i => Math.floor(h01(i, 31) * 5);
const nEmails = i => Math.floor(h01(i, 32) * 3);
const nMeetings = i => Math.floor(h01(i, 33) * 3);

// ---------------------------------------------------------------------------
// id <-> index
// ---------------------------------------------------------------------------
function idx(type, id) {
  const n = Number(id);
  if (!Number.isFinite(n)) return null;
  const inR = (base, count, step = 1) => { const r = n - base; return r >= 0 && r % step === 0 && r / step < count ? r / step : null; };
  switch (type) {
    case 'deals': case '0-3': return inR(DEAL_BASE, D);
    case 'companies': case '0-2': return inR(COMPANY_BASE, C);
    case 'contacts': case '0-1': return inR(CONTACT_BASE, D);
    case '0-420': return inR(LISTING_BASE, L, 2);
    case '0-421': return inR(APP_BASE, A);
    case 'calls': { const r = n - CALL_BASE; return r >= 0 && r < D * 8 && r % 8 < nCalls(Math.floor(r / 8)) ? r : null; }
    case 'notes': { const r = n - NOTE_BASE; return r >= 0 && r < D * 8 && r % 8 < nNotes(Math.floor(r / 8)) ? r : null; }
    case 'emails': { const r = n - EMAIL_BASE; return r >= 0 && r < D * 4 && r % 4 < nEmails(Math.floor(r / 4)) ? r : null; }
    case 'meetings': { const r = n - MEETING_BASE; return r >= 0 && r < D * 4 && r % 4 < nMeetings(Math.floor(r / 4)) ? r : null; }
    default: return null;
  }
}
const idOf = (type, k) => String({ deals: DEAL_BASE + k, companies: COMPANY_BASE + k, contacts: CONTACT_BASE + k, '0-420': LISTING_BASE + 2 * k, '0-421': APP_BASE + k }[type]);
const COUNT = { deals: D, companies: C, contacts: D, '0-420': L, '0-421': A };
const canon = t => ({ '0-3': 'deals', '0-2': 'companies', '0-1': 'contacts', listing: '0-420', applications: '0-421' }[t] ?? t);

// ---------------------------------------------------------------------------
// property values
// ---------------------------------------------------------------------------
const BODY_LINES = [
  '仕事内容：利用者様の生活支援、記録業務、チームでの情報共有をお願いします。未経験の方も先輩が丁寧に教えます。',
  '応募資格：学歴不問。資格・経験があれば尚可。ブランクのある方も歓迎します。',
  '勤務時間：8:30〜17:30（休憩60分）。シフト制、残業は月10時間程度です。',
  '福利厚生：社会保険完備、交通費支給（上限あり）、制服貸与、資格取得支援制度あり。',
  'アピールポイント：駅から徒歩5分。働きやすい職場づくりに取り組んでおり、長く働く方が多い職場です。',
];
function hrhBody(j) {
  const salary = 180000 + Math.floor(h01(j, 40) * 120) * 1000;
  const lines = [
    `求人タイトル：架空の求人 ${j}`,
    `Indeed表示職種名：${pick(KINDS, h01(j, 41))}`,
    `給与形態：${pick(SALARY_KINDS, h01(j, 42))}`,
    `基本給与（最小）：${salary}`,
    `基本給与（最大）：${salary + 40000}`,
    `休日休暇：週休2日制（シフト制）、年間休日${100 + Math.floor(h01(j, 43) * 25)}日`,
    `勤務地：${pick(PREFS, h01(j, 44))}${pick(CITIES, h01(j, 45))}`,
  ];
  for (let k = 0; k < 6; k++) lines.push(`${BODY_LINES[(j + k) % BODY_LINES.length]}（${j}-${k}）`);
  return lines.join('\n');
}
function weeklyPerf(j, media) {
  const rows = [];
  const weeks = 8 + Math.floor(h01(j, 50) * 16);
  const lastMonday = TODAY_MS - ((new Date(TODAY_MS).getUTCDay() + 6) % 7) * DAY - 7 * DAY;
  for (let w = 0; w < weeks; w++) {
    const start = lastMonday - w * 7 * DAY;
    rows.push({ period_start: jstDay(start - 9 * 3600_000), period_end: jstDay(start + 6 * DAY - 9 * 3600_000), impressions: Math.floor(h01(j, w, 51) * 900), clicks: Math.floor(h01(j, w, 52) * 60), cost_yen: Math.floor(h01(j, w, 53) * 8000), applications: Math.floor(h01(j, w, 54) * 3) });
  }
  return JSON.stringify({ schema_version: 1, source: media === 'hrh' ? 'hrhacker' : 'airwork', job_id: listingProp(j, media === 'hrh' ? 'id_hrhakkaa' : 'id_airwork'), captured_at: iso(NOW), rows });
}
function listingProp(j, name) {
  const media = listingMedia(j);
  const ended = h01(j, 60) < 0.3;
  const started = TODAY_MS - Math.floor(h01(j, 61) * 400) * DAY;
  switch (name) {
    case 'hs_object_id': return idOf('0-420', j);
    case 'hs_name': return `架空の求人 ${j}（${pick(KINDS, h01(j, 41))}）`;
    case 'id_hrhakkaa': return media === 'hrh' ? String(1_000_000 + j) : null;
    case 'id_airwork': return media === 'airwork' ? String(2_000_000 + j) : null;
    case 'id_reclogi': return media === 'reclogi' ? String(3_000_000 + j) : null;
    case 'id_shop_hrhakkaa': return media === 'hrh' ? `shop${listingDeal[j] >= 0 ? companyOfDeal(listingDeal[j]) : 9999}` : null;
    case 'airwork_account_login_id': return media === 'airwork' ? `aw-account-${listingDeal[j] >= 0 ? companyOfDeal(listingDeal[j]) : 9999}` : null;
    case 'hrh_kyuujinhyou_honbun': return media === 'hrh' ? hrhBody(j) : null;
    case 'shigotonaiyou': return media !== 'hrh' && media !== 'none' ? BODY_LINES.slice(0, 4).join('\n') + `\n（架空の求人 ${j}）` : null;
    case 'zhizhong': return pick(KINDS, h01(j, 41));
    case 'todoufuken': return pick(PREFS, h01(j, 44));
    case 'shikuchouson': return pick(CITIES, h01(j, 45));
    case 'qinwude': return `${pick(PREFS, h01(j, 44))}${pick(CITIES, h01(j, 45))}1-2-3`;
    case 'kyuuyokeitai': return pick(SALARY_KINDS, h01(j, 42));
    case 'kinmujikan': return '8:30〜17:30';
    case 'kyuujitsu': return '週休2日制';
    case 'guyongxingtai': return h01(j, 62) < 0.6 ? '正社員' : 'パート・アルバイト';
    case 'fukurikousei': return '社会保険完備';
    case 'kyuujin_status': return ended ? '公開終了' : '公開中';
    case 'baitai_genjoukyou_hrhakkaa': return media === 'hrh' ? (ended ? '掲載終了' : '掲載中') : null;
    case 'baitai_genjoukyou_airwork': return media === 'airwork' ? (ended ? '掲載終了' : '掲載中') : null;
    case 'saishuu_csv_kenshutsu_bi': return jstDay(NOW - Math.floor(h01(j, 63) * 5) * DAY);
    case 'koukai_kaishi_nichiji': return iso(started);
    case 'koukai_shuuryou_nichiji': return iso(started + 90 * DAY);
    case 'keisaishuuryounichi': return ended ? jstDay(started + Math.floor(h01(j, 64) * 200) * DAY) : null;
    case 'indeed_weekly_perf': return media === 'hrh' && h01(j, 65) < 0.7 ? weeklyPerf(j, 'hrh') : null;
    case 'airwork_weekly_perf': return media === 'airwork' && h01(j, 65) < 0.6 ? weeklyPerf(j, 'airwork') : null;
    case 'hs_lastmodifieddate': return iso(h01(j, 66) < 0.07 ? NOW - Math.floor(h01(j, 67) * 7 * DAY) : NOW - (8 + Math.floor(h01(j, 67) * 300)) * DAY);
    case 'hs_createdate': case 'createdate': return iso(started - 3 * DAY);
    case 'jobgen_draft_status': return null;
    default: return null;
  }
}
function dealProp(i, name) {
  const start = dealStart[i];
  const active = STAGES[dealPipe[i]].active.includes(dealStage[i]);
  switch (name) {
    case 'hs_object_id': return idOf('deals', i);
    case 'dealname': return `架空の会社 ${companyOfDeal(i)} 採用支援 ${i}`;
    case 'pipeline': return dealPipe[i];
    case 'dealstage': return dealStage[i];
    case 'createdate': case 'hs_createdate': return iso(start - 10 * DAY);
    case 'hs_lastmodifieddate': return iso(NOW - Math.floor(h01(i, 70) * 30) * DAY);
    case 'consultant': return String(OWNER_BASE + dealConsultant[i]);
    case 'hubspot_owner_id': return String(OWNER_BASE + ((dealConsultant[i] + 7) % OPT.owners));
    case 'amount': return String(300000 + Math.floor(h01(i, 71) * 30) * 50000);
    case 'oubo': return String(Math.floor(h01(i, 72) * 60));
    case 'mensetu': return String(Math.floor(h01(i, 73) * 20));
    case 'syoudaku': return String(Math.floor(h01(i, 74) * 8));
    case 'saiyomokuhyou': return String(1 + Math.floor(h01(i, 75) * 10));
    case 'contract_period': return String(pick([3, 6, 12], h01(i, 76)));
    case 'contract_start_date': return jstDay(start);
    case 'contract_expiration_date': return jstDay(start + (180 + Math.floor(h01(i, 77) * 185)) * DAY);
    case 'actionyotei': return h01(i, 78) < 0.5 ? jstDay(NOW + Math.floor((h01(i, 79) - 0.3) * 30) * DAY) : null;
    case 'actionnaiyou': return h01(i, 78) < 0.5 ? pick(['mtg', 'call', 'mail', 'listing'], h01(i, 80)) : null;
    case 'number_of_sales': return String(1 + Math.floor(h01(i, 81) * 4));
    case 'contract_type': return h01(i, 82) < 0.3 ? '再契約' : '新規';
    case 'closedate': return jstDay(start);
    case 'teian': return h01(i, 83) < 0.3 ? `${jstDay(NOW - 20 * DAY)} 架空の提案メモ` : null;
    default:
      if (/^nps\d*$/.test(name)) return h01(i, 84, name.length) < 0.3 ? String(Math.floor(h01(i, 85, name.length) * 11)) : null;
      return null;
  }
}
const APP_SELECT = { oubodouki: ['給与', '勤務地', '仕事内容'], ouboriyuukategori_hiaringu: ['給与', '通勤', '人間関係'], ouboriyuukategori_baitaikisai: ['給与', '休日'] };
function appProp(k, name) {
  const j = appListing(k);
  const created = NOW - Math.floor(h01(k, 90) * 120) * DAY;
  switch (name) {
    case 'hs_object_id': return idOf('0-421', k);
    case 'yingmuri': return h01(k, 91) < 0.6 ? jstDay(created - Math.floor(h01(k, 92) * 2) * DAY) : null;
    case 'hs_createdate': case 'createdate': return iso(created);
    case 'hs_lastmodifieddate': return iso(created + DAY);
    case 'ouboshashimei': return `架空 応募者${k}`;
    case 'denwabangou': return `090-${String(k % 10000).padStart(4, '0')}-${String((k * 7) % 10000).padStart(4, '0')}`;
    case 'meeruadoresu': return `applicant${k}@example.invalid`;
    case 'seinengappi': return `19${70 + (k % 30)}-0${1 + (k % 9)}-1${k % 9}`;
    case 'hs_pipeline_stage': return 'appointmentscheduled';
    default:
      if (APP_SELECT[name]) return pick(APP_SELECT[name], h01(k, 93, name.length));
      if (/kibou|douki|riyuu|hiaringu|baitai/.test(name)) return h01(k, 94) < 0.4 ? '架空の応募理由（通勤しやすい）' : null;
      void j;
      return null;
  }
}
function companyProp(c, name) {
  switch (name) {
    case 'hs_object_id': return idOf('companies', c);
    case 'name': return `架空の会社 ${c}`;
    case 'domain': return `company${c}.example.invalid`;
    case 'website': return `https://company${c}.example.invalid`;
    case 'phone': return `03-0000-${String(c % 10000).padStart(4, '0')}`;
    case 'address': case 'city': case 'state': return pick(PREFS, h01(c, 100));
    case 'industry': return 'STAFFING_AND_RECRUITING';
    case 'createdate': return '2025-01-15T00:00:00.000Z';
    default: return null;
  }
}
function contactProp(i, name) {
  switch (name) {
    case 'hs_object_id': return idOf('contacts', i);
    case 'firstname': return '花子';
    case 'lastname': return `架空${i}`;
    case 'email': return `contact${i}@example.invalid`;
    case 'phone': return `090-1111-${String(i % 10000).padStart(4, '0')}`;
    case 'jobtitle': return '採用担当';
    default: return null;
  }
}
function engagementProp(type, n, name) {
  const ts = iso(NOW - Math.floor(h01(n, 110) * 90) * DAY);
  const v = {
    calls: { hs_timestamp: ts, hs_call_title: '架電', hs_call_body: '<p>架空の通話メモ</p>', hs_call_direction: 'OUTBOUND', hs_call_status: 'COMPLETED', hs_call_duration: String(Math.floor(h01(n, 111) * 300000)), hs_call_source: 'INTEGRATIONS_PLATFORM' },
    notes: { hs_timestamp: ts, hs_note_body: '<p>架空のメモ: 次回は求人の写真を差し替え</p>' },
    emails: { hs_timestamp: ts, hs_email_subject: '架空のご案内', hs_email_text: '資料をお送りします', hs_email_direction: 'EMAIL', hs_email_status: 'SENT' },
    meetings: { hs_timestamp: ts, hs_meeting_title: '架空の定例', hs_meeting_body: 'オンライン', hs_meeting_outcome: 'COMPLETED' },
  }[type] ?? {};
  if (name === 'hubspot_owner_id') return String(OWNER_BASE + Math.floor(h01(n, 112) * OPT.owners));
  return v[name] ?? null;
}
function propValue(type, k, name) {
  switch (type) {
    case '0-420': return listingProp(k, name);
    case '0-421': return appProp(k, name);
    case 'deals': return dealProp(k, name);
    case 'companies': return companyProp(k, name);
    case 'contacts': return contactProp(k, name);
    default: return engagementProp(type, k, name);
  }
}
const DEFAULT_PROPS = { '0-420': ['hs_name'], '0-421': ['yingmuri'], deals: ['dealname', 'pipeline', 'dealstage'], companies: ['name', 'domain'], contacts: ['firstname', 'lastname', 'email'] };
function recordJson(type, id, wanted, withHistory) {
  const k = idx(type, id);
  const props = {};
  const names = wanted && wanted.length ? wanted : (DEFAULT_PROPS[type] ?? ['hs_timestamp']);
  for (const n of names) props[n] = propValue(type, k, n);
  props.hs_object_id = String(id);
  const created = propValue(type, k, 'createdate') ?? '2026-01-15T00:00:00.000Z';
  const modified = propValue(type, k, 'hs_lastmodifieddate') ?? '2026-10-01T00:00:00.000Z';
  if (type !== '0-420' && type !== '0-421') { props.createdate ??= created; props.hs_lastmodifieddate ??= modified; }
  const rec = { id: String(id), properties: props, createdAt: created, updatedAt: modified, archived: false };
  if (withHistory && withHistory.length) {
    rec.propertiesWithHistory = {};
    for (const n of withHistory) {
      const cur = propValue(type, k, n);
      if (cur === null) { rec.propertiesWithHistory[n] = []; continue; }
      const versions = 1 + Math.floor(h01(k, 120, n.length) * 3);
      const hist = [];
      for (let v = 0; v < versions; v++) {
        hist.push({ value: v === 0 ? cur : `${cur}（以前の版 ${v}）`, timestamp: iso(NOW - (v * 40 + Math.floor(h01(k, 121, v) * 30)) * DAY), sourceType: 'CRM_UI', sourceId: 'userId:1' });
      }
      rec.propertiesWithHistory[n] = hist;
      props[n] = cur;
    }
  }
  return rec;
}

// ---------------------------------------------------------------------------
// associations
// ---------------------------------------------------------------------------
const t4 = (typeId, label = null) => ({ category: 'HUBSPOT_DEFINED', typeId, label });
/** [{id, types, v3}] */
function associationsOf(from, id, to) {
  from = canon(from); to = canon(to);
  const k = idx(from, id);
  if (k === null) return [];
  const listingsOfDeal = i => range(dealListCount[i], q => idOf('0-420', dealListStart[i] + q));
  if (from === 'deals') {
    switch (to) {
      case '0-420': return listingsOfDeal(k).map(x => ({ id: x, types: [t4(1000)], v3: 'deal_to_listing' }));
      case 'companies': return [{ id: idOf('companies', companyOfDeal(k)), types: [t4(5, 'Primary'), t4(341)], v3: ['deal_to_company', 'deal_to_company_unlabeled'] }];
      case 'contacts': return [{ id: idOf('contacts', k), types: [t4(3)], v3: 'deal_to_contact' }];
      case 'calls': return range(nCalls(k), q => ({ id: String(CALL_BASE + k * 8 + q), types: [t4(205)], v3: 'deal_to_call' }));
      case 'notes': return range(nNotes(k), q => ({ id: String(NOTE_BASE + k * 8 + q), types: [t4(213)], v3: 'deal_to_note' }));
      case 'emails': return range(nEmails(k), q => ({ id: String(EMAIL_BASE + k * 4 + q), types: [t4(209)], v3: 'deal_to_email' }));
      case 'meetings': return range(nMeetings(k), q => ({ id: String(MEETING_BASE + k * 4 + q), types: [t4(211)], v3: 'deal_to_meeting' }));
      default: return [];
    }
  }
  if (from === '0-420') {
    if (to === 'deals') return listingDeal[k] >= 0 ? [{ id: idOf('deals', listingDeal[k]), types: [t4(1001)], v3: 'listing_to_deal' }] : [];
    if (to === '0-421') return range(appStart[k + 1] - appStart[k], q => ({ id: idOf('0-421', appStart[k] + q), types: [t4(1002)], v3: 'listing_to_application' }));
    return [];
  }
  if (from === '0-421' && to === '0-420') return [{ id: idOf('0-420', appListing(k)), types: [t4(1003)], v3: 'application_to_listing' }];
  if (from === 'companies' && to === 'deals') return dealsOfCompany(k).map(i => ({ id: idOf('deals', i), types: [t4(6)], v3: 'company_to_deal' }));
  if (from === 'contacts') {
    if (to === 'deals') return [{ id: idOf('deals', k), types: [t4(4)], v3: 'contact_to_deal' }];
    if (to === 'companies') return [{ id: idOf('companies', companyOfDeal(k)), types: [t4(1, 'Primary'), t4(279)], v3: 'contact_to_company' }];
    if (to === 'calls') return range(nCalls(k), q => ({ id: String(CALL_BASE + k * 8 + q), types: [t4(193)], v3: 'contact_to_call' }));
    return [];
  }
  return [];
}

// ---------------------------------------------------------------------------
// properties / pipelines definitions
// ---------------------------------------------------------------------------
const DEAL_DEF_NAMES = [
  ['dealname', '取引名', 'string', 'text'], ['dealstage', '取引ステージ', 'enumeration', 'radio'], ['pipeline', 'パイプライン', 'enumeration', 'select'],
  ['hubspot_owner_id', '取引担当者', 'enumeration', 'select'], ['consultant', 'コンサル担当', 'enumeration', 'select'], ['amount', '金額', 'number', 'number'],
  ['oubo', '応募数', 'number', 'number'], ['mensetu', '面接数', 'number', 'number'], ['syoudaku', '承諾数', 'number', 'number'], ['saiyomokuhyou', '採用目標', 'number', 'number'],
  ['contract_period', '契約期間', 'number', 'number'], ['contract_start_date', '契約開始日', 'date', 'date'], ['contract_expiration_date', '契約満了日', 'date', 'date'],
  ['actionyotei', '次のアクション予定日', 'date', 'date'], ['number_of_sales', '売上回数', 'number', 'number'], ['contract_type', '契約種別', 'string', 'text'],
  ['teian', '提案メモ', 'string', 'textarea'], ['closedate', '完了予定日', 'date', 'date'],
  ...range(11, n => [n ? `nps${n + 1}` : 'nps', `NPS${n + 1}`, 'number', 'number']),
];
const ACTION_OPTIONS = [['mtg', 'MTG を入れる'], ['call', '電話する'], ['mail', 'メールする'], ['listing', '求人を直す']];
function def(name, label, type, fieldType, groupName, options = []) {
  return {
    name, label, type, fieldType, groupName, description: '', displayOrder: 0, hidden: false, archived: false, calculated: false,
    externalOptions: false, hasUniqueValue: false, formField: true, dataSensitivity: 'non_sensitive',
    modificationMetadata: { archivable: true, readOnlyDefinition: false, readOnlyValue: false },
    options: options.map(([value, lab], k) => ({ label: lab ?? value, value, displayOrder: k, hidden: false })),
    createdAt: '2024-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z',
  };
}
function propertyDefs(object) {
  switch (canon(object)) {
    case 'deals': return [
      ...DEAL_DEF_NAMES.map(([n, l, t, f]) => def(n, l, t, f, 'dealinformation')),
      def('actionnaiyou', '次のアクション内容', 'enumeration', 'select', 'dealinformation', ACTION_OPTIONS),
    ];
    case 'contacts': return ['firstname', 'lastname', 'email', 'phone', 'jobtitle'].map(n => def(n, n, 'string', 'text', 'contactinformation'));
    case 'companies': return ['name', 'domain', 'phone', 'website', 'address', 'city', 'state'].map(n => def(n, n, 'string', 'text', 'companyinformation'));
    case '0-421': return [
      def('yingmuri', '応募日', 'date', 'date', 'application'),
      ...Object.entries(APP_SELECT).map(([n, opts]) => def(n, n, 'enumeration', 'checkbox', 'application', opts.map(o => [o]))),
      ...['kinmujoukennoyuusenjuni', 'kinmujoukennoyuusenjuni2', 'kinmujoukennoyuusenjuni3', 'ouboriyuu_baitaikisai', 'ouboriyuu_hiaringu', 'honnin_kibou_kinyuuran']
        .map(n => def(n, n, 'enumeration', 'checkbox', 'application', [['給与'], ['休日'], ['通勤']])),
    ];
    case '0-420': return ['hs_name', 'kyuujin_status', 'id_hrhakkaa', 'id_airwork'].map(n => def(n, n, 'string', 'text', 'listing'));
    default: return [];
  }
}
function groupsResponse(object) {
  const names = [...new Set(propertyDefs(object).map(d => d.groupName))];
  return { results: names.map((name, k) => ({ name, label: `${name} グループ`, displayOrder: k, archived: false })) };
}
function pipelinesResponse(object) {
  if (canon(object) === '0-421') {
    return { results: [{ id: 'app-pipeline', label: '応募', displayOrder: 0, archived: false, stages: [{ id: 'appointmentscheduled', label: '新規', displayOrder: 0, archived: false, metadata: {} }] }] };
  }
  const results = [PIPE_A, PIPE_B].map((p, k) => ({
    id: p, label: p === PIPE_A ? 'リクロジ_納品管理' : '請負契約_納品管理', displayOrder: k, archived: false,
    stages: [...STAGES[p].active, ...STAGES[p].ended].map((s, j) => ({ id: s, label: `ステージ ${s}`, displayOrder: j, archived: false, metadata: { probability: '0.5' } })),
  }));
  try {
    const q = JSON.parse(fs.readFileSync(path.join(ROOT, 'frontend/src/generated/call_queue_pipelines.json'), 'utf8'));
    for (const p of q.pipelines) results.push({ id: p.id, label: p.fallback_name, displayOrder: 10 + results.length, archived: false, stages: p.stages.map((s, j) => ({ id: s.id, label: `ステージ ${s.id}`, displayOrder: j, archived: false, metadata: {} })) });
  } catch { /* optional */ }
  return { results };
}

// ---------------------------------------------------------------------------
// search
// ---------------------------------------------------------------------------
function numeric(v) {
  if (v === null || v === undefined || v === '') return null;
  if (/^\d{4}-\d{2}-\d{2}/.test(v)) { const t = Date.parse(v.length === 10 ? `${v}T00:00:00Z` : v); if (!Number.isNaN(t)) return t; }
  const n = Number(v);
  return Number.isNaN(n) ? null : n;
}
function matchFilter(type, k, f) {
  const v = f.propertyName === 'hs_object_id' ? idOf(type, k) : propValue(type, k, f.propertyName);
  const has = v !== null && v !== undefined && v !== '';
  switch (f.operator) {
    case 'HAS_PROPERTY': return has;
    case 'NOT_HAS_PROPERTY': return !has;
    case 'EQ': return has && String(v) === String(f.value);
    case 'NEQ': return !has || String(v) !== String(f.value);
    case 'IN': return has && (f.values ?? []).map(String).includes(String(v));
    case 'NOT_IN': return !has || !(f.values ?? []).map(String).includes(String(v));
    case 'GT': case 'GTE': case 'LT': case 'LTE': {
      const a = numeric(String(v)); const b = numeric(String(f.value));
      if (a === null || b === null) return false;
      return f.operator === 'GT' ? a > b : f.operator === 'GTE' ? a >= b : f.operator === 'LT' ? a < b : a <= b;
    }
    case 'BETWEEN': { const a = numeric(String(v)); return a !== null && a >= numeric(String(f.value)) && a <= numeric(String(f.highValue)); }
    case 'CONTAINS_TOKEN': return has && String(v).toLowerCase().includes(String(f.value).replace(/\*/g, '').toLowerCase());
    default: return false;
  }
}
function runSearch(type, body) {
  type = canon(type);
  const limit = Math.min(Number(body.limit ?? 10), 200);
  const after = Number(body.after ?? 0);
  if (after + limit > 10_000) return { status: 400, json: { status: 'error', message: 'paging beyond 10000', category: 'VALIDATION_ERROR' } };
  const n = COUNT[type] ?? 0;
  const groups = body.filterGroups ?? [];
  const q = typeof body.query === 'string' ? body.query.toLowerCase() : null;
  const nameProp = { '0-420': 'hs_name', deals: 'dealname', companies: 'name', '0-421': 'ouboshashimei', contacts: 'lastname' }[type];
  let rows = [];
  for (let k = 0; k < n; k++) {
    if (groups.length && !groups.some(g => (g.filters ?? []).every(f => matchFilter(type, k, f)))) continue;
    if (q && !String(propValue(type, k, nameProp) ?? '').toLowerCase().includes(q)) continue;
    rows.push(k);
  }
  const s = (body.sorts ?? [])[0];
  if (s) {
    const name = typeof s === 'string' ? s : s.propertyName;
    const desc = typeof s === 'object' && s.direction === 'DESCENDING';
    const key = k => (name === 'hs_object_id' ? Number(idOf(type, k)) : numeric(propValue(type, k, name)));
    const keys = new Map(rows.map(k => [k, key(k)]));
    rows.sort((a, b) => {
      const x = keys.get(a), y = keys.get(b);
      if (x === null && y === null) return a - b;
      if (x === null) return 1;
      if (y === null) return -1;
      return (desc ? y - x : x - y) || a - b;
    });
  }
  const page = rows.slice(after, after + limit);
  const json = { total: rows.length, results: page.map(k => recordJson(type, idOf(type, k), body.properties ?? [])) };
  if (after + limit < rows.length) json.paging = { next: { after: String(after + limit), link: '' } };
  return { status: 200, json };
}

// ---------------------------------------------------------------------------
// Google Sheets (CS_*)
// ---------------------------------------------------------------------------
const SHEETS = new Map(); // name -> JSON body string (generated once)
function makeSheets() {
  const houjin = c => `9${String(100_000_000_000 + c).padStart(12, '0')}`;
  const nowIso = iso(NOW);
  const deal = [['deal_id', 'dealname', 'dealstage', 'dealstage_label', 'contract_kind', 'contract_expiration_date', 'contract_start_date', 'kyoten_key', 'kyoten_name', 'houjin_resolved', 'houjin_source', 'renewal_no', 'is_active', 'right_censored', 'oubo', 'mensetu', 'syoudaku', 'saiyomokuhyou', 'keisaisu', 'amount', 'contract_period', 'consultant', 'hubspot_owner_id', 'company_id']];
  for (let i = 0; i < D; i++) {
    const active = STAGES[dealPipe[i]].active.includes(dealStage[i]);
    deal.push([idOf('deals', i), dealProp(i, 'dealname'), dealStage[i], `ステージ ${dealStage[i]}`, h01(i, 130) < 0.05 ? '求人追加' : '本契約',
      dealProp(i, 'contract_expiration_date'), dealProp(i, 'contract_start_date'), `kyoten-${companyOfDeal(i)}-${i % 2}`, `架空の拠点 ${companyOfDeal(i)}-${i % 2}`,
      houjin(companyOfDeal(i)), 'hubspot', String(i % 4), active ? 'TRUE' : 'FALSE', 'FALSE', dealProp(i, 'oubo'), dealProp(i, 'mensetu'), dealProp(i, 'syoudaku'),
      dealProp(i, 'saiyomokuhyou'), String(dealListCount[i]), dealProp(i, 'amount'), dealProp(i, 'contract_period'), ownerName(dealConsultant[i]), dealProp(i, 'hubspot_owner_id'), idOf('companies', companyOfDeal(i))]);
  }
  const customer = [['houjin', 'name', 'focus_flags']];
  for (let c = 0; c < C; c++) customer.push([houjin(c), `架空の会社 ${c}`, h01(c, 131) < 0.1 ? 'A' : '']);
  const call = [['call_id', 'deal_id', 'ts', 'duration_sec', 'has_transcript', 'owner']];
  for (let r = 0; r < 20000; r++) { const i = Math.floor(h01(r, 132) * D); call.push([String(60_000_000 + r), idOf('deals', i), iso(NOW - Math.floor(h01(r, 133) * 300 * DAY)), String(Math.floor(h01(r, 134) * 900)), h01(r, 135) < 0.5 ? 'TRUE' : 'FALSE', ownerName(dealConsultant[i])]); }
  const mtg = [['deal_id', '開催日', '録画', '録画UUID', 'ホスト氏名', 'リスク判定', '前向きシグナル', 'やること', '要約']];
  for (let r = 0; r < 6000; r++) { const i = Math.floor(h01(r, 140) * D); mtg.push([idOf('deals', i), jstDay(NOW - Math.floor(h01(r, 141) * 300) * DAY), 'TRUE', `uuid-${r}`, ownerName(dealConsultant[i]), h01(r, 142) < 0.2 ? '注意' : '', h01(r, 143) < 0.3 ? '採用が進んだ' : '', '求人の写真を差し替える', '架空の打ち合わせの要約。応募の状況と次の打ち手を話した。']); }
  const history = [['deal_id', 'prop', 'v', 'ts', 'month']];
  for (let r = 0; r < 20000; r++) { const i = Math.floor(h01(r, 150) * D); const t = NOW - Math.floor(h01(r, 151) * 360) * DAY; history.push([idOf('deals', i), pick(['nps', 'nps2', 'oubo', 'syoudaku', 'dealstage', 'shigotonaiyou'], h01(r, 152)), String(Math.floor(h01(r, 153) * 10)), iso(t), jstDay(t).slice(0, 7)]); }
  const mailMtg = [['deal_id', 'date', 'kind', 'certainty']];
  for (let r = 0; r < 3000; r++) mailMtg.push([idOf('deals', Math.floor(h01(r, 160) * D)), jstDay(NOW - Math.floor(h01(r, 161) * 300) * DAY), '実施', '高']);
  const handover = [['deal_id', 'date', 'from', 'to', 'to_retired', 'reflected', 'record_gap_days']];
  for (let r = 0; r < 300; r++) handover.push([idOf('deals', Math.floor(h01(r, 170) * D)), jstDay(NOW - Math.floor(h01(r, 171) * 300) * DAY), ownerName(r % 40), ownerName((r + 3) % 40), 'FALSE', 'TRUE', '0']);
  const ownerHist = [['deal_id', 'date', 'owner', 'retired']];
  for (let i = 0; i < D; i++) ownerHist.push([idOf('deals', i), jstDay(dealStart[i]), ownerName(dealConsultant[i]), 'FALSE']);
  const meta = [['key', 'value'], ['generated_at', nowIso], ['source', 'loadtest-fake']];
  const mailHist = [['deal_id', '送信日時（JST）', 'kind', 'subject', 'certainty', 'date']];
  for (let r = 0; r < 6000; r++) { const t = NOW - Math.floor(h01(r, 180) * 300) * DAY; mailHist.push([idOf('deals', Math.floor(h01(r, 181) * D)), `${jstDay(t)} 10:00:00`, h01(r, 182) < 0.5 ? '送信' : '受信', '架空の件名', '高', jstDay(t)]); }
  const zoom = [['deal_id', 'date', 'kind', 'start_jst', 'end_jst', 'period']];
  for (let r = 0; r < 4000; r++) { const day = jstDay(NOW - Math.floor(h01(r, 190) * 300) * DAY); zoom.push([idOf('deals', Math.floor(h01(r, 191) * D)), day, '実施', `${day} 10:00`, `${day} 10:45`, '契約期間内']); }
  const pending = [['録画UUID', '候補の取引', '開催日', 'ホスト氏名']];
  for (let r = 0; r < 50; r++) pending.push([`pending-${r}`, idOf('deals', r), jstDay(NOW - r * DAY), ownerName(r % 40)]);
  const summary = [['call_id', 'deal_id', 'ts', 'duration_sec', 'summary', 'next_action', 'concern', 'n_utterances', 'model', 'generated_at', 'source']];
  for (let r = 0; r < 8000; r++) summary.push([String(60_000_000 + r), call[r + 1][1], call[r + 1][2], call[r + 1][3], '架空の通話の要約。応募の状況を確認した。', '来週に MTG', '', '40', 'fake', nowIso, 'loadtest']);
  const add = (name, rows) => SHEETS.set(name, JSON.stringify({ range: `'${name}'!A1:Z${rows.length}`, majorDimension: 'ROWS', values: rows }));
  add('CS_取引', deal); add('CS_顧客', customer); add('CS_通話明細', call); add('CS_MTG', mtg); add('CS_プロパティ履歴', history);
  add('CS_MTG実施日_メール由来', mailMtg); add('CS_担当交代', handover); add('CS_担当履歴', ownerHist); add('CS_メタ', meta);
  add('CS_メール履歴', mailHist); add('CS_MTG実施日_Zoom由来', zoom); add('CS_MTG結び付け待ち', pending); add('CS_通話要約', summary);
}
makeSheets();

// ---------------------------------------------------------------------------
// rate limiting + stats
// ---------------------------------------------------------------------------
let t0 = Date.now();
const generalHits = [];
const searchHits = [];
function prune(arr, now, windowMs) { while (arr.length && arr[0] <= now - windowMs) arr.shift(); }
function countSince(arr, since) { let lo = 0, hi = arr.length; while (lo < hi) { const m = (lo + hi) >> 1; if (arr[m] > since) hi = m; else lo = m + 1; } return arr.length - lo; }
const stats = newStats();
function newStats() { return { byType: {}, perSec: [], inFlight: 0, peakInFlight: 0, policy429: {}, bytesOut: 0 }; }
function bump(type, outcome) {
  const sec = Math.floor((Date.now() - t0) / 1000);
  while (stats.perSec.length <= sec) stats.perSec.push({});
  const b = stats.perSec[sec];
  const key = `${type}|${outcome}`;
  b[key] = (b[key] ?? 0) + 1;
  const t = (stats.byType[type] ??= { ok: 0, r429: 0, other: 0 });
  if (outcome === '429') t.r429++; else if (outcome === 'ok') t.ok++; else t.other++;
}
function admit(isSearch) {
  const now = Date.now();
  prune(generalHits, now, 10_000);
  prune(searchHits, now, 1_000);
  if (isSearch) {
    if (searchHits.length >= OPT.searchPerSec) return { retryAfterS: Math.max(1, Math.ceil((searchHits[0] + 1000 - now) / 1000)), policy: 'SEARCH_SECONDLY' };
    searchHits.push(now);
    return null;
  }
  if (generalHits.length >= OPT.limit10s) return { retryAfterS: Math.max(1, Math.ceil((generalHits[0] + 10_000 - now) / 1000)), policy: 'TEN_SECONDLY_ROLLING' };
  if (countSince(generalHits, now - 1000) >= OPT.limit1s) return { retryAfterS: 1, policy: 'SECONDLY' };
  generalHits.push(now);
  return null;
}
function rateHeaders() {
  const now = Date.now();
  prune(generalHits, now, 10_000);
  return {
    'x-hubspot-ratelimit-max': String(OPT.limit10s),
    'x-hubspot-ratelimit-remaining': String(Math.max(0, OPT.limit10s - generalHits.length)),
    'x-hubspot-ratelimit-interval-milliseconds': '10000',
    'x-hubspot-ratelimit-secondly': String(OPT.limit1s),
    'x-hubspot-ratelimit-secondly-remaining': String(Math.max(0, OPT.limit1s - countSince(generalHits, now - 1000))),
    'x-hubspot-ratelimit-daily': '1000000',
    'x-hubspot-ratelimit-daily-remaining': '900000',
  };
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------
const sleep = ms => new Promise(r => setTimeout(r, ms));
const latency = (base = OPT.latencyMs) => Math.max(0, base + (Math.random() * 2 - 1) * OPT.jitterMs);
function send(res, status, body, headers = {}) {
  const b = Buffer.from(typeof body === 'string' ? body : JSON.stringify(body));
  stats.bytesOut += b.length;
  res.writeHead(status, { 'content-type': 'application/json;charset=utf-8', 'content-length': b.length, ...headers });
  res.end(b);
}
function readBody(req) {
  return new Promise(resolve => { const chunks = []; req.on('data', c => chunks.push(c)); req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8'))); });
}
const notFound = () => ({ status: 404, json: { status: 'error', message: 'Object not found', category: 'OBJECT_NOT_FOUND' } });

function batchAssociations(from, to, inputs) {
  const results = [], errors = [];
  for (const x of inputs) {
    const id = String(x.id);
    const list = associationsOf(from, id, to);
    if (!list.length) {
      errors.push({ status: 'error', category: 'OBJECT_NOT_FOUND', subCategory: 'crm.associations.NO_ASSOCIATIONS_FOUND', message: `No ${to} is associated with ${from} ${id}.`, context: { fromObjectId: [id], fromObjectType: [from], toObjectType: [to] } });
      continue;
    }
    results.push({ from: { id }, to: list.map(a => ({ toObjectId: Number(a.id), associationTypes: a.types })) });
  }
  const json = { status: 'COMPLETE', results, startedAt: iso(Date.now()), completedAt: iso(Date.now()) };
  if (errors.length) { json.numErrors = errors.length; json.errors = errors; }
  return { status: errors.length ? 207 : 200, json };
}

function route(method, url, body) {
  const p = url.pathname;
  let m;
  if (method === 'POST' && p === '/oauth/v2/private-apps/get/access-token-info') {
    return { type: 'token_info', run: () => ({ status: 200, json: { hubId: 12345678, appId: 1, scopes: ['crm.objects.deals.read', 'crm.objects.contacts.read', 'crm.objects.companies.read', 'crm.objects.owners.read', 'crm.schemas.deals.read'], userId: 1, tokenType: 'APP' } }) };
  }
  if (method === 'POST' && (m = p.match(/^\/crm\/v3\/objects\/([\w-]+)\/search$/))) {
    return { type: `search:${canon(m[1])}`, isSearch: true, run: () => runSearch(m[1], JSON.parse(body || '{}')) };
  }
  if (method === 'POST' && (m = p.match(/^\/crm\/v3\/objects\/([\w-]+)\/batch\/read$/))) {
    const object = canon(m[1]);
    return {
      type: `batch_read:${object}`, run: () => {
        const b = JSON.parse(body || '{}');
        const ids = (b.inputs ?? []).map(x => String(x.id));
        if (ids.length > 100) return { status: 400, json: { status: 'error', message: 'too many inputs', category: 'VALIDATION_ERROR' } };
        const found = ids.filter(id => idx(object, id) !== null);
        const missing = ids.filter(id => idx(object, id) === null);
        const json = { status: 'COMPLETE', results: found.map(id => recordJson(object, id, b.properties, b.propertiesWithHistory)), startedAt: iso(Date.now()), completedAt: iso(Date.now()) };
        if (missing.length) { json.numErrors = 1; json.errors = [{ status: 'error', category: 'OBJECT_NOT_FOUND', message: 'not found', context: { ids: missing } }]; }
        return { status: missing.length ? 207 : 200, json };
      },
    };
  }
  if (method === 'POST' && (m = p.match(/^\/crm\/v4\/associations\/([\w-]+)\/([\w-]+)\/batch\/read$/))) {
    const [, from, to] = m;
    return { type: `assoc_batch:${canon(from)}->${canon(to)}`, run: () => batchAssociations(canon(from), canon(to), JSON.parse(body || '{}').inputs ?? []) };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v4\/associations\/([\w-]+)\/([\w-]+)\/labels$/))) {
    const [, from, to] = m;
    const labels = canon(from) === 'deals' && canon(to) === 'companies'
      ? [{ category: 'HUBSPOT_DEFINED', typeId: 5, label: 'Primary' }, { category: 'HUBSPOT_DEFINED', typeId: 341, label: null }]
      : [{ category: 'HUBSPOT_DEFINED', typeId: 3, label: null }];
    return { type: 'assoc_labels', run: () => ({ status: 200, json: { results: labels } }) };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v4\/objects\/([\w-]+)\/(\d+)\/associations\/([\w-]+)$/))) {
    const [, from, id, to] = m;
    return {
      type: `assoc_list:${canon(from)}->${canon(to)}`, run: () => {
        const all = associationsOf(from, id, to);
        const limit = Math.min(Number(url.searchParams.get('limit') ?? 500), 500);
        const after = Number(url.searchParams.get('after') ?? 0);
        const json = { results: all.slice(after, after + limit).map(a => ({ toObjectId: Number(a.id), associationTypes: a.types })) };
        if (after + limit < all.length) json.paging = { next: { after: String(after + limit), link: '' } };
        return { status: 200, json };
      },
    };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v3\/objects\/([\w-]+)\/(\d+)$/))) {
    const [, object0, id] = m;
    const object = canon(object0);
    const assocTypes = (url.searchParams.get('associations') ?? '').split(',').filter(Boolean);
    return {
      type: assocTypes.length ? `object_get+assoc:${object}` : `object_get:${object}`, run: () => {
        if (idx(object, id) === null) return notFound();
        const wanted = url.searchParams.getAll('properties').flatMap(v => v.split(',')).filter(Boolean);
        const hist = url.searchParams.getAll('propertiesWithHistory').flatMap(v => v.split(',')).filter(Boolean);
        const rec = recordJson(object, id, wanted, hist);
        if (assocTypes.length) {
          rec.associations = {};
          for (const t of assocTypes) {
            const list = associationsOf(object, id, t);
            if (!list.length) continue;
            rec.associations[t] = { results: list.flatMap(a => (Array.isArray(a.v3) ? a.v3 : [a.v3]).map(v3 => ({ id: String(a.id), type: v3 }))) };
          }
        }
        return { status: 200, json: rec };
      },
    };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v3\/objects\/([\w-]+)$/))) {
    const object = canon(m[1]);
    return {
      type: `list:${object}`, run: () => {
        const n = COUNT[object] ?? 0;
        const limit = Math.min(Number(url.searchParams.get('limit') ?? 10), 100);
        const after = Number(url.searchParams.get('after') ?? 0); // inclusive: IDs >= after
        const wanted = url.searchParams.getAll('properties').flatMap(v => v.split(',')).filter(Boolean);
        let k = 0;
        if (object === '0-420') k = Math.max(0, Math.ceil((after - LISTING_BASE) / 2));
        else if (after) { const base = Number(idOf(object, 0)); k = Math.max(0, after - base); }
        const ks = [];
        for (; k < n && ks.length < limit; k++) ks.push(k);
        const json = { results: ks.map(q => recordJson(object, idOf(object, q), wanted)) };
        if (k < n && ks.length) json.paging = { next: { after: String(Number(idOf(object, ks[ks.length - 1])) + 1), link: '' } };
        return { status: 200, json };
      },
    };
  }
  if (method === 'GET' && p === '/crm/v3/owners') {
    const email = url.searchParams.get('email');
    if (email) return { type: 'owners_by_email', run: () => ({ status: 200, json: { results: owners.filter(o => o.email.toLowerCase() === email.toLowerCase()) } }) };
    return {
      type: 'owners_page', run: () => {
        const archived = url.searchParams.get('archived') === 'true';
        const list = owners.filter(o => o.archived === archived);
        const limit = Number(url.searchParams.get('limit') ?? 100);
        const after = Number(url.searchParams.get('after') ?? 0);
        const json = { results: list.slice(after, after + limit) };
        if (after + limit < list.length) json.paging = { next: { after: String(after + limit) } };
        return { status: 200, json };
      },
    };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v3\/pipelines\/([\w-]+)$/))) return { type: `pipelines:${canon(m[1])}`, run: () => ({ status: 200, json: pipelinesResponse(m[1]) }) };
  if (method === 'GET' && (m = p.match(/^\/crm\/v3\/properties\/([\w-]+)\/groups$/))) return { type: `property_groups:${canon(m[1])}`, run: () => ({ status: 200, json: groupsResponse(m[1]) }) };
  if (method === 'POST' && (m = p.match(/^\/crm\/v3\/properties\/([\w-]+)\/batch\/read$/))) {
    return {
      type: `properties_batch:${canon(m[1])}`, run: () => {
        const names = (JSON.parse(body || '{}').inputs ?? []).map(x => x.name);
        const defs = propertyDefs(m[1]);
        return { status: 200, json: { status: 'COMPLETE', results: names.map(n => defs.find(d => d.name === n) ?? def(n, n, 'enumeration', 'checkbox', 'misc', [['給与'], ['休日']])) } };
      },
    };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v3\/properties\/([\w-]+)\/([\w-]+)$/))) {
    return { type: `property:${canon(m[1])}`, run: () => { const d = propertyDefs(m[1]).find(x => x.name === m[2]); return d ? { status: 200, json: d } : notFound(); } };
  }
  if (method === 'GET' && (m = p.match(/^\/crm\/v3\/properties\/([\w-]+)$/))) return { type: `properties:${canon(m[1])}`, run: () => ({ status: 200, json: { results: propertyDefs(m[1]) } }) };
  return null;
}

// --- fake Google OIDC (/oidc/*), same as fake_hubspot.mjs ---
const OIDC_ISSUER = `${BASE}/oidc`;
const OIDC_KEY = fs.readFileSync(path.join(ROOT, 'tests/fixtures/oidc/test_key_1.pem'), 'utf8');
const OIDC_JWKS = fs.readFileSync(path.join(ROOT, 'tests/fixtures/oidc/jwks.json'), 'utf8');
const oidcCodes = new Map();
const b64u = b => Buffer.from(b).toString('base64url');
function signIdToken(claims) {
  const head = b64u(JSON.stringify({ alg: 'RS256', typ: 'JWT', kid: 'test-key-1' }));
  const payload = b64u(JSON.stringify(claims));
  const sig = crypto.createSign('RSA-SHA256').update(`${head}.${payload}`).sign(OIDC_KEY).toString('base64url');
  return `${head}.${payload}.${sig}`;
}
async function handleOidc(req, res, url) {
  const p = url.pathname.slice('/oidc'.length);
  if (p === '/.well-known/openid-configuration') return send(res, 200, { issuer: OIDC_ISSUER, authorization_endpoint: `${OIDC_ISSUER}/authorize`, token_endpoint: `${OIDC_ISSUER}/token`, jwks_uri: `${OIDC_ISSUER}/jwks` });
  if (p === '/jwks') return send(res, 200, JSON.parse(OIDC_JWKS));
  if (p === '/authorize') {
    const q = url.searchParams;
    const email = (q.get('login_hint') || 'taro@f-a-c.co.jp').toLowerCase();
    const code = crypto.randomBytes(16).toString('base64url');
    oidcCodes.set(code, { email, nonce: q.get('nonce'), clientId: q.get('client_id') });
    const ru = new URL(q.get('redirect_uri'));
    ru.searchParams.set('code', code);
    ru.searchParams.set('state', q.get('state'));
    res.writeHead(302, { location: ru.toString() });
    return res.end();
  }
  if (p === '/token' && req.method === 'POST') {
    const form = new URLSearchParams(await readBody(req));
    const c = oidcCodes.get(form.get('code'));
    oidcCodes.delete(form.get('code'));
    if (!c) return send(res, 400, { error: 'invalid_grant' });
    const now = Math.floor(Date.now() / 1000);
    const id_token = signIdToken({ iss: OIDC_ISSUER, aud: c.clientId || form.get('client_id'), sub: crypto.createHash('sha256').update(c.email).digest('hex').slice(0, 20), email: c.email, email_verified: true, hd: 'f-a-c.co.jp', nonce: c.nonce, iat: now, exp: now + 3600 });
    return send(res, 200, { access_token: 'x', token_type: 'Bearer', expires_in: 3600, id_token });
  }
  return send(res, 404, { error: 'not found' });
}

async function handleSheets(req, res, url) {
  // /v4/spreadsheets/{id}/values/{range}
  const m = url.pathname.match(/^\/v4\/spreadsheets\/([^/]+)\/values\/(.+)$/);
  if (!m || req.method !== 'GET') { bump('sheets:unknown', 'other'); return send(res, 404, { error: { code: 404, message: 'not found (fake)' } }); }
  if (!/^Bearer \S+/.test(req.headers.authorization ?? '')) { bump('sheets:unauthenticated', 'other'); return send(res, 401, { error: { code: 401, message: 'unauthenticated' } }); }
  const range = decodeURIComponent(m[2]);
  const name = range.replace(/^'(.*)'$/, '$1').replace(/''/g, "'");
  stats.inFlight++;
  stats.peakInFlight = Math.max(stats.peakInFlight, stats.inFlight);
  try {
    const body = SHEETS.get(name);
    await sleep(latency(OPT.sheetsLatencyMs) + (body ? body.length / 20_000 : 0)); // ~20 MB/s transfer
    if (!body) { bump('sheets:(missing sheet)', 'other'); return send(res, 400, { error: { code: 400, message: `Unable to parse range: ${range}`, status: 'INVALID_ARGUMENT' } }); }
    bump(`sheets:${name}`, 'ok');
    stats.bytesOut += body.length;
    res.writeHead(200, { 'content-type': 'application/json; charset=UTF-8', 'content-length': Buffer.byteLength(body) });
    return res.end(body);
  } finally { stats.inFlight--; }
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, BASE);
  try {
    if (url.pathname.startsWith('/oidc/')) return await handleOidc(req, res, url);
    if (url.pathname.startsWith('/v4/spreadsheets/')) return await handleSheets(req, res, url);
    if (url.pathname === '/token' && req.method === 'POST') { // service-account JWT grant (any assertion accepted)
      await readBody(req);
      bump('google_sa_token', 'ok');
      return send(res, 200, { access_token: `fake-sheets-token-${crypto.randomBytes(6).toString('hex')}`, token_type: 'Bearer', expires_in: 3600 });
    }
    if (url.pathname === '/_health') return send(res, 200, { ok: true });
    if (url.pathname === '/_shape') {
      const linked = Array.from(dealListCount).filter(n => n > 0).length;
      return send(res, 200, { listings: L, deals: D, companies: C, applications: A, owners: OPT.owners, deals_with_listings: linked, listings_linked: nextListing, sheets: Object.fromEntries([...SHEETS].map(([k, v]) => [k, { bytes: v.length, rows: JSON.parse(v).values.length - 1 }])) });
    }
    if (url.pathname === '/_reset') { t0 = Date.now(); Object.assign(stats, newStats()); return send(res, 200, { ok: true }); }
    if (url.pathname === '/_stats') return send(res, 200, { t0, now: Date.now(), options: OPT, ...stats });
    const body = req.method !== 'GET' ? await readBody(req) : '';
    if (!/^Bearer \S+/.test(req.headers.authorization ?? '')) {
      bump('unauthenticated', 'other');
      return send(res, 401, { status: 'error', message: 'Authentication credentials not found.', category: 'INVALID_AUTHENTICATION' });
    }
    const r = route(req.method, url, body);
    if (!r) {
      bump(`unknown:${req.method} ${url.pathname.replace(/\d{4,}/g, ':id')}`, 'other');
      return send(res, 404, { status: 'error', message: 'unknown endpoint (fake)', category: 'OBJECT_NOT_FOUND' });
    }
    stats.inFlight++;
    stats.peakInFlight = Math.max(stats.peakInFlight, stats.inFlight);
    try {
      const rejected = admit(Boolean(r.isSearch));
      if (rejected) {
        bump(r.type, '429');
        stats.policy429[rejected.policy] = (stats.policy429[rejected.policy] ?? 0) + 1;
        await sleep(OPT.rateLimitedLatencyMs);
        return send(res, 429, { status: 'error', message: `You have reached your ${rejected.policy === 'SECONDLY' ? 'secondly' : 'ten secondly rolling'} limit.`, errorType: 'RATE_LIMIT', correlationId: crypto.randomUUID(), policyName: rejected.policy }, { 'retry-after': String(rejected.retryAfterS), ...(r.isSearch ? {} : rateHeaders()) });
      }
      const out = r.run();
      await sleep(latency());
      bump(r.type, out.status < 300 ? 'ok' : String(out.status));
      return send(res, out.status, out.json, r.isSearch ? {} : rateHeaders());
    } finally {
      stats.inFlight--;
    }
  } catch (e) {
    bump('fake_error', 'other');
    console.error('[fake_jobcopy] error', req.method, url.pathname, e);
    return send(res, 500, { status: 'error', message: `fake server error: ${e.message}` });
  }
});
server.keepAliveTimeout = 65_000;
server.listen(OPT.port, '127.0.0.1', () => {
  console.log(`[fake_jobcopy] listening on ${BASE} (listings=${L}, deals=${D}, companies=${C}, applications=${A}, ` +
    `latency=${OPT.latencyMs}±${OPT.jitterMs}ms, limits=${OPT.limit10s}/10s & ${OPT.limit1s}/s, search=${OPT.searchPerSec}/s)`);
});
