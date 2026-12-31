import { BackToFlow } from '../../shared/backToFlow';
import { WINBACK_URL } from './winbackList';
import { RECALL_URL } from './recallList';

/** 既存の取引 URL とビュー条件はそのまま持ち、応募だけ別モードにする。 */
export function applicantMode(search: string): boolean {
  const p = new URLSearchParams(search);
  return p.has('applicant') || p.get('mode') === 'applicants' || p.get('crmMode') === 'applicants';
}
export function modeUrl(search: string, applicants: boolean): string {
  const p = new URLSearchParams(search);
  if (p.get('mode') === 'applicants') p.delete('mode');
  p.delete('list');
  p.delete('old');
  p.delete('part');
  if (applicants) p.set('crmMode', 'applicants'); else { p.delete('crmMode'); p.delete('applicant'); }
  return `?${p.toString()}`;
}
/** `showWinback`: 「再契約の先」の一覧を見られる人 (管理者とテスター) だけ true */
export function CrmModeSwitch({ applicants = false, winback = false, recall = false, showWinback = false }: { applicants?: boolean; winback?: boolean; recall?: boolean; showWinback?: boolean }) {
  const search = window.location.search;
  return <nav aria-label="CRM のモード" className="crm-mode-switch">
    <BackToFlow />
    <a href={modeUrl(search, false)} aria-current={!applicants && !winback && !recall ? 'page' : undefined}>取引</a>
    <a href={RECALL_URL} aria-current={recall ? 'page' : undefined}>再架電日が来た</a>
    {(showWinback || winback) && <a href={WINBACK_URL} aria-current={winback ? 'page' : undefined}>再契約の先</a>}
    <a href={modeUrl(search, true)} aria-current={applicants ? 'page' : undefined}>応募</a>
  </nav>;
}
