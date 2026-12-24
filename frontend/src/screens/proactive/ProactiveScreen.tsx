// /app/proactive: 成績が芳しくない案件と、何をするとよいか（担当ごとに 3 件まで）。
// テスターにだけ返る。読むだけ・送らない。数と文はすべてサーバのコードが作る。
import { useEffect, useState } from "react";
import { apiGet, ApiHttpError, AuthRequiredError, type ApiError } from "../../api/client";
import type { ProactiveCard } from "../../generated/ProactiveCard";
import type { ProactiveOwner } from "../../generated/ProactiveOwner";
import type { ProactiveResponse } from "../../generated/ProactiveResponse";
import { runWhenDue } from "../../shared/preparingRetry";
import { num, Out, stamp } from "../ask/parts";

const PREPARING_RETRY_MS = 20_000;

function errorText(error: ApiError): string {
  if (error instanceof AuthRequiredError) return "ログインが切れています。開き直してログインしてください。";
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown } | null;
    if (body?.code === "consulting_tester_only") return "この画面は、いまは決まった人だけが使えます。";
    if (error.status === 403) return "この画面を見る権限がありません。";
  }
  return "読み込めませんでした。少し待ってから開き直してください。";
}

const GROUND_LABEL = {
  change_effect: "近い他社が変えた後の応募（変えていない他社と同じ週で比べた）",
  numbers: "近い他社との数字の比べ（変えて増えたかは確かめていない）",
  none: "",
} as const;

