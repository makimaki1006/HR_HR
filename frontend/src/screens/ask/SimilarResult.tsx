import type { ConditionState } from "../../generated/ConditionState";
import type { SimilarAnswer } from "../../generated/SimilarAnswer";
import type { SimilarStats } from "../../generated/SimilarStats";
import { Notes, num, Out, PagedTable, stamp } from "./parts";

const STATE: Record<ConditionState, string> = {
  used: "使った",
  relaxed: "外した",
  unknown: "この取引の値が分からず、使っていない",
};
const rate = (v: number | null) => (v === null ? "—" : `${v.toFixed(2)}件`);
const yen = (v: number | null) => (v === null ? "—" : `${num(Math.round(v))}円`);
const pct = (v: number | null, digits = 0) => (v === null ? "—" : `${v.toFixed(digits)}%`);

export function SimilarResult({ data }: { data: SimilarAnswer }) {
  if (!data.deal_id) return null;
  const lines: [string, (s: SimilarStats) => string][] = [
    ["会社 / 求人", (s) => `${num(s.companies)} / ${num(s.listings)}`],
    ["掲載の延べ週数", (s) => num(s.weeks)],
    [
      "会社ごとの真ん中の値（4週）",
      (s) =>
        s === data.stats
          ? `${rate(s.company_median)}（8週以上掲載の ${num(s.median_companies)}社）`
          : "—",
    ],
    ["応募が最多の 1 社を除いた値（4週）", (s) => rate(s.without_top)],
    [
      "最多の 1 社の応募の割合",
      (s) => (s.top_company ? `${pct(s.top_share_pct)}（${s.top_company}）` : "—"),
    ],
    ["全部を合わせた値（4週）", (s) => rate(s.per4w)],
    ["応募が 1 件以上あった求人", (s) => pct(s.with_applications_pct)],
    [
      "表示 / クリック / 応募",
      (s) => `${num(s.impressions)} / ${num(s.clicks)} / ${num(s.applications)}`,
    ],
    ["クリックのうち応募になった割合", (s) => pct(s.application_rate_pct, 2)],
    ["クリック 1 回の費用", (s) => yen(s.yen_per_click)],
    ["応募 1 件の費用", (s) => yen(s.yen_per_application)],
  ];
  const columns: [string, SimilarStats][] = [
    [data.enough ? "近い他社" : "近い他社（少なくて使えない）", data.stats],
    ["この取引", data.own],
    ...(data.own_other.listings > 0
      ? ([[`この取引（${data.other_media}）`, data.own_other]] as [string, SimilarStats][])
      : []),
    ...(data.same_corporation.listings > 0
      ? ([["同じ会社の別の契約", data.same_corporation]] as [string, SimilarStats][])
      : []),
  ];
  return (
    <>
      <section className="ask-basis">
        <h2>比べた取引と条件</h2>
        <ul>
          <li>
            取引: <Out href={data.deal_url}>{data.deal_name || data.company}</Out>
            {data.owner && `（担当 ${data.owner}）`}
          </li>
          <li>
            期間: {data.from}〜{data.to}（52週）、媒体: {data.media}
          </li>
          <li>求人・契約は {stamp(data.listings_at)} 時点の一覧</li>
        </ul>
        <div className="ask-table-wrap">
          <table className="ask-table ask-sum">
            <caption>近さの条件（仮の決まり）</caption>
            <thead>
              <tr>
                <th scope="col">条件</th>
                <th scope="col">この取引の値</th>
                <th scope="col">使ったか</th>
              </tr>
            </thead>
            <tbody>
              {data.conditions.map((c) => (
                <tr key={c.name}>
                  <th scope="row">{c.name}</th>
                  <td>{c.value}</td>
                  <td>{STATE[c.state]}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
      <div className="ask-table-wrap">
        <table className="ask-table ask-sum">
          <caption>実績（4週 = 求人 1 つを 4 週間出したときの応募の数）</caption>
          <thead>
            <tr>
              <th scope="col">項目</th>
              {columns.map(([name]) => (
                <th scope="col" key={name}>{name}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {lines.map(([name, show]) => (
              <tr key={name}>
                <th scope="row">{name}</th>
                {columns.map(([column, stats]) => (
                  <td className="ask-num" key={column}>{stats.listings > 0 ? show(stats) : "—"}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="ask-table-wrap">
        <table className="ask-table ask-sum">
          <caption>
            条件のゆるめ方。他社が 5 社以上かつ 20 求人以上になった所で止める
          </caption>
          <thead>
            <tr>
              <th scope="col">外した条件（上から順に足す）</th>
              <th scope="col">会社 / 求人</th>
              <th scope="col">会社ごとの真ん中の値</th>
              <th scope="col">最多の 1 社を除いた値</th>
            </tr>
          </thead>
          <tbody>
            {data.steps.map((s) => (
              <tr key={s.relaxed} className={s.adopted ? "ask-adopted" : undefined}>
                <th scope="row">
                  {s.relaxed}
                  {s.adopted && "（ここで止めた）"}
                </th>
                <td className="ask-num">
                  {num(s.stats.companies)} / {num(s.stats.listings)}
                </td>
                <td className="ask-num">{rate(s.stats.company_median)}</td>
                <td className="ask-num">{rate(s.stats.without_top)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {data.rows.length > 0 && (
        <PagedTable
          caption={`比べた他社の求人 ${num(data.rows.length)}件。応募の多い順`}
          rows={data.rows}
          head={
            <tr>
              <th scope="col">会社</th>
              <th scope="col">求人</th>
              <th scope="col">勤務地</th>
              <th scope="col">雇用形態・給与の下限</th>
              <th scope="col">掲載週</th>
              <th scope="col">表示</th>
              <th scope="col">クリック</th>
              <th scope="col">応募</th>
              <th scope="col">費用</th>
            </tr>
          }
          render={(r) => (
            <tr key={r.id}>
              <td>
                <Out href={r.deal_url}>{r.company}</Out>
                {!r.active && <small>契約終了</small>}
              </td>
              <td>
                <Out href={r.url}>{r.occupation ?? "（職種なし）"}</Out>
              </td>
              <td>{r.place ?? "—"}</td>
              <td>
                {r.employment ?? "—"}
                <small>{r.pay ?? "給与不明"}</small>
              </td>
              <td className="ask-num">{num(r.weeks)}</td>
              <td className="ask-num">{num(r.impressions)}</td>
              <td className="ask-num">{num(r.clicks)}</td>
              <td className="ask-num">{num(r.applications)}</td>
              <td className="ask-num">{yen(r.cost_yen)}</td>
            </tr>
          )}
        />
      )}
      <Notes items={data.notes} />
    </>
  );
}
