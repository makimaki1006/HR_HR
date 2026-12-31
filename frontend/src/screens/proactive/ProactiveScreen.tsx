// /app/proactive: 応募が急に減った案件の知らせ（HubSpot の応募の記録で決める）。
// テスターにだけ返る。読むだけ・送らない。数と文はすべてサーバのコードが作る。
import { Fragment, useEffect, useMemo, useState } from "react";
import {
  apiGet,
  ApiHttpError,
  AuthRequiredError,
  type ApiError,
} from "../../api/client";
import type { ProactiveExpired } from "../../generated/ProactiveExpired";
import type { ProactiveItem } from "../../generated/ProactiveItem";
import type { ProactiveResponse } from "../../generated/ProactiveResponse";
import type { ProactiveWeek } from "../../generated/ProactiveWeek";
import { BackToFlow } from "../../shared/backToFlow";
import { runWhenDue } from "../../shared/preparingRetry";
import { num, Out, stamp } from "../ask/parts";

const PREPARING_RETRY_MS = 20_000;
const ALL = "";

function errorText(error: ApiError): string {
  if (error instanceof AuthRequiredError)
    return "ログインが切れています。開き直してログインしてください。";
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown } | null;
    if (body?.code === "consulting_tester_only")
      return "この画面は、いまは決まった人だけが使えます。";
    if (error.status === 403) return "この画面を見る権限がありません。";
  }
  return "読み込めませんでした。少し待ってから開き直してください。";
}

const PART_LABEL: Record<string, string> = {
  base: "比べる前の 8 週",
  gap: "その後の週",
  recent: "直近 4 週",
  now: "直近 4 週より後",
};

/// 週ごとの応募の記録。比べる前の 8 週は薄い地、直近 4 週は太い枠、今週は点線（色だけに頼らない）。
function Weekly({ weeks }: { weeks: ProactiveWeek[] }) {
  const parts = [...new Set(weeks.map((w) => w.part))];
  return (
    <div>
      <div className="pro-weeks" aria-label="週ごとの応募の記録">
        {weeks.map((w) => (
          <div
            key={w.start}
            className={`pro-week pro-week-${w.part}`}
            title={PART_LABEL[w.part]}
          >
            <span className="pro-week-day">{w.start}</span>
            <b>{w.n}</b>
          </div>
        ))}
      </div>
      <p className="pro-weeks-note">
        {parts.map((p) => (
          <span key={p} className={`pro-key pro-week-${p}`}>
            {PART_LABEL[p]}
          </span>
        ))}
      </p>
    </div>
  );
}

function Detail({ item }: { item: ProactiveItem }) {
  return (
    <div className="pro-detail">
      <p className="pro-meta">
        <Out href={item.deal_url}>{item.deal_name || "HubSpot の取引"}</Out>
        {item.expires && (
          <>
            ・契約の満了日: <b>{item.expires}</b>・HubSpot のステージ:{" "}
            {item.stage}
          </>
        )}
      </p>
      <section className="pro-block">
        <h4>応募の数（HubSpot の応募の記録）</h4>
        <p className="pro-counts">{item.counts}</p>
        {item.anchor && <p className="pro-note">{item.anchor}</p>}
        {item.since && <p>{item.since}</p>}
        <Weekly weeks={item.weeks} />
        {item.this_week && <p className="pro-note">{item.this_week}</p>}
        {item.small && <p className="pro-note">{item.small}</p>}
      </section>
      {item.after && (
        <section className="pro-block">
          <h4>手を打った後の応募</h4>
          <p>{item.after}</p>
        </section>
      )}
      <section className="pro-block">
        <h4>
          同じ職種・地域の他社（前の 8 週の 1 週あたりを 100% とした直近 4 週）
        </h4>
        {item.peers.length === 0 ? (
          <p className="pro-note">比べられる他社がありません。</p>
        ) : (
          <ul>
            {item.peers.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        )}
      </section>
      <section className="pro-block">
        <h4>どの求人で減ったか</h4>
        <div className="ask-table-wrap pro-inner">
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
          <p className="pro-note">
            ほかに {num(item.listings_more)} 件の求人（12 週とも応募の記録が 0
            件の掲載中の求人など）
          </p>
        )}
      </section>
      {item.budget && <p className="pro-budget">確かめること: {item.budget}</p>}
      <section className="pro-block">
        <h4>最後に手を打った日（求人の本文の変更・公開）</h4>
        <p>{item.last_action}</p>
      </section>
      <section className="pro-block">
        <h4>
          最後の連絡（メールを含む。年末年始などの案内と、応募のお知らせは除く）と次の予定
        </h4>
        <p>
          {item.contact}
          <br />
          HubSpot の次のアクション: {item.next_action ?? "（入っていない）"}
        </p>
      </section>
    </div>
  );
}

