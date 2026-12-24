import type { ReactNode } from 'react';
import { caseManagementHref, flagTone, hubspotDealUrl, shortFlag } from './format';
import type { FreshMeta } from './types';
import type { Loaded } from './useApi';

export function Kpi({
  label,
  value,
  unit,
  note,
  onClick,
  delta,
  active,
}: {
  label: string;
  value: string;
  unit?: string | undefined;
  note?: string | undefined;
  onClick?: (() => void) | undefined;
  delta?: ReactNode;
  active?: boolean;
}) {
  const body = (
    <>
      <span className="cv2-kpi-label">{label}</span>
      <strong>
        {value}
        {unit !== undefined && <span className="cv2-kpi-unit">{unit}</span>}
        {delta}
      </strong>
      {note !== undefined && <small>{note}</small>}
    </>
  );
  return onClick ? (
    <button type="button" className="cv2-kpi" aria-pressed={active} onClick={onClick}>
      {body}
    </button>
  ) : (
    <div className="cv2-kpi">{body}</div>
  );
}

export function FlagChips({ flags, max = 2, unlinkedMtg = false }: { flags: string[] | null | undefined; max?: number; unlinkedMtg?: boolean | null | undefined }) {
  if (!flags || flags.length === 0) return <span className="cv2-dim">—</span>;
  const shown = flags.slice(0, max);
  const rest = flags.length - shown.length;
  return (
    <span className="cv2-flags">
      {shown.map((f) => {
        const t = flagTone(f);
        return (
          <abbr key={f} className={`cv2-flag cv2-flag-${t.tone}`} title={`${f}（${t.word}）`}>
            {shortFlag(f)}
          </abbr>
        );
      })}
      {rest > 0 && (
        <span className="cv2-flag cv2-flag-more" title={flags.join(' ／ ')}>
          他{rest}
        </span>
      )}
      {unlinkedMtg === true && (
        <a className="cv2-case-link" href="/app/job-copy?view=unlinked" target="_blank" rel="noopener noreferrer" title="同じ会社に、案件へ結び付いていないMTG録画があります">
          未連携のMTGあり<span aria-hidden="true"> ↗</span>
        </a>
      )}
    </span>
  );
}

/** 案件管理で同じ案件を開くリンク。実取引 ID があるときだけ ?deal= を付ける (相対 URL) */
export function CaseLink({ dealId, label }: { dealId: string | null | undefined; label?: string }) {
  const { href, linked } = caseManagementHref(dealId);
  return (
    <a className="cv2-case-link" href={href} target="_blank" rel="noopener noreferrer">
      {label ?? (linked ? '案件管理で確認' : '案件管理の一覧を開く')}
      <span aria-hidden="true"> ↗</span>
    </a>
  );
}

/** HubSpot で同じ取引を開くリンク。portal id か取引 ID が無ければ何も出さない */
export function HubspotLink({ portal, dealId }: { portal: string | undefined; dealId: string | null | undefined }) {
  const href = hubspotDealUrl(portal, dealId);
  if (href === null) return null;
  return (
    <a className="cv2-case-link" href={href} target="_blank" rel="noopener noreferrer">
      HubSpot で開く<span aria-hidden="true"> ↗</span>
    </a>
  );
}

/** この画面の元データがまだ無い項目の枠。作った数字は出さない */
export function NoData({ label }: { label: string }) {
  return (
    <div className="cv2-nodata">
      <span>{label}</span>
      <strong>まだデータがありません</strong>
    </div>
  );
}

export function Section({
  title,
  aside,
  id,
  children,
}: {
  title: string;
  aside?: ReactNode;
  id?: string;
  children: ReactNode;
}) {
  return (
    <section className="cv2-section" id={id}>
      <div className="cv2-section-head">
        <h2>{title}</h2>
        {aside !== undefined && <div className="cv2-section-aside">{aside}</div>}
      </div>
      {children}
    </section>
  );
}

/** 読み込み中・失敗・成功を分けて描く。失敗を 0 件に見せない */
export function Async<T>({
  result,
  onRetry,
  children,
}: {
  result: Loaded<T>;
  onRetry: () => void;
  children: (data: T) => ReactNode;
}) {
  if (result.state === 'loading') {
    return (
      <p className="cv2-loading" role="status">
        読み込んでいます…
      </p>
    );
  }
  if (result.state === 'error') {
    return (
      <div className="cv2-error" role="alert">
        <p>読み込めませんでした。</p>
        <p className="cv2-dim">{result.message}</p>
        <button type="button" onClick={onRetry}>
          もう一度読み込む
        </button>
      </div>
    );
  }
  return <>{children(result.data)}</>;
}

function shortWhen(s: string): string {
  return /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}/.test(s) ? s.slice(5, 16) : s;
}

/**
 * 自動の更新の案内。見張りが頼む条件（データが今日 0:00 JST より前＝age が1以上）とそろえる。
 * 状態の種類（meta.auto_state）はサーバが実行履歴と時刻から決める。文言は Ver1 の setFresh（autoRefreshText）と同じ。
 * 見張りが動いていない・データが今日のもの・日時不明なら空。
 */
