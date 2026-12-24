import type { ApplicantReportList } from '../../generated/ApplicantReportList';
import type { ApplicantReportRow } from '../../generated/ApplicantReportRow';
/** スクリーンショット・確認用。すべて合成データ。 */
const sheet = 'https://example.test/sheet';
const row = (n: number, name: string, over: Partial<ApplicantReportRow>): ApplicantReportRow => ({
  deal_id: String(900 + n), deal_name: `${name} 採用支援`, company: name, consultant: '合成担当A', applications: 1, latest_application: '2026-11-04',
  unreported: 0, unreported_since: null, unreported_days: null, uncertain: 0, uncertain_mails: [], basis_mails: [], unread: 0, screened: 0, by_stage: 0, report: 'done', last_mail: null,
  sheet_url: `${sheet}/${String(n)}`, sheet_problem: null, sheet_from_other_deal: false, confirm_url: `https://example.test/confirm?sheet=${String(n)}`, ...over,
});
const mail = (at: string, days_ago: number, subject = '応募者発生のご連絡', names: string[] = [], said: string | null = null) => ({ at: `${at}+09:00`, days_ago, subject, url: `https://example.test/mail/${at}`, names, said });
export const demoApplicantReports: ApplicantReportList = {
  status: 'ready', days: 7, facts_built_at: '2026-11-05T01:00:00Z', mail_status: 'ready', mail_read_at: '2026-11-05T01:05:00Z', mail_from: '2026-10-06', ended_applications: 2, refresh_failed: false, confirm_ready: true,
  rows: [
    row(1, '合成商事', { applications: 4, latest_application: '2026-11-05', unreported: 3, unreported_since: '2026-10-31', unreported_days: 5, screened: 1, report: 'unreported', last_mail: mail('2026-10-28T10:20:00', 8, '【合成商事】応募者発生のご連絡') }),
    row(2, '合成工業', { unreported: 1, unreported_since: '2026-11-04', unreported_days: 1, report: 'unreported', sheet_url: null, sheet_problem: 'other_company', confirm_url: null }),
    row(3, '合成物流', { consultant: '合成担当B', unreported: 1, unreported_since: '2026-11-04', unreported_days: 1, report: 'no_log' }),
    row(4, '合成運輸', { applications: 2, latest_application: '2026-11-02', report: 'check', uncertain: 1, uncertain_mails: [mail('2026-11-02T09:10:00', 3)], last_mail: mail('2026-11-02T09:10:00', 3), sheet_from_other_deal: true }),
    row(5, '合成建材', { screened: 1, report: 'check', last_mail: mail('2026-10-30T11:00:00', 6, 'Re: 掲載先の件', [], '本日製造職の求人に1名応募が発生しております') }),
    row(6, '合成食品', { applications: 3, latest_application: '2026-11-01', by_stage: 1, report: 'done', basis_mails: [mail('2026-11-04T15:00:00', 1, '書類ご提出の件', ['合成 花子']), mail('2026-11-02T15:00:00', 3)], last_mail: mail('2026-11-04T15:00:00', 1, '書類ご提出の件', ['合成 花子']) }),
  ],
};