/// 1 案件 1 行の表。行の頭のボタンを押すと、その下に詳しい中身が開く（はじめは畳む）。
function Table({
  items,
  withExpiry,
}: {
  items: ProactiveItem[];
  withExpiry?: boolean;
}) {
  const [open, setOpen] = useState<Set<string>>(new Set());
  const toggle = (id: string) => {
    setOpen((s) => {
      const next = new Set(s);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };
  const cols = withExpiry ? 8 : 7;
  return (
    <div className="ask-table-wrap pro-table-wrap">
      <table className="ask-table pro-rows">
        <thead>
          <tr>
            <th>会社</th>
            <th>担当</th>
            <th className="ask-num">応募 前の 8 週 → 直近 4 週</th>
            <th>いつから</th>
            <th>他社との比べ</th>
            <th>最後に手を打った日</th>
            <th>次の予定</th>
            {withExpiry && <th>満了日</th>}
          </tr>
        </thead>
        <tbody>
          {items.map((i) => {
            const shown = open.has(i.deal_id);
            return (
              <Fragment key={i.deal_id}>
                <tr className={shown ? "pro-row pro-row-open" : "pro-row"}>
                  <th>
                    <button
                      type="button"
                      className="pro-toggle"
                      aria-expanded={shown}
                      onClick={() => {
                        toggle(i.deal_id);
                      }}
                    >
                      <span aria-hidden="true">{shown ? "▼" : "▶"}</span>{" "}
                      {i.company}
                    </button>
                  </th>
                  <td className="pro-nowrap">{i.owner}</td>
                  <td className="ask-num">
                    {i.row.counts}
                    <small>前 {i.row.period}</small>
                    {i.small && <small>件数が少ない</small>}
                    {i.row.no_live && <small>掲載中の求人が無い</small>}
                  </td>
                  <td className="pro-nowrap">{i.row.since ?? "はっきりしない"}</td>
                  <td>{i.row.peer ?? "—"}</td>
                  <td>
                    <span className="pro-nowrap">
                      {i.row.last_action ?? "記録なし"}
                    </span>
                    {i.row.reason && (
                      <small className="pro-reason">{i.row.reason}</small>
                    )}
                  </td>
                  <td>{i.row.next_action ?? "（入っていない）"}</td>
                  {withExpiry && (
                    <td className="pro-nowrap">{i.row.expires ?? "—"}</td>
                  )}
                </tr>
                {shown && (
                  <tr className="pro-detail-row">
                    <td colSpan={cols}>
                      <Detail item={i} />
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/// 満了日が過ぎたままの案件。急に減った案件には印を付け、押すと中身が開く。
function ExpiredTable({ rows }: { rows: ProactiveExpired[] }) {
  const [open, setOpen] = useState<string | null>(null);
  return (
    <div className="ask-table-wrap pro-table-wrap">
      <table className="ask-table pro-rows">
        <thead>
          <tr>
            <th>会社</th>
            <th>担当</th>
            <th>応募の記録</th>
            <th>満了日</th>
            <th>HubSpot のステージ</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((e) => {
            const shown = open === e.deal_id;
            return (
              <Fragment key={e.deal_id}>
                <tr className="pro-row">
                  <th>
                    {e.item ? (
                      <button
                        type="button"
                        className="pro-toggle"
                        aria-expanded={shown}
                        onClick={() => {
                          setOpen(shown ? null : e.deal_id);
                        }}
                      >
                        <span aria-hidden="true">{shown ? "▼" : "▶"}</span>{" "}
                        {e.company}
                        <span className="pro-mark">応募が急に減った</span>
                      </button>
                    ) : (
                      <Out href={e.deal_url}>{e.company}</Out>
                    )}
                  </th>
                  <td className="pro-nowrap">{e.owner}</td>
                  <td>{e.counts}</td>
                  <td className="pro-nowrap">{e.expires}</td>
                  <td>{e.stage}</td>
                </tr>
                {shown && e.item && (
                  <tr className="pro-detail-row">
                    <td colSpan={5}>
                      <Detail item={e.item} />
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function Ready({ data }: { data: ProactiveResponse }) {
  const [owner, setOwner] = useState(ALL);
  const owners = useMemo(() => {
    const names = new Set<string>();
    data.open.forEach((o) => names.add(o.name));
    [...data.acted, ...data.expiring, ...data.long].forEach((i) =>
      names.add(i.owner),
    );
    data.expired.forEach((e) => names.add(e.owner));
    data.few.forEach((f) => names.add(f.owner));
    return [...names].sort(
      (a, b) =>
        Number(a.startsWith("（")) - Number(b.startsWith("（")) ||
        a.localeCompare(b, "ja"),
    );
  }, [data]);
  const mine = (name: string) => owner === ALL || owner === name;
  const open = data.open.filter((o) => mine(o.name)).flatMap((o) => o.items);
  const acted = data.acted.filter((i) => mine(i.owner));
  const expiring = data.expiring.filter((i) => mine(i.owner));
  const long = data.long.filter((i) => mine(i.owner));
  const expired = data.expired.filter((e) => mine(e.owner));
  const expiredDropped = expired.filter((e) => e.item).length;
  const few = data.few.filter((f) => mine(f.owner));
  return (
    <>
      <div className="pro-summary">
        <span>
          直近 4 週 <b>{data.recent}</b>（その前の 8 週 {data.base}）
        </span>
        <span>
          見た案件 <b>{num(data.checked)}</b>・前の 8 週に 8 件以上{" "}
          <b>{num(data.eligible)}</b>・急に減った <b>{num(data.dropped)}</b>
        </span>
        <span>
          {stamp(data.computed_at)} 時点（求人の一覧は {stamp(data.listings_at)}
          ）
        </span>
      </div>
      {data.overall && <p className="pro-overall">{data.overall}</p>}
      <label className="pro-filter">
        担当で絞る{" "}
        <select
          value={owner}
          onChange={(e) => {
            setOwner(e.target.value);
          }}
        >
          <option value={ALL}>全員</option>
          {owners.map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
      </label>

      <section className="pro-section">
        <h2>
          手を打ってから 3 週たった・打っていない案件（{num(open.length)}件）
        </h2>
        <p className="pro-note">
          会社名を押すと、週ごとの数・どの求人で減ったか・最後の連絡（メールを含む）が開きます。「前の
          8
          週」の期間は行ごとに違います（減る前の週と比べ続けている案件があるため）。
        </p>
        {open.length === 0 ? (
          <p className="pro-empty">いまはありません。</p>
        ) : (
          <Table items={open} />
        )}
      </section>

      <section className="pro-section">
        <h2>手を打った後の案件（{num(acted.length)}件）</h2>
        <p className="pro-note">
          打った日から 3
          週たっても減ったままなら、別の欄に移ります。移る先は、行を開いた「手を打った後の応募」に書いています。
        </p>
        {acted.length === 0 ? (
          <p className="pro-empty">いまはありません。</p>
        ) : (
          <Table items={acted} />
        )}
      </section>

      <section className="pro-section">
        <h2>満了 30 日以内の案件（{num(expiring.length)}件）</h2>
        {expiring.length === 0 ? (
          <p className="pro-empty">いまはありません。</p>
        ) : (
          <Table items={expiring} withExpiry />
        )}
      </section>

      <details className="pro-fold pro-section">
        <summary>
          減ってから 12 週を過ぎても減ったままの案件（{num(long.length)}件）
        </summary>
        <p className="pro-note">
          減る前の 8 週と比べ続けています（26 週まで）。
        </p>
        {long.length === 0 ? (
          <p className="pro-empty">いまはありません。</p>
        ) : (
          <Table items={long} />
        )}
      </details>

      <details className="pro-fold pro-section">
        <summary>
          満了日を過ぎた契約（{num(expired.length)}
          件。うち応募が急に減った {num(expiredDropped)}件）
        </summary>
        <p className="pro-note">
          満了日が古いままになっている案件です。日付を直すと上の欄で見ます。
        </p>
        <ExpiredTable rows={expired} />
      </details>

      <details className="pro-fold pro-section">
        <summary>
          もともと件数が少ない案件（前の 8 週が 4〜7 件で直近 0 件:{" "}
          {num(few.length)}件・12 週とも 0 件: 全員で {num(data.zero)}件）
        </summary>
        <p className="pro-note">
          件数が少ないので、偶然のこともあります。数だけを並べています。
        </p>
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
              {few.map((f) => (
                <tr key={f.deal_id}>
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
  // 朝の知らせのリンクから開いたとき: その担当（ユニットの人）の分だけを読む。
  const scope = new URLSearchParams(window.location.search).get("owner");
  const [data, setData] = useState<ProactiveResponse | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    const stop = new AbortController();
    const load = async () => {
      const result = await apiGet<ProactiveResponse>(
        `/api/job-copy/proactive${scope ? `?owner=${encodeURIComponent(scope)}` : ""}`,
        { signal: stop.signal },
      );
      if (stop.signal.aborted) return;
      if (!result.ok) {
        setError(errorText(result.error));
        return;
      }
      setData(result.data);
      if (result.data.status === "preparing")
        runWhenDue(stop.signal, PREPARING_RETRY_MS, () => void load());
    };
    void load();
    return () => {
      stop.abort();
    };
  }, [scope]);

  return (
    <main className="ask-page">
      <div className="ask-sheet pro-sheet">
        <p className="ask-nav">
          <BackToFlow />
          <a href="/app/job-copy">案件管理へ</a>
        </p>
        <h1>応募が急に減った案件（試し）</h1>
        <p className="pro-lead">
          HubSpot の応募の記録が、前の 8
          週より大きく減った案件の知らせです。「落ちた」と決めつけず、件数をそのまま並べています。誰にも送っていません。
        </p>
        {error && <p className="ask-error">{error}</p>}
        {data?.message && (
          <p className="ask-progress">{data.message}</p>
        )}
        {scope && (
          <p className="pro-note">
            担当で絞って出しています。「見た案件」などの全体の数は、絞る前の数です。{" "}
            <a href="/app/proactive">全員の分を見る</a>
          </p>
        )}
        {data?.status === "ready" && !data.message && <Ready data={data} />}
      </div>
    </main>
  );
}
