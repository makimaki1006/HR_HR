// /app/proactive: 応募が急に減った案件の知らせ（HubSpot の応募の記録で決める）。
// テスターにだけ返る。読むだけ・送らない。数と文はすべてサーバのコードが作る。
import { useEffect, useState } from "react";
import { apiGet, ApiHttpError, AuthRequiredError, type ApiError } from "../../api/client";
import type { ProactiveItem } from "../../generated/ProactiveItem";
import type { ProactiveResponse } from "../../generated/ProactiveResponse";
import { runWhenDue } from "../../shared/preparingRetry";
import { num, Out, stamp } from "../ask/parts";

const PREPARING_RETRY_MS = 20_000;
/// 12 週のうち、後ろの 4 週が直近。
const RECENT_WEEKS = 4;

function errorText(error: ApiError): string {
  if (error instanceof AuthRequiredError) return "ログインが切れています。開き直してログインしてください。";
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown } | null;
    if (body?.code === "consulting_tester_only") return "この画面は、いまは決まった人だけが使えます。";
    if (error.status === 403) return "この画面を見る権限がありません。";
  }
  return "読み込めませんでした。少し待ってから開き直してください。";
}

/// 12 週の応募の記録。直近 4 週は太い枠で分ける（色だけに頼らない）。
function Weekly({ weekly, weeks }: { weekly: number[]; weeks: string[] }) {
  const recentFrom = weekly.length - RECENT_WEEKS;
  return (
    <div className="pro-weeks" aria-label="週ごとの応募の記録">
      {weekly.map((n, i) => (
        <div key={weeks[i] ?? i} className={i >= recentFrom ? "pro-week pro-week-recent" : "pro-week"}>
          <span className="pro-week-day">{weeks[i]}</span>
          <b>{n}</b>
        </div>
      ))}
      <span className="pro-weeks-note">前の 8 週 ｜ 直近 4 週（太枠）</span>
    </div>
  );
}

