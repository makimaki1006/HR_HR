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
it('記録が無い応募の数を出し、送信済み・未送信と言わない', () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&demo=1');
  render(<ApplicantReports />);
  const row = screen.getByRole('row', { name: /合成商事 採用支援/ });
  expect(within(row).getByText('報告の記録なし 3件')).toBeTruthy();
  expect(within(row).getByText('4件')).toBeTruthy();
  expect(within(row).getByRole('link', { name: '合成商事 採用支援の報告メールの確認画面を開く（新しいタブ）' }).getAttribute('href')).toBe('https://example.test/confirm?sheet=1');
  expect(within(screen.getByRole('row', { name: /合成工業 採用支援/ })).queryAllByRole('link')).toHaveLength(0);
  expect(screen.getByText('同じ会社と確かめられない取引のシートしか無いため、リンクを出していません')).toBeTruthy();
  expect(screen.getByText(/終わった契約だけに付く応募が 2件/u)).toBeTruthy();
  expect(document.body.textContent).not.toMatch(/送信済み|未送信/u);
});
it('決めきれない応募は、もとのメールを開ける', () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&demo=1');
  render(<ApplicantReports />);
  const row = screen.getByRole('row', { name: /合成運輸 採用支援/ });
  expect(within(row).getByText('報告が要るか確かめる')).toBeTruthy();
  expect(within(row).getByRole('link', { name: /応募者発生のご連絡をHubSpotで開く/u }).getAttribute('href')).toBe('https://example.test/mail/2026-11-02T09:10:00');
});
it('記録ありの案件は、根拠のメールと理由を出し、記録が無いとは言わない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&owner=all');
  const done = demoApplicantReports.rows.filter(r => r.report === 'done');
  respond({ ...demoApplicantReports, rows: [...done, ...done.map(r => ({ ...r, deal_id: '990', deal_name: '選考だけの案件', applications: 1, basis_mails: [], last_mail: null }))] });
  render(<ApplicantReports />);
  const row = await screen.findByRole('row', { name: /合成食品 採用支援/ });
  expect(within(row).getByRole('link', { name: '2026/11/04 15:00 書類ご提出の件をHubSpotで開く（新しいタブ）' })).toBeTruthy();
  expect(row.textContent).toContain('合成 花子さんの名前が入っています');
  expect(row.textContent).toContain('応募 3件のうち 1件は、書類選考・面接など');
  expect(within(row).getByText('最後の報告：1日前（2026/11/04 15:00）')).toBeTruthy();
  expect(screen.getByRole('row', { name: /選考だけの案件/ }).textContent).toContain('報告のメールは見つかっていません');
  expect(document.body.textContent).not.toContain('報告の記録がありません');
});
it('件名で応募の知らせと分からない報告は、本文の一文を添える', () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&demo=1');
  render(<ApplicantReports />);
  expect(screen.getByRole('row', { name: /合成建材 採用支援/ }).textContent).toContain('Re: 掲載先の件（本文に「本日製造職の求人に1名応募が発生しております」とあります）');
});
it('メールの読み直しに失敗している間は、いつまでの記録かを出し「記録なし」と言わない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&owner=all');
  respond({ ...demoApplicantReports, mail_status: 'stale', rows: demoApplicantReports.rows.slice(0, 1).map(r => ({ ...r, report: 'unread', unreported: 0, unreported_since: null, unreported_days: null, unread: 3 })) });
  render(<ApplicantReports />);
  expect((await screen.findByRole('alert')).textContent).toContain('2026/11/05 10:05 より後のメールを読み込めませんでした');
  expect(screen.getByText('まだ確かめられない')).toBeTruthy();
  expect(screen.queryByText(/^報告の記録なし/u)).toBeNull();
});
it('しばらく開かれていなかっただけのときは、警告を出さない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&owner=all');
  respond({ ...demoApplicantReports, mail_status: 'updating' });
  render(<ApplicantReports />);
  expect(await screen.findByText(/2026\/11\/05 10:05 より後のメールを読んでいます/u)).toBeTruthy();
  expect(screen.queryByRole('alert')).toBeNull();
});
it('確認画面の設定が無いときは、シートのメニューからの開き方を出す', async () => {
  window.history.replaceState(null, '', '/app/job-copy?view=applicants&owner=all');
  respond({ ...demoApplicantReports, confirm_ready: false, rows: demoApplicantReports.rows.map(r => ({ ...r, confirm_url: null })) });
  render(<ApplicantReports />);
  expect(await screen.findByText(/「機能」→「機能1」/u)).toBeTruthy();
  expect(screen.queryByText('報告メールの確認画面を開く')).toBeNull();
});
it('サマリーの行は、記録なし・確かめられない・確かめる・見られないを分けて数え、失敗を隠さない', async () => {
  window.history.replaceState(null, '', '/app/job-copy?owner=all');
  respond(demoApplicantReports);
  const { unmount } = render(testerLine);
  expect(await screen.findByText('直近7日に応募があった案件 6件（HubSpot に報告の記録がない応募がある 2件（応募 4件）、担当のメールが残っておらず確かめられない 1件、報告が要るか確かめる 2件）')).toBeTruthy();
  unmount();
  respond({ ...demoApplicantReports, mail_status: 'failed', rows: demoApplicantReports.rows.map(r => ({ ...r, report: 'unavailable' })) });
  const second = render(testerLine);
  expect(await screen.findByText('直近7日に応募があった案件 6件（メールの記録を見られない 6件）')).toBeTruthy();
  second.unmount();
  respond({ ...demoApplicantReports, status: 'failed', rows: [] });
  render(testerLine);
  expect(await screen.findByText('直近の応募と報告の記録を読み込めませんでした。')).toBeTruthy();
});