export function autoRefreshText(meta: FreshMeta, age: number | null): string {
  if (meta.auto_refresh !== true || age === null || age < 1) return '';
  const requested = meta.last_dispatch_at?.match(/^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}):\d{2}(?:\.\d+)?\+09:00$/);
  const requestedTime = requested != null && requested[1] === meta.today ? requested[2] : undefined;
  switch (meta.auto_state) {
    case 'running': return '自動でデータを更新しています';
    case 'done': return '更新は済んでいます。まもなく表示に反映されます';
    case 'failed': return '自動の更新に失敗しました。次の更新を待っています';
    case 'unknown': return '自動の更新の状態を確かめられません';
    case 'tomorrow': return '自動の更新は明日1時以降に頼みます';
    case 'after_one': return '自動の更新は1時以降に頼みます';
    // today はサーバがJSTで返す基準日。端末のタイムゾーンに依存させない。
    case 'requested': return requestedTime === undefined ? '自動の更新はこのあと頼みます' : `自動で更新を頼みました（${requestedTime}）`;
    case 'request_failed': return '自動の更新を頼めていません';
    case 'pending': return '自動の更新はこのあと頼みます';
    default: return '';
  }
}

/**
 * 日ごとの記録（応募・面接・採用）が止まっているときの知らせ。止まっていなければ空。
 * 文言は Ver1 の setFresh（ledgerStopText）と同じ。
 */
export function ledgerStopText(meta: FreshMeta): string {
  const night = meta.night_issue ?? '';
  return `${ledgerOnlyText(meta)}${night}`;
}

function ledgerOnlyText(meta: FreshMeta): string {
  const l = meta.ledger;
  if (l == null) return '';
  const unknown = l.unknown != null && l.unknown !== '' ? `応募・面接・採用の日ごとの記録が進んでいるかを確かめられません（${l.unknown}）。` : '';
  const gaveUp = l.gave_up === true;
  // 3 回失敗してやめたときは、確かめられないときも「もう試しません」を出す
  if (unknown !== '' && !gaveUp) return unknown;
  if (!l.stalled && !gaveUp) return '';
  const last = l.last_run != null && l.last_run !== '' ? `最後に記録できたのは ${l.last_run}` : 'まだ記録できた日がありません';
  const failure = l.failure != null ? `前回の失敗: ${l.failure.reason}（${l.failure.at}）。` : '';
  const head = gaveUp
    ? `今日の応募・面接・採用の日ごとの記録は 3 回続けて失敗したため、自動ではもう試しません（${last}）。アプリを再起動すると、もう一度試します。`
    : `応募・面接・採用の日ごとの記録が止まっています（${last}）。`;
  const keep = l.today_open === true ? '今日中に記録できなければ、今日の日付では残りません。' : '止まっていた日の値は、その日の日付では残りません。';
  return `${unknown}${head}${keep}${failure}`;
}

function LedgerStop({ meta }: { meta: FreshMeta }) {
  const text = ledgerStopText(meta);
  return text === '' ? null : <div className="cv2-ledger-stop"><b>{text}</b></div>;
}

/** データの取得日時と古さ。今のコンサルKPI の鮮度の帯 (setFresh) と同じ線引き。いつのものか分からないときは分からないと書く */
export function Fresh({ meta }: { meta: FreshMeta }) {
  const src = meta.source_as_of ?? '';
  const gen = meta.generated_at ?? '';
  const age = meta.source_age_days ?? null;
  const when = src === '' ? gen : src;
  const zoomNote = meta.zoom_status === 'stale' ? `Zoom 開催記録は前回取得分を表示しています${meta.zoom_last_success_at ? `（最終取得 ${meta.zoom_last_success_at}）` : ''}。`
    : meta.zoom_status === 'missing' ? 'Zoom 開催記録は未取得です。接触回数・接触率は判定できません。' : '';
  const auto = autoRefreshText(meta, age);
  if (when === '') {
    return (
      <div className="cv2-fresh cv2-fresh-bad" role="status">
        <b>このデータがいつのものか分かりません。</b>
        {meta.today ? <span className="cv2-dim"> 計算の基準日 {meta.today}</span> : null}
        <LedgerStop meta={meta} />
        {zoomNote}
      </div>
    );
  }
  const tone = age === null ? 'warn' : age <= 1 ? 'ok' : age <= 3 ? 'warn' : 'bad';
  const word = age === null ? '' : age <= 0 ? '今日' : age === 1 ? '昨日' : `${String(age)}日前`;
  const stamp = when.replace(/^(\d{4}-\d{2}-\d{2} \d{2}:\d{2}):\d{2}$/, '$1');
  // 記録が止まっていれば、データの古さによらず帯を赤くする
  const boxTone = ledgerStopText(meta) === '' ? tone : 'bad';
  return (
    <div className={`cv2-fresh cv2-fresh-${boxTone}`} role="status">
      {tone === 'ok' ? (
        <>
          <b>{word} {shortWhen(when)}</b> 時点のデータ<span className="cv2-dim">{src === '' ? '（シートを作った時刻）' : '（HubSpot から落とした時刻）'}</span>
        </>
      ) : (
        <b>{word === '' ? '取得日が分からない' : `${word}の`}データです（{stamp}）。</b>
      )}
      <LedgerStop meta={meta} />
      {zoomNote}
      <details className="cv2-more">
        <summary>ほかの時刻</summary>
        <p className="cv2-dim">
          {auto === '' ? null : <span>{auto}。</span>}
          {src === '' ? 'シートを作ったのは' : '元データを落としたのは'} {when}。
          {gen !== '' && src !== '' && gen.slice(0, 10) !== src.slice(0, 10) ? `シートを作り直したのは ${gen}（元データはそれより前のもの）。` : ''}
          {meta.today ? `計算の基準日は ${meta.today}（データの新しさとは別物）。` : ''}
          {meta.update_schedule ? `自動更新: ${meta.update_schedule}。` : ''}
          {tone === 'bad' ? '元データが4日以上前なので、この案内を赤くしています。' : '更新が止まると、この案内が赤くなります（元データが4日以上前）。'}
        </p>
      </details>
    </div>
  );
}
