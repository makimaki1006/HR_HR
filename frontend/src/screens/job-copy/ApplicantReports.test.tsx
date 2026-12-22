// @vitest-environment happy-dom
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ConsultingTesterContext } from '../../shell/consultingTester';
import { ApplicantReportLine, ApplicantReports } from './ApplicantReports';
import { demoApplicantReports } from './demoApplicantReports';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
const respond = (body: unknown) => { vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } })))); };

const testerLine = <ConsultingTesterContext.Provider value={true}><ApplicantReportLine /></ConsultingTesterContext.Provider>;

it('テスターでない人には出さず、API も呼ばない', () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=all');
  respond(demoApplicantReports);
  const { container } = render(<ApplicantReportLine />);
  expect(container.textContent).toBe('');
  expect(fetch).not.toHaveBeenCalled();
});
it('記録が無い案件は「不明」と出し、送信済み・未送信と言わない', () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&demo=1');
  render(<ApplicantReports />);
  const row = screen.getByRole('row', { name: /合成商事 採用支援/ });
  expect(within(row).getByText('不明')).toBeTruthy();
  expect(within(row).getByText('3件')).toBeTruthy();
  expect(within(row).getByRole('link', { name: '合成商事 採用支援の報告メールの確認画面を開く（新しいタブ）' }).getAttribute('href')).toBe('https://example.test/confirm?sheet=1');
  expect(within(screen.getByRole('row', { name: /合成工業 採用支援/ })).queryAllByRole('link')).toHaveLength(0);
  expect(screen.getByText('同じ会社と確かめられない取引のシートしか無いため、リンクを出していません')).toBeTruthy();
  expect(screen.getByText(/終わった契約だけに付く応募が 2件/u)).toBeTruthy();
  expect(document.body.textContent).not.toMatch(/送信済み|未送信/u);
});
it('確認画面の設定が無いときは、シートのメニューからの開き方を出す', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&owner=all');
  respond({ ...demoApplicantReports, confirm_ready: false, rows: demoApplicantReports.rows.map(r => ({ ...r, confirm_url: null })) });
  render(<ApplicantReports />);
  expect(await screen.findByText(/「機能」→「機能1」/u)).toBeTruthy();
  expect(screen.queryByText('報告メールの確認画面を開く')).toBeNull();
});
it('サマリーの行は、見つからない・同じ日・まだ確かめられない・見られないを分けて数え、失敗を隠さない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=all');
  respond(demoApplicantReports);
  const { unmount } = render(testerLine);
  expect(await screen.findByText('直近7日に応募があった案件 4件（報告メールの記録が見つからない 1件・応募と同じ日の記録で前後が分からない 1件・まだ確かめられない 1件）')).toBeTruthy();
  unmount();
  respond({ ...demoApplicantReports, mail_until: null, rows: demoApplicantReports.rows.map(r => ({ ...r, report: 'unavailable' })) });
  const second = render(testerLine);
  expect(await screen.findByText('直近7日に応募があった案件 4件（メールの記録を見られない 4件）')).toBeTruthy();
  second.unmount();
  respond({ ...demoApplicantReports, status: 'failed', rows: [] });
  render(testerLine);
  expect(await screen.findByText('直近の応募と報告の記録を読み込めませんでした。')).toBeTruthy();
});