function Card({ card }: { card: ProactiveCard }) {
  return (
    <article className="pro-card">
      <div className="pro-head">
        <h3>
          <Out href={card.deal_url}>{card.company}</Out>
        </h3>
        <span className="pro-meta">
          {card.deal_name}・{card.occupation}・{card.media}
        </span>
        <span className="pro-since">
          {card.reason}: {card.since}
        </span>
      </div>
      <p className="pro-scope">{card.scope}</p>
      <section className="pro-block">
        <h4>なぜこの案件か</h4>
        <ul>
          {card.why.map((w) => (
            <li key={w}>{w}</li>
          ))}
          {card.other_media && <li>{card.other_media}</li>}
        </ul>
      </section>
      <section className="pro-block">
        <h4>何をするとよいか</h4>
        {card.action ? (
          <p className="pro-action">{card.action}</p>
        ) : (
          <p className="pro-unknown">{card.unknown}</p>
        )}
      </section>
      {card.grounds.length > 0 && (
        <section className="pro-block">
          <h4>そう言える根拠</h4>
          <span className={`pro-kind${card.ground_kind === "numbers" ? " pro-kind-numbers" : ""}`}>
            {GROUND_LABEL[card.ground_kind]}
          </span>
          <ul>
            {card.grounds.map((g) => (
              <li key={g}>{g}</li>
            ))}
          </ul>
          {card.examples.length > 0 && (
            <div className="ask-table-wrap">
              <table className="ask-table">
                <caption>近い他社の例（増えた順）。社内だけ。顧客に見せない</caption>
                <thead>
                  <tr>
                    <th>会社</th>
                    <th>変えたこと</th>
                    <th>変えた日</th>
                    <th className="ask-num">前の 4 週</th>
                    <th className="ask-num">後の 4 週</th>
                  </tr>
                </thead>
                <tbody>
                  {card.examples.map((x) => (
                    <tr key={x.url}>
                      <th>
                        <Out href={x.url}>{x.company}</Out>
                      </th>
                      <td>{x.did}</td>
                      <td>{x.day}</td>
                      <td className="ask-num">{x.before}</td>
                      <td className="ask-num">{x.after}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
      {(card.recent_touch ?? card.next_action) && (
        <p className="pro-block pro-meta">
          {card.recent_touch}
          {card.recent_touch && card.next_action && <br />}
          {card.next_action && `HubSpot の次のアクション: ${card.next_action}`}
        </p>
      )}
      <details>
        <summary>この案件の求人（{num(card.listings.length)}件）と注記</summary>
        <ul>
          {card.listings.map((l) => (
            <li key={l.url}>
              <Out href={l.url}>{l.label}</Out>
            </li>
          ))}
        </ul>
        {card.notes.length > 0 && (
          <ul>
            {card.notes.map((n) => (
              <li key={n}>{n}</li>
            ))}
          </ul>
        )}
      </details>
    </article>
  );
}

function Owner({ owner }: { owner: ProactiveOwner }) {
  return (
    <section className="pro-owner">
      <h2>{owner.name}</h2>
      {owner.cards.map((c) => (
        <Card key={c.deal_id} card={c} />
      ))}
      {owner.more.length > 0 && (
        <details className="pro-fold">
          <summary>ほかに選んだ案件（{num(owner.more.length)}件。担当ごとに 3 件までのため、カードにしていません）</summary>
          <ul>
            {owner.more.map((w) => (
              <li key={w.deal_url}>
                <Out href={w.deal_url}>{w.company}</Out>（{w.deal_name}）— {w.what}
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}

function Ready({ data }: { data: ProactiveResponse }) {
  const judged = data.excluded.filter((x) => !x.reason.startsWith("（判断しない）"));
  const holes = judged.filter((x) => x.deals > 0).reduce((n, x) => n + x.deals, 0);
  const notJudged = data.excluded
    .filter((x) => x.reason.startsWith("（判断しない）"))
    .reduce((n, x) => n + x.deals, 0);
  const withCards = data.owners.filter((o) => o.cards.length > 0 || o.more.length > 0);
  const waiting = data.owners.filter((o) => o.waiting.length > 0);
  const expiring = data.owners.filter((o) => o.expiring.length > 0);
  return (
    <>
      <div className="pro-summary">
        <span>
          比べた 4 週 <b>{data.recent}</b>（その前の 8 週 {data.base}）
        </span>
        <span>
          見た案件 <b>{num(data.checked)}</b>・選んだ <b>{num(data.flagged)}</b>・出した <b>{num(data.shown)}</b>・手を打った直後 <b>{num(data.waiting)}</b>・満了が近い <b>{num(data.expiring)}</b>
        </span>
        <span>
          {stamp(data.computed_at)} 時点（求人の一覧は {stamp(data.listings_at)}）
        </span>
      </div>
      <details className="pro-fold">
        <summary>
          記録の穴で低く見えているだけのため除いた案件 {num(holes)} 件・判断しなかった案件 {num(notJudged)} 件（内訳。職種が 2 つある案件は、2 つの理由に入ることがある）
        </summary>
        <div className="ask-table-wrap">
          <table className="ask-table">
            <thead>
              <tr>
                <th>理由</th>
                <th className="ask-num">案件</th>
                <th className="ask-num">求人</th>
                <th>中身</th>
              </tr>
            </thead>
            <tbody>
              {data.excluded.map((x) => (
                <tr key={x.reason}>
                  <th>{x.reason}</th>
                  <td className="ask-num">{x.deals ? num(x.deals) : "—"}</td>
                  <td className="ask-num">{x.listings ? num(x.listings) : "—"}</td>
                  <td>{x.note}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
      {withCards.length === 0 && <p className="pro-empty">いま出す案件はありません。</p>}
      {withCards.map((o) => (
        <Owner key={o.name} owner={o} />
      ))}
      {expiring.length > 0 && (
        <section className="pro-expiring">
          <h2>契約の満了が 30 日以内のため、提案していない案件（{num(data.expiring)}件）</h2>
          <div className="ask-table-wrap">
            <table className="ask-table">
              <thead>
                <tr>
                  <th>担当</th>
                  <th>会社（案件）</th>
                  <th>満了日</th>
                  <th>HubSpot のステージ</th>
                  <th>選んだ理由</th>
                </tr>
              </thead>
              <tbody>
                {expiring.flatMap((o) =>
                  o.expiring.map((x) => (
                    <tr key={x.deal_url}>
                      <td>{o.name}</td>
                      <th>
                        <Out href={x.deal_url}>{x.company}</Out>（{x.deal_name}）
                      </th>
                      <td>{x.expires}</td>
                      <td>{x.stage}</td>
                      <td>{x.why}</td>
                    </tr>
                  )),
                )}
              </tbody>
            </table>
          </div>
        </section>
      )}
      {data.dropped.length > 0 && (
        <details className="pro-fold">
          <summary>
            HubSpot の応募の記録が前の 8 週より大きく落ちたが、カードにしていない案件（{num(data.dropped.length)}件。理由つき）
          </summary>
          <div className="ask-table-wrap">
            <table className="ask-table">
              <thead>
                <tr>
                  <th>担当</th>
                  <th>会社（案件）</th>
                  <th>応募の記録（前の 8 週 → 直近 4 週）</th>
                  <th>カードにしていない理由</th>
                </tr>
              </thead>
              <tbody>
                {data.dropped.map((x) => (
                  <tr key={x.deal_url}>
                    <td>{x.owner}</td>
                    <th>
                      <Out href={x.deal_url}>{x.company}</Out>（{x.deal_name}）
                    </th>
                    <td>{x.records}</td>
                    <td>{x.reason}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      )}
      {waiting.length > 0 && (
        <details className="pro-fold pro-waiting">
          <summary>手を打った直後のため、今回は出していない案件（{num(data.waiting)}件）</summary>
          <ul>
            {waiting.flatMap((o) =>
              o.waiting.map((w) => (
                <li key={w.deal_url}>
                  {o.name}: <Out href={w.deal_url}>{w.company}</Out>（{w.deal_name}）— {w.what}
                </li>
              )),
            )}
          </ul>
        </details>
      )}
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
    return () => { stop.abort(); };
  }, []);

  return (
    <main className="ask-page">
      <div className="ask-sheet">
        <p className="ask-nav">
          <a href="/app/job-copy">案件管理へ</a>
        </p>
        <h1>先回りの提案（試し）</h1>
        <p className="pro-lead">
          直近 4 週の応募が近い他社の半分以下か、その案件の前の 8 週から大きく落ちた案件を、担当ごとに 3 件まで出します。誰にも送っていません。
        </p>
        {error && <p className="ask-error">{error}</p>}
        {data && data.status !== "ready" && <p className="ask-progress">{data.message}</p>}
        {data?.status === "ready" && <Ready data={data} />}
      </div>
    </main>
  );
}
