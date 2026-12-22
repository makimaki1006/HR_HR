// @vitest-environment happy-dom
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ApplicantReportLine, ApplicantReports } from './ApplicantReports';
import { demoApplicantReports } from './demoApplicantReports';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
const respond = (body: unknown) => { vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } })))); };

it('記録が無い案件は「不明」と出し、送信済み・未送信と言わない', () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&demo=1');
  render(<ApplicantReports />);
  const row = screen.getByRole('row', { name: /合成商事 採用支援/ });
  expect(within(row).getByText('不明')).toBeTruthy();
  expect(within(row).getByText('3件')).toBeTruthy();
  expect(within(row).getByRole('link', { name: '合成商事 採用支援の報告メールの確認画面を開く（新しいタブ）' }).getAttribute('href')).toBe('https://example.test/confirm?sheet=1');
  expect(within(screen.getByRole('row', { name: /合成工業 採用支援/ })).queryAllByRole('link')).toHaveLength(0);
  expect(document.body.textContent).not.toMatch(/送信済み|未送信/u);
});
it('確認画面の設定が無いときは、シートのメニューからの開き方を出す', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&owner=all');
  respond({ ...demoApplicantReports, confirm_ready: false, rows: demoApplicantReports.rows.map(r => ({ ...r, confirm_url: null })) });
  render(<ApplicantReports />);
  expect(await screen.findByText(/「機能」→「機能1」/u)).toBeTruthy();
  expect(screen.queryByText('報告メールの確認画面を開く')).toBeNull();
});
it('サマリーの行は件数を出し、集計できていない間は 0 件と出さない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=all');
  respond(demoApplicantReports);
  const { unmount } = render(<ApplicantReportLine />);
  expect(await screen.findByText('直近7日に応募があった案件 4件（うち報告メールの記録が見つからない 2件）')).toBeTruthy();
  unmount();
  respond({ ...demoApplicantReports, status: 'failed', rows: [] });
  const { container } = render(<ApplicantReportLine />);
  await new Promise(resolve => setTimeout(resolve, 20));
  expect(container.textContent).toBe('');
});
