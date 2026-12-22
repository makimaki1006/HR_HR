import type { ApplicantReportList } from '../../generated/ApplicantReportList';
/** スクリーンショット・確認用。すべて合成データ。 */
const sheet = 'https://example.test/sheet';
export const demoApplicantReports: ApplicantReportList = {
  status: 'ready', days: 7, facts_built_at: '2026-11-05T01:00:00Z', mail_until: '2026-11-04', ended_applications: 2, refresh_failed: false, confirm_ready: true,
  rows: [
    { deal_id: '901', deal_name: '合成商事 採用支援', company: '合成商事', consultant: '合成担当A', applications: 3, latest_application: '2026-11-05', report: 'unknown', checked_application: '2026-11-03', last_mail: { date: '2026-10-28', subject: '【合成商事】応募者発生のご連絡' }, sheet_url: `${sheet}/1`, sheet_problem: null, sheet_from_other_deal: false, confirm_url: 'https://example.test/confirm?sheet=1' },
    { deal_id: '902', deal_name: '合成工業 採用支援', company: '合成工業', consultant: '合成担当A', applications: 1, latest_application: '2026-11-04', report: 'not_yet', checked_application: null, last_mail: null, sheet_url: null, sheet_problem: 'other_company', sheet_from_other_deal: false, confirm_url: null },
    { deal_id: '903', deal_name: '合成運輸 採用支援', company: '合成運輸', consultant: '合成担当A', applications: 2, latest_application: '2026-11-02', report: 'same_day', checked_application: '2026-11-02', last_mail: { date: '2026-11-02', subject: '応募者発生のご連絡' }, sheet_url: `${sheet}/3`, sheet_problem: null, sheet_from_other_deal: true, confirm_url: 'https://example.test/confirm?sheet=3' },
    { deal_id: '904', deal_name: '合成食品 採用支援', company: '合成食品', consultant: '合成担当A', applications: 1, latest_application: '2026-11-01', report: 'after', checked_application: '2026-11-01', last_mail: { date: '2026-11-04', subject: 'Re: 応募者発生のご連絡' }, sheet_url: `${sheet}/4`, sheet_problem: null, sheet_from_other_deal: false, confirm_url: 'https://example.test/confirm?sheet=4' },
  ],
};