function Item({ item, weeks, showOwner }: { item: ProactiveItem; weeks: string[]; showOwner: boolean }) {
  return (
    <article className="pro-card">
      <div className="pro-head">
        <h3>
          <Out href={item.deal_url}>{item.company}</Out>
        </h3>
        <span className="pro-meta">
          {item.deal_name}
          {showOwner && `・${item.owner}`}
        </span>
        {item.since && <span className="pro-since">{item.since}</span>}
      </div>
      {item.expires && (
        <p className="pro-expires">
          契約の満了日: <b>{item.expires}</b>・HubSpot のステージ: {item.stage}
        </p>
      )}
      <section className="pro-block">
        <h4>応募の数（HubSpot の応募の記録）</h4>
        <p className="pro-counts">{item.counts}</p>
        <Weekly weekly={item.weekly} weeks={weeks} />
        {item.chance && <p className="pro-chance">{item.chance}</p>}
      </section>
      {item.after && (
        <section className="pro-block">
          <h4>手を打った後の応募</h4>
          <p>{item.after}</p>
        </section>
      )}
      <section className="pro-block">
        <h4>同じ職種・地域の他社（前の 8 週の 1 週あたりを 100% とした直近 4 週）</h4>
        <ul>
          {item.peers.map((p) => (
            <li key={p}>{p}</li>
          ))}
        </ul>
      </section>
      <section className="pro-block">
        <h4>どの求人で減ったか</h4>
        <div className="ask-table-wrap">
          <table className="ask-table pro-listings">
            <thead>
              <tr>
                <th>求人</th>
                <th>媒体</th>
                <th>状態</th>
                <th className="ask-num">応募の記録（前 → 直近）</th>
                <th>媒体の週の数字</th>
              </tr>
            </thead>
            <tbody>
              {item.listings.map((l) => (
                <tr key={l.url}>
                  <th>
                    <Out href={l.url}>{l.label}</Out>
                  </th>
                  <td className="pro-nowrap">{l.media}</td>
                  <td className="pro-nowrap">{l.status}</td>
                  <td className="ask-num">{l.records}</td>
                  <td>{l.media_line ?? "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        {item.listings_more > 0 && (
          <p className="pro-meta">ほかに {num(item.listings_more)} 件の求人（12 週とも応募の記録が 0 件の掲載中の求人など）</p>
        )}
      </section>
      {item.budget && <p className="pro-budget">確かめること: {item.budget}</p>}
      <section className="pro-block">
        <h4>最後に手を打った日（求人の本文の変更・公開）</h4>
        <p>{item.last_action}</p>
      </section>
      <section className="pro-block">
        <h4>最後の連絡（一斉の案内は除く）と次の予定</h4>
        <p>
          {item.contact}
          <br />
          HubSpot の次のアクション: {item.next_action ?? "（入っていない）"}
        </p>
      </section>
    </article>
  );
}

function Ready({ data }: { data: ProactiveResponse }) {
  const openCount = data.open.reduce((n, o) => n + o.items.length, 0);
  return (
    <>
      <div className="pro-summary">
        <span>
          直近 4 週 <b>{data.recent}</b>（その前の 8 週 {data.base}）
        </span>
        <span>
          見た案件 <b>{num(data.checked)}</b>・前の 8 週に 8 件以上 <b>{num(data.eligible)}</b>・急に減った{" "}
          <b>{num(data.dropped)}</b>（手を打っていない {num(openCount)}・手を打った後 {num(data.acted.length)}・満了が近い{" "}
          {num(data.expiring.length)}）
        </span>
        <span>
          {stamp(data.computed_at)} 時点（求人の一覧は {stamp(data.listings_at)}）
        </span>
      </div>
      {data.overall && <p className="pro-overall">{data.overall}</p>}

      <section className="pro-section">
        <h2>手を打っていない案件（{num(openCount)}件）</h2>
        {openCount === 0 && <p className="pro-empty">いまはありません。</p>}
        {data.open.map((o) => (
          <section key={o.name} className="pro-owner">
            <h3 className="pro-owner-name">{o.name}</h3>
            {o.items.map((i) => (
              <Item key={i.deal_id} item={i} weeks={data.weeks} showOwner={false} />
            ))}
          </section>
        ))}
      </section>

      <details className="pro-fold pro-section">
        <summary>
          手を打った後の案件（{num(data.acted.length)}件）。打った日より後の応募を並べています。3 週たっても減ったままなら上に移ります
        </summary>
        {data.acted.map((i) => (
          <Item key={i.deal_id} item={i} weeks={data.weeks} showOwner />
        ))}
      </details>

      <section className="pro-section">
        <h2>満了が近い案件（{num(data.expiring.length)}件。満了日を過ぎたものを含む）</h2>
        {data.expiring.length === 0 && <p className="pro-empty">いまはありません。</p>}
        {data.expiring.map((i) => (
          <Item key={i.deal_id} item={i} weeks={data.weeks} showOwner />
        ))}
      </section>

      <details className="pro-fold pro-section">
        <summary>
          もともと件数が少ない案件（前の 8 週が 4〜7 件で直近 0 件: {num(data.few.length)}件・12 週とも 0 件: {num(data.zero)}件）
        </summary>
        <p className="pro-meta">件数が少ないと、たまたま 0 件の週が続くこともよくあります。数だけを並べています。</p>
        <div className="ask-table-wrap">
          <table className="ask-table">
            <thead>
              <tr>
                <th>担当</th>
                <th>会社（案件）</th>
                <th>応募の記録</th>
              </tr>
            </thead>
            <tbody>
              {data.few.map((f) => (
                <tr key={f.deal_url}>
                  <td>{f.owner}</td>
                  <th>
                    <Out href={f.deal_url}>{f.company}</Out>（{f.deal_name}）
                  </th>
                  <td>{f.counts}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>

      <section className="ask-notes">
        <h2>数え方</h2>
        <ul>
          {data.notes.map((n) => (
            <li key={n}>{n}</li>
          ))}
        </ul>
      </section>
    </>
  );
}

export function ProactiveScreen() {
  const [data, setData] = useState<ProactiveResponse | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    const stop = new AbortController();
    const load = async () => {
      const result = await apiGet<ProactiveResponse>("/api/job-copy/proactive", { signal: stop.signal });
      if (stop.signal.aborted) return;
      if (!result.ok) {
        setError(errorText(result.error));
        return;
      }
      setData(result.data);
      if (result.data.status === "preparing") runWhenDue(stop.signal, PREPARING_RETRY_MS, () => void load());
    };
    void load();
    return () => {
      stop.abort();
    };
  }, []);

  return (
    <main className="ask-page">
      <div className="ask-sheet">
        <p className="ask-nav">
          <a href="/app/job-copy">案件管理へ</a>
        </p>
        <h1>応募が急に減った案件（試し）</h1>
        <p className="pro-lead">
          HubSpot の応募の記録が、前の 8 週より大きく減った案件の知らせです。「落ちた」と決めつけず、件数をそのまま並べています。誰にも送っていません。
        </p>
        {error && <p className="ask-error">{error}</p>}
        {data && data.status !== "ready" && <p className="ask-progress">{data.message}</p>}
        {data?.status === "ready" && <Ready data={data} />}
      </div>
    </main>
  );
}
