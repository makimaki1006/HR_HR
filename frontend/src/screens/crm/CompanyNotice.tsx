import type { CompanyNotice } from '../../generated/CompanyNotice';
import { NOTICE_FAILED } from './useCompanyNotices';
import type { NoticeState } from './useCompanyNotices';

export const NOTICE_LOADING = '同じ会社の取引を確かめています…';
/** 前の注意を残したまま、読み直せなかったとき */
export const NOTICE_FAILED_NOW = '今は確かめられていません（上は前に確かめた内容です）';

/** 印の種類（重なりなし） */
function kindsOf(n: CompanyNotice): string {
  return [...new Set(n.deals.flatMap(d => d.kinds))].join('・');
}

/** 行のボタンの中に出す文（リンクは入れない） */
export function CompanyNoticeText({ state }: { state: NoticeState }) {
  const n = state.data;
  return <>{n?.notices.map((text, i) => <span key={text} className={`cq-row-notice${n.blocked && i === 0 ? ' is-strong' : ''}`}>
    ⚠ {text}{n.blocked && i === 0 && `（${kindsOf(n)}）`}</span>)}
    {state.failed && !n?.notices.includes(NOTICE_FAILED) && <span className="cq-row-notice">⚠ {n?.notices.length ? NOTICE_FAILED_NOW : NOTICE_FAILED}</span>}
    {state.checking && !n?.blocked && <span className="cq-row-notice is-loading">{NOTICE_LOADING}</span>}</>;
}

/** 印のある取引（名前・印の種類・HubSpot で開くリンク）。名前を見られない人には種類だけ */
export function CompanyNoticeDeals({ state, max = 5 }: { state: NoticeState; max?: number }) {
  const n = state.data;
  if (n === null || n.deals.length === 0) return null;
  const shown = n.deals.slice(0, max);
  const rest = n.deals_total - shown.length;
  return <ul className="cq-notice-deals" aria-label="同じ会社の、印のある取引">
    {shown.map((d, i) => <li key={d.url ?? String(i)}>
      {d.url ? <a href={d.url} target="_blank" rel="noreferrer" title={d.name ?? undefined}>{d.name ?? '（名前なし）'}</a> : <span>{d.name ?? '別の取引'}</span>}
      <span className="cq-notice-kinds">{d.kinds.join('・')}</span></li>)}
    {rest > 0 && <li className="crm-muted">ほか {String(rest)} 件</li>}
  </ul>;
}

/** 開いた取引の、発信ボタンのそばに出す。発信は止めない */
export function CompanyNoticeBox({ state, onRetry }: { state: NoticeState; onRetry?: (() => void) | undefined }) {
  if (!state.checking && !state.failed && state.data?.notices.length === 0) return null;
  const unread = !state.checking && (state.failed || state.data?.read === false);
  return <div className={`wd-company-notice${state.data?.blocked ? ' is-strong' : ''}`} role="status" data-testid="company-notice">
    <CompanyNoticeText state={state} />
    <CompanyNoticeDeals state={state} />
    {unread && onRetry && <button type="button" className="cq-link" onClick={onRetry}>もう一度確かめる</button>}
  </div>;
}
