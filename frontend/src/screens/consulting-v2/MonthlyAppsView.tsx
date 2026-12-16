// 月ごとの応募: 月を選ぶと、担当ごと・案件ごとの応募数と HRハッカーの掲載求人数を出す。
// 求人ごとの応募数は、案件の行から案件管理へ移って見る（このページの応募数は取引の項目で、求人ごとに分かれていない）。
import { Fragment, useState } from 'react';
import { DASH, num, orText } from './format';
import { Async, CaseLink, Fresh, Kpi, Section } from './parts';
import type { Route } from './route';
import type { MonthlyAppsDeal, MonthlyAppsResponse, MonthlyAppsSum } from './types';
import { useApi } from './useApi';

function monthText(m: string): string {
  const [y, mo] = m.split('-');
  return y && mo ? `${y}年${String(Number(mo))}月` : m;
}

function perListing(v: number | null): string {
  return v === null ? DASH : num(v, 1);
}

function hrhText(hrh: number | null, unknown: number): string {
  if (hrh === null) return DASH;
  return unknown > 0 ? `${num(hrh)}（ほか不明 ${num(unknown)}）` : num(hrh);
}

function DealRows({ rows, go }: { rows: MonthlyAppsDeal[]; go: (r: Partial<Route>) => void }) {
  return (
    <>
      {rows.map((r) => (
        <tr key={r.deal_id} className="cv2-sub-row">
          <td>
            <button type="button" className="cv2-link" onClick={() => { go({ view: 'detail', id: r.deal_id }); }}>
              {orText(r.name, '取引名なし')}
            </button>
            <small className="cv2-dim"> {r.start ?? '?'} 〜 {r.expiry ?? '?'}</small>
          </td>
          <td className="cv2-num">{r.apps === null ? <small className="cv2-dim">{orText(r.apps_gap, '数えられない')}</small> : num(r.apps)}</td>
          <td className="cv2-num">{hrhText(r.hrh, r.hrh_unknown)}</td>
          <td className="cv2-num">{perListing(r.per_listing)}</td>
          <td><CaseLink dealId={r.deal_id} label="求人ごとの応募を案件管理で見る" /></td>
        </tr>
      ))}
    </>
  );
}

function SumCells({ s }: { s: MonthlyAppsSum }) {
  return (
    <>
      <td className="cv2-num">
        {num(s.apps)}
        {s.apps_known < s.deals ? <small className="cv2-dim"> （{num(s.apps_known)}/{num(s.deals)} 案件）</small> : <small className="cv2-dim"> （{num(s.deals)} 案件）</small>}
      </td>
      <td className="cv2-num">{hrhText(s.hrh, s.hrh_unknown)}</td>
      <td className="cv2-num">{perListing(s.per_listing)}</td>
    </>
  );
}

