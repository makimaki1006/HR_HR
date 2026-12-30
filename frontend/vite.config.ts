import { fileURLToPath } from 'node:url';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

// Tests run the legacy sales_kpi script (parity tests), whose md()/wd() read dates in the local
// time zone. Production users are in Japan, so pin the test time zone to JST. Set here (the
// config is evaluated in the main process before workers start, so they inherit it) and again
// via test.env. Works on both Windows and Linux.
process.env.TZ = 'Asia/Tokyo';

const fromHere = (p: string): string => fileURLToPath(new URL(p, import.meta.url));

// Build output is served by Rust (Axum) from /static/app/ (ServeDir "static", immutable cache).
// File names carry content hashes; the Rust HTML shell resolves them via .vite/manifest.json.
// Everything under /static is reachable without login: never import secrets into the bundle.
export default defineConfig({
  base: '/static/app/',
  plugins: [react(), tailwindcss()],
  build: {
    outDir: fromHere('../static/app'),
    emptyOutDir: true,
    manifest: true,
    sourcemap: false,
    rolldownOptions: {
      // One entry per screen (multi-page). Add e.g. recruitmentDiag here in Phase 1A.
      input: {
        dummy: fromHere('src/entries/dummy.tsx'),
        crm: fromHere('src/entries/crm.tsx'),
        'job-copy': fromHere('src/entries/job-copy.tsx'),
        jobgen: fromHere('src/entries/jobgen.tsx'),
        // W8 (2026-09-29): admin (/app/admin) and my (/app/my)
        admin: fromHere('src/entries/admin.tsx'),
        my: fromHere('src/entries/my.tsx'),
        guide: fromHere('src/entries/guide.tsx'),
        // Phase 1A (2026-10-01): /app/recruitment-diag
        'recruitment-diag': fromHere('src/entries/recruitment-diag.tsx'),
        'sales-kpi': fromHere('src/entries/sales-kpi.tsx'),
        // React 移行 競合調査 (2026-10-06): /app/competitor。ナビは旧 /competitor のまま
        competitor: fromHere('src/entries/competitor.tsx'),
        // 顧客向け応募者画面の社内向けテスト版 (2026-10-21): /app/portal-test。ナビには出さない
        'portal-test': fromHere('src/entries/portal-test.tsx'),
        // 顧客向け応募者画面の本番の入口 (2026-10-23): /portal/*。社内の画面のコードは含めない
        portal: fromHere('src/entries/portal.tsx'),
        // 顧客向け応募者画面の社内の管理 (2026-10-26): /app/portal-admin。管理者だけ (/api/admin/portal/*)
        'portal-admin': fromHere('src/entries/portal-admin.tsx'),
        // トークの振り返り (2026-10-22): /app/talk。Google ログインの社内の人なら誰でも
        talk: fromHere('src/entries/talk.tsx'),
        // コンサルKPI v2 (2026-11-02): /app/consulting-v2。今のコンサルKPI (/consulting) と並べて見比べる
        'consulting-v2': fromHere('src/entries/consulting-v2.tsx'),
        // 架電の練習 (2026-10-29): /app/call-practice。第 1 段は管理者だけ
        'call-practice': fromHere('src/entries/call-practice.tsx'),
        // 求人チェック (2026-11-21): /app/listing-check。案件管理と同じ条件の人にデータを返す
        'listing-check': fromHere('src/entries/listing-check.tsx'),
        // 日本語の質問に答える (2026-12-24): /app/ask。テスターだけ
        ask: fromHere('src/entries/ask.tsx'),
        // 先回りの提案 (2026-12-24): /app/proactive。テスターだけ
        proactive: fromHere('src/entries/proactive.tsx'),
        // MTG の文字起こしから求人の修正案 (2026-12-24): /app/fix-from-mtg。テスターだけ
        'fix-from-mtg': fromHere('src/entries/fix-from-mtg.tsx'),
        // MTG の前に、前回までに決まったことを見る (2026-12-24): /app/mtg-reminder。テスターだけ
        'mtg-reminder': fromHere('src/entries/mtg-reminder.tsx'),
        // やること (2026-12-30): /app/flow。テスターと管理者だけ (nav.rs の Feature::Flow)
        flow: fromHere('src/entries/flow.tsx'),
        // リストの受け取りと配る案 (2026-12-30): /app/list-intake。管理者だけ (nav.rs の Feature::ListIntake)
        'list-intake': fromHere('src/entries/list-intake.tsx'),
      },
    },
  },
  test: {
    environment: 'node',
    env: { TZ: 'Asia/Tokyo' },
    include: ['src/**/*.test.{ts,tsx}'],
    // 求人詳細の手元キャッシュはモジュール内にあるので、テストごとに空にする
    setupFiles: ['src/test/resetListingDetailCache.ts', 'src/test/selfOwnerDefault.ts'],
    // happy-dom は既定で iframe の src を実際に読みに行く。架電ワークスペースの Zoom Phone iframe が
    // テストから本物の Zoom へ通信しないよう、iframe のページ読み込みを止める
    environmentOptions: { happyDOM: { settings: { disableIframePageLoading: true } } },
  },
});