export function MonthlyAppsView({ route, go }: { route: Route; go: (r: Partial<Route>) => void }) {
  const [reload, setReload] = useState(0);
  const [open, setOpen] = useState<Set<string>>(new Set());
  const month = route.month ?? '';
  const path = `/api/consulting/monthly-apps${month === '' ? '' : `?month=${encodeURIComponent(month)}`}`;
  const result = useApi<MonthlyAppsResponse>(path, reload);
  const toggle = (name: string): void => {
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };
  return (
    <Async result={result} onRetry={() => { setReload((n) => n + 1); }}>
      {(d) => {
        const t = d.total;
        const months = d.meta.months;
        const latest = months[0];
        return (
          <>
            <Fresh meta={d.meta} />
            <label className="cv2-field cv2-month-pick">
              月
              <select value={d.meta.month} onChange={(e) => { setOpen(new Set()); go({ month: e.target.value }); }}>
                {months.map((m) => (
                  <option key={m} value={m}>{monthText(m)}{m === latest ? '（途中）' : ''}</option>
                ))}
              </select>
            </label>
            {d.meta.partial && <p className="cv2-dim">{monthText(d.meta.month)}は途中です。データの日時点までの応募数です。</p>}
            <div className="cv2-kpis">
              <Kpi label={`${monthText(d.meta.month)}の応募数`} value={num(t.apps)} unit="件" note={`応募数を数えられた案件 ${num(t.apps_known)} / ${num(t.deals)} 件`} />
              <Kpi label="掲載していた求人（HRハッカー）" value={t.hrh === null ? DASH : num(t.hrh)} unit={t.hrh === null ? undefined : '件'} note={t.hrh === null ? '求人の一覧を準備中です。少し待って読み直してください' : t.hrh_unknown > 0 ? `掲載したか分からない求人 ${num(t.hrh_unknown)} 件` : undefined} />
              <Kpi label="1求人あたりの応募数" value={perListing(t.per_listing)} note={t.per_listing === null ? undefined : `掲載していた求人がある ${num(t.ratio_deals)} 案件で計算`} />
            </div>
            <Section title="担当ごと">
              {d.members.length === 0 ? (
                <p className="cv2-empty">この月に契約期間がかかる案件はありません。</p>
              ) : (
                <div className="cv2-table-wrap">
                  <table className="cv2-table">
                    <thead>
                      <tr>
                        <th scope="col">担当 ／ 案件</th>
                        <th scope="col" className="cv2-num">応募数</th>
                        <th scope="col" className="cv2-num">掲載していた求人（HRハッカー）</th>
                        <th scope="col" className="cv2-num">1求人あたり</th>
                        <th scope="col">求人ごと</th>
                      </tr>
                    </thead>
                    <tbody>
                      {d.members.map((m) => {
                        const isOpen = open.has(m.name);
                        return (
                          <Fragment key={m.name}>
                            <tr>
                              <td>
                                <button type="button" className="cv2-link" aria-expanded={isOpen} onClick={() => { toggle(m.name); }}>
                                  <span aria-hidden="true">{isOpen ? '▾ ' : '▸ '}</span>
                                  {m.name}{m.retired ? '（退職）' : ''}
                                </button>
                              </td>
                              <SumCells s={m} />
                              <td />
                            </tr>
                            {isOpen && <DealRows rows={m.deals_rows} go={go} />}
                          </Fragment>
                        );
                      })}
                      <tr className="cv2-total-row">
                        <td>全体</td>
                        <SumCells s={t} />
                        <td />
                      </tr>
                    </tbody>
                  </table>
                </div>
              )}
            </Section>
            <details className="cv2-more">
              <summary>数え方</summary>
              <ul>
                <li>対象は、その月に契約期間がかかる案件です（オプション契約と紹介料の取引は除く）。担当はその月の末日時点の担当です。</li>
                <li>応募数は、取引の「応募数」（累計）の月ごとの増え方です。今のコンサルKPIと同じ元で、求人ごとには分かれていません。契約を始めた月は 0 から数えます。</li>
                <li>
                  前の月の値が分からない案件や、前の月より値が減った案件は、その月の応募数を数えていません。
                  {d.gaps.length > 0 && <> この月は {d.gaps.map((g) => `${g.label} ${num(g.n)} 件`).join('・')}。</>}
                </li>
                <li>掲載していた求人は、その月に 1 日でも掲載していた HRハッカーの求人です。AirWork の求人には掲載の開始日と終了日が無いので、数えていません。開始日が無い求人と、終わった日が分からない求人は「不明」に数えています。</li>
                <li>1求人あたりの応募数は、掲載していた求人が 1 件以上あって応募数が分かる案件だけで、応募数を求人の数で割っています。AirWork が中心の案件は入りません。</li>
                <li>求人ごとの応募数は、案件の行から案件管理を開くと見られます（案件管理は HubSpot の応募の記録で数えているので、ここの応募数と合わないことがあります）。</li>
              </ul>
            </details>
          </>
        );
      }}
    </Async>
  );
}
