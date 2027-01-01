import { useEffect, useRef, useState } from "react";
import { apiGet } from "../../api/client";
import { hiddenPromises } from "../../shared/hiddenPromises";
import { ownerParams } from "./OwnerTodo";
import { backoff, runWhenDue } from "../../shared/preparingRetry";
import {
  updateJobCopyQuery,
  useJobCopySearch,
  navigateJobCopy,
} from "./navigation";
import { CompanyView } from "./CompanyView";
import { RiskDetail, detailRow, jobsHref } from "./ConsultantRisk";
import { yen } from "./homeModel";
import type { CustomerData, CustomerDeal, CustomerIndex } from "./houjinModel";
import {
  customerFilters,
  customerPresets,
  filterCustomers,
  filterKeys,
  presetQuery,
  sitesOf,
  sumKnown,
} from "./houjinModel";
import {
  AcrossCharts,
  CpaCharts,
  Figure,
  MonthlyCharts,
  movementOption,
  chartOption,
  monthlyFigureCount,
  cpaFigureCount,
  acrossFigureCount,
} from "./HoujinCharts";
import { OutLink } from "./Pressable";
import { ChoiceSwitch } from "./StatusSwitch";
import { InfoTip } from "./InfoTip";
import { formatDateJst } from "./format";
import "./home.css";
import "./houjin.css";
export interface HoujinResponse {
  status: string;
  index: CustomerIndex[];
  default_houjin: string | null;
  selected_houjin: string | null;
  customer: CustomerData | null;
  companies: { id: string; name: string | null }[];
  linkage: { total: number; unmatched: number };
}
/** 畳んでいる間は中身を作らない。開いたときに図を描く（ECharts を閉じた領域で初期化しない） */
function Fold({
  summary,
  id,
  children,
}: {
  summary: string;
  id?: string;
  children: React.ReactNode;
}) {
  const [open, setOpen] = useState(false);
  return (
    <details
      className="hj-fold"
      id={id}
      onToggle={(e) => {
        setOpen(e.currentTarget.open);
      }}
    >
      <summary>{summary}</summary>
      {open && children}
    </details>
  );
}
export function HoujinView() {
  const search = useJobCopySearch();
  const query = new URLSearchParams(search);
  const ownerQuery = ownerParams(search);
  const requested = query.get("houjin") ?? "";
  const [loaded, setLoaded] = useState<{
    scope: string;
    value: HoujinResponse;
  } | null>(null);
  const [extraDeal, setExtraDeal] = useState<{
    id: string;
    name: string;
    scope: string;
  } | null>(null);
  const [error, setError] = useState(false);
  const [reload, setReload] = useState(0);
  const scope = `${ownerQuery}&houjin=${encodeURIComponent(requested)}`;
  useEffect(() => {
    const ctl = new AbortController();
    const wait = backoff(2000);
    const load = async () => {
      const r = await apiGet<HoujinResponse>(`/api/job-copy/houjin?${scope}`, {
        signal: ctl.signal,
        timeoutMs: 120_000,
      });
      if (ctl.signal.aborted) return;
      if (!r.ok) {
        setError(true);
        return;
      }
      setError(false);
      setLoaded({ scope, value: r.data });
      if (r.data.status === "preparing")
        runWhenDue(ctl.signal, wait(), () => {
          void load();
        });
    };
    void load();
    return () => {
      ctl.abort();
    };
  }, [scope, reload]);
  const ready =
    loaded?.scope === scope && loaded.value.status === "ready"
      ? loaded.value
      : null;
  const rows = filterCustomers(ready?.index ?? [], query);
  const matchesSelection = rows.some((r) => r.houjin === ready?.selected_houjin);
  const firstMatch = rows[0]?.houjin;
  /** 利用者が選んだ顧客（URL で開いたものを含む）。これと違う顧客を出しているときは、並びの先頭を自動で選んでいる。 */
  const [userChosen, setUserChosen] = useState<string | null>(() =>
    new URLSearchParams(window.location.search).get("houjin"),
  );
  useEffect(() => {
    if (ready && !matchesSelection && firstMatch) {
      updateJobCopyQuery({ houjin: firstMatch, houjin_site: null, risk_deal: null }, "replace");
    }
  }, [ready, matchesSelection, firstMatch]);
  const showingAuto =
    !!ready?.selected_houjin && ready.selected_houjin !== userChosen;
  const sortLabel =
    ({ ltv: "これまでの売上が大きい順", deals: "案件が多い順", name: "顧客名順" } as Record<string, string>)[
      query.get("houjin_sort") ?? "ltv"
    ] ?? "これまでの売上が大きい順";
  /** 一覧の社名を押したら、読み込み後に下の詳細へ移る。 */
  const scrollAfterLoad = useRef<string | null>(null);
  const data = matchesSelection ? ready?.customer : null;
  const deals = data?.deals ?? [];
  const [selection, setSelection] = useState<{
    houjin: string;
    excluded: string[];
  }>({ houjin: "", excluded: [] });
  const excluded =
    selection.houjin === ready?.selected_houjin ? selection.excluded : [];
  const toggle = (id: string) => {
    setSelection({
      houjin: ready?.selected_houjin ?? "",
      excluded: excluded.includes(id)
        ? excluded.filter((x) => x !== id)
        : [...excluded, id],
    });
  };
  const sites = sitesOf(deals);
  const site =
    sites.find((s) => s.key === query.get("houjin_site")) ??
    [...sites].sort((a, b) => b.lastStart.localeCompare(a.lastStart))[0];
  const siteDeals = site?.rows ?? [];
  const siteIds = new Set(siteDeals.map((d) => d.deal_id));
  const selected =
    deals.find((d) => d.deal_id === query.get("risk_deal")) ??
    (matchesSelection && extraDeal?.scope === scope && extraDeal.id === query.get("risk_deal")
      ? { deal_id: extraDeal.id, name: extraDeal.name }
      : null);
  const kpiHref = `/consulting#research/customer${ready?.selected_houjin ? `?houjin=${encodeURIComponent(ready.selected_houjin)}` : ""}`;
  const figureCount = data
    ? data.monthly
        .filter((m) => siteIds.has(m.deal_id))
        .reduce((n, m) => n + monthlyFigureCount(m), 0) +
      1 +
      cpaFigureCount(data, siteDeals) +
      acrossFigureCount(
        data,
        deals.filter((d) => !excluded.includes(d.deal_id)),
      ) +
      1
    : 0;
  const choose = (houjin: string, scroll = false) => {
    setUserChosen(houjin);
    // 選んだ顧客がすぐ見えるよう、顧客の一覧は畳む。
    setListOpen(false);
    scrollAfterLoad.current = scroll ? houjin : null;
    updateJobCopyQuery({ houjin, houjin_site: null, risk_deal: null });
  };
  const loadedHoujin = data?.customer ? ready?.selected_houjin : null;
  useEffect(() => {
    if (loadedHoujin && scrollAfterLoad.current === loadedHoujin) {
      scrollAfterLoad.current = null;
      document.getElementById("hj-customer")?.scrollIntoView({ block: "start" });
    }
  }, [loadedHoujin]);
  const [showEnded, setShowEnded] = useState(false);
  /** 顧客の一覧（数百社）は初めは畳み、選んだ顧客の中身を先に見せる。探す・絞るときは開く。 */
  const [listOpen, setListOpen] = useState(false);
  const activeDeals = deals.filter((d) => d.is_active);
  const endedCount = deals.length - activeDeals.length;
  const hasConditions =
    filterKeys.some((k) => (query.get(`houjin_${k}`) ?? "") !== "") ||
    (query.get("houjin_search") ?? "") !== "";
  const pickedIndex = ready?.index.find((r) => r.houjin === ready.selected_houjin);
  const open = (id: string) => {
    updateJobCopyQuery({ risk_deal: id });
  };
  const dealTable = (items: CustomerDeal[], label = "契約の系列") => (
    <div className="hj-scroll hj-scroll-tall">
      <table aria-label={label}>
        <thead>
          <tr>
            {[
              "案件",
              "ステージ",
              "事業所",
              "種別",
              "開始〜満了",
              "継続回数",
              "金額",
              "応募",
              "面接",
              "採用",
              "状態",
            ].map((t, i) => (
              <th key={t} className={i >= 5 && i <= 9 ? "hj-num" : undefined}>{t}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {items.map((d) => (
            <tr
              key={d.deal_id}
              onClick={(e) => {
                if (!(e.target as HTMLElement).closest("button,a"))
                  open(d.deal_id);
              }}
            >
              <th>
                <button
                  className="jc-go"
                  onClick={() => {
                    open(d.deal_id);
                  }}
                >
                  {d.name || "案件名未登録"}
                </button>
              </th>
              <td className="hj-stage">{d.stage}</td>
              <td className="hj-nowrap">{d.site_name || "事業所未登録"}</td>
              <td className="hj-nowrap">{d.kind}</td>
              <td className="hj-nowrap">
                {formatDateJst(d.start, "—")}〜{formatDateJst(d.expiration, "—")}
              </td>
              <td className="hj-num">{d.renewal_no ?? "—"}</td>
              <td className="hj-num">{yen(d.amount)}</td>
              <td className="hj-num">{d.oubo?.toLocaleString("ja-JP") ?? "—"}</td>
              <td className="hj-num">{d.mensetu?.toLocaleString("ja-JP") ?? "—"}</td>
              <td className="hj-num">{d.syoudaku?.toLocaleString("ja-JP") ?? "—"}</td>
              <td className={d.is_active ? "hj-nowrap hj-active" : "hj-nowrap hj-ended"}>
                {d.is_active ? "稼働中" : "終了"}
                {d.right_censored && "・未確定"}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
  return (
    <div className="jc-page">
      <main className="jh-home hj-main" id="job-details">
        <header className="jh-head">
          <h1>法人管理</h1>
          <button
            className="jc-button"
            onClick={() => {
              setReload((n) => n + 1);
            }}
          >
            再読み込み
          </button>
        </header>
        {error && (
          <p role="alert">
            顧客を読み込めませんでした。再読み込みしてください。
          </p>
        )}
        {!ready && !error && (
          <p role="status">
            {loaded?.value.status === "failed"
              ? "顧客を取得できませんでした。"
              : "顧客を読み込んでいます…"}
          </p>
        )}
        {ready && (
          <>
            <section aria-label="顧客の選択" className="hj-picker">
              <div className="hj-controls">
                <label>
                  顧客を選ぶ
                  <select
                    value={matchesSelection ? ready.selected_houjin ?? "" : ""}
                    onChange={(e) => {
                      choose(e.target.value);
                    }}
                  >
                    <option value="">顧客を選ぶ</option>
                    {rows.map((r) => (
                      <option key={r.houjin} value={r.houjin}>
                        {r.name}（案件{r.deals ?? "—"}・追加契約を含む / 事業所{r.sites ?? "—"}）
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  顧客の検索
                  <input
                    value={query.get("houjin_search") ?? ""}
                    onChange={(e) => {
                      setListOpen(true);
                      updateJobCopyQuery(
                        { houjin_search: e.target.value || null },
                        "replace",
                      );
                    }}
                  />
                </label>
                <label>
                  並び
                  <select
                    value={query.get("houjin_sort") ?? "ltv"}
                    onChange={(e) => {
                      updateJobCopyQuery(
                        { houjin_sort: e.target.value },
                        "replace",
                      );
                    }}
                  >
                    <option value="ltv">これまでの売上が大きい順</option>
                    <option value="deals">案件が多い順</option>
                    <option value="name">顧客名順</option>
                  </select>
                </label>
              </div>
              <div className="hj-controls hj-presets" role="group" aria-label="よく使う条件">
                {customerPresets.map((p) => {
                  const pressed = filterKeys.every(
                    (k) =>
                      (query.get(`houjin_${k}`) ?? "") === (p.values[k] ?? ""),
                  );
                  return (
                    <button
                      key={p.label}
                      type="button"
                      className="jc-chip"
                      aria-pressed={pressed}
                      onClick={() => {
                        setListOpen(true);
                        updateJobCopyQuery(
                          presetQuery(pressed ? {} : p.values),
                          "replace",
                        );
                      }}
                    >
                      {p.label}
                    </button>
                  );
                })}
              </div>
              <details className="hj-fold" id="hj-conditions">
                <summary>条件で絞る</summary>
                <div className="hj-cond-grid">
                  {customerFilters.map(([key, , label, unit]) => (
                    <label key={key} className="hj-cond">
                      <span className="hj-cond-label">{label}</span>
                      <input
                        type="number"
                        min="0"
                        step="any"
                        aria-label={`${label}の下限`}
                        value={query.get(`houjin_${key}`) ?? ""}
                        onChange={(e) => {
                          updateJobCopyQuery(
                            { [`houjin_${key}`]: e.target.value || null },
                            "replace",
                          );
                        }}
                      />
                      <span className="hj-cond-unit">{unit}以上</span>
                      {key === "sites" && (
                        <>
                          <input
                            type="number"
                            min="0"
                            aria-label="事業所数の上限"
                            value={query.get("houjin_sites_max") ?? ""}
                            onChange={(e) => {
                              updateJobCopyQuery(
                                { houjin_sites_max: e.target.value || null },
                                "replace",
                              );
                            }}
                          />
                          <span className="hj-cond-unit">事業所以下</span>
                        </>
                      )}
                    </label>
                  ))}
                </div>
                <div className="hj-controls">
                  {(
                    [
                      ["active", "稼働中だけ"],
                      ["focus", "重点顧客だけ"],
                    ] as const
                  ).map(([key, label]) => (
                    <ChoiceSwitch
                      key={key}
                      label={label}
                      value={query.get(`houjin_${key}`) === "1" ? "on" : "off"}
                      onChange={(value) => {
                        updateJobCopyQuery(
                          { [`houjin_${key}`]: value === "on" ? "1" : null },
                          "replace",
                        );
                      }}
                      options={[
                        { key: "off", label: "すべて" },
                        { key: "on", label },
                      ]}
                    />
                  ))}
                  <InfoTip className="jc-infotip-left" iconFirst label="条件の見方">
                    <p>月額は案件のうちいちばん大きい額、継続の回数はいちばん長く続いた事業所の回数です。空欄の条件は使いません。</p>
                  </InfoTip>
                </div>
              </details>
              <p role="status" className="hj-count-line">
                条件に合う {rows.length}社 ／ 全{ready.index.length}社
                {hasConditions && (
                  <button
                    type="button"
                    className="jc-button"
                    onClick={() => {
                      updateJobCopyQuery(
                        { ...presetQuery({}), houjin_search: null },
                        "replace",
                      );
                    }}
                  >
                    条件を戻す
                  </button>
                )}
              </p>
              {customerFilters.map(([key, field, label]) =>
                query.get(`houjin_${key}`) &&
                ready.index.some((r) => r[field] === null) ? (
                  <p key={key}>
                    {label}が不明：
                    {ready.index.filter((r) => r[field] === null).length}社
                  </p>
                ) : null,
              )}
              <details
                className="hj-customer-list"
                open={listOpen}
                onToggle={(e) => {
                  setListOpen(e.currentTarget.open);
                }}
              >
                <summary>顧客の一覧（{rows.length}社）</summary>
                <div className="hj-scroll">
                  <table aria-label="顧客の一覧">
                    <thead>
                      <tr>
                        {[
                          "顧客",
                          "案件（追加契約を含む）",
                          "事業所",
                          "従業員数",
                          "月額（最大）",
                          "これまでの売上",
                          "最長の継続回数",
                          "応募",
                          "面接",
                          "承諾",
                          "稼働中",
                          "最終満了",
                        ].map((t, i) => (
                          <th key={t} className={i >= 1 && i <= 10 ? "hj-num" : undefined}>{t}</th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {rows.map((r) => (
                        <tr
                          key={r.houjin}
                          className={r.houjin === ready.selected_houjin && matchesSelection ? "hj-current" : undefined}
                          aria-current={r.houjin === ready.selected_houjin && matchesSelection ? "true" : undefined}
                        >
                          <th>
                            <button
                              type="button"
                              className="jc-go"
                              onClick={() => {
                                choose(r.houjin, true);
                              }}
                            >
                              {r.name}
                            </button>
                          </th>
                          <td className="hj-num">{r.deals ?? "—"}</td>
                          <td className="hj-num">{r.sites ?? "—"}</td>
                          <td className="hj-num">{r.kigyouzentaininzuu?.toLocaleString("ja-JP") ?? "—"}</td>
                          <td className="hj-num">{yen(r.monthly_amount_max)}</td>
                          <td className="hj-num">{yen(r.ltv)}</td>
                          <td className="hj-num">{r.max_renewal_no ?? "—"}</td>
                          <td className="hj-num">{r.oubo_total?.toLocaleString("ja-JP") ?? "—"}</td>
                          <td className="hj-num">{r.mensetu_total?.toLocaleString("ja-JP") ?? "—"}</td>
                          <td className="hj-num">{r.syoudaku_total?.toLocaleString("ja-JP") ?? "—"}</td>
                          <td className="hj-num">{r.active ?? "—"}</td>
                          <td className="hj-nowrap">{formatDateJst(r.last_expiration, "—")}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </details>
            </section>
            {!rows.length && <p role="status">条件に合う顧客がありません</p>}
            {showingAuto && data?.customer && (
              <p className="hj-auto-note">
                {ready.selected_houjin === ready.default_houjin
                  ? "案件がいちばん多い顧客を表示しています。"
                  : `一覧の並び（${sortLabel}）の先頭の顧客を表示しています。`}
                ほかの顧客は上の「顧客を選ぶ」か、一覧の社名を押してください。
              </p>
            )}
            {data?.customer && (
              <>
                <section aria-label="顧客の数字" id="hj-customer" className="hj-card">
                  <div className="hj-card-head">
                    <h2>{data.customer.name}</h2>
                    <a className="jc-go" href={kpiHref}><span aria-hidden="true">→ </span>コンサルKPIの画面で他の顧客と比べる</a>
                  </div>
                  <div className="hj-kpis">
                    {(
                      [
                        [
                          "案件（追加契約を除く）",
                          `${String(deals.length)}件`,
                          pickedIndex?.deals != null && pickedIndex.deals !== deals.length
                            ? `追加契約を含むと${String(pickedIndex.deals)}件`
                            : null,
                        ],
                        [
                          "稼働中（追加契約を除く）",
                          `${String(activeDeals.length)}件`,
                          pickedIndex?.active != null && pickedIndex.active !== activeDeals.length
                            ? `追加契約を含むと${String(pickedIndex.active)}件`
                            : null,
                        ],
                        ["事業所", `${String(data.customer.sites ?? "—")}事業所`, null],
                        [
                          "これまでの売上（追加契約を除く）",
                          yen(sumKnown(deals, (d) => d.amount)),
                          data.customer.ltv !== sumKnown(deals, (d) => d.amount)
                            ? `追加契約を含むと${yen(data.customer.ltv)}`
                            : null,
                        ],
                        [
                          "いちばん長く続いた事業所の継続回数",
                          data.customer.max_renewal_no == null
                            ? "—"
                            : `${String(data.customer.max_renewal_no)}回`,
                          null,
                        ],
                        [
                          "最終満了",
                          formatDateJst(
                            deals.reduce(
                              (m, d) => (d.expiration > m ? d.expiration : m),
                              "",
                            ),
                            "—",
                          ),
                          data.customer.last_expiration !==
                          deals
                            .map((d) => d.expiration)
                            .sort()
                            .at(-1)
                            ? `追加契約を含むと${formatDateJst(data.customer.last_expiration, "不明")}`
                            : null,
                        ],
                      ] as const
                    ).map(([label, value, sub]) => (
                      <div key={label}>
                        <span>{label}</span>
                        <strong>{value}</strong>
                        {sub && <small>{sub}</small>}
                      </div>
                    ))}
                  </div>
                  <div className="hj-kpi-note">
                    <InfoTip className="jc-infotip-left" iconFirst label="数え方">
                      <p>案件・これまでの売上・最終満了は、追加契約を除いた契約で数えています。上の一覧と顧客を選ぶ欄の案件の数は、追加契約を含みます。</p>
                      <p>継続回数は、事業所ごとに契約が続いた回数のうち、いちばん長いものです。</p>
                    </InfoTip>
                  </div>
                </section>
                <section id="hj-site" className="hj-card">
                  <h2>事業所</h2>
                  <div className="hj-site-pick">
                  <label>
                    事業所を選ぶ
                    <select
                      value={site?.key ?? ""}
                      onChange={(e) => {
                        updateJobCopyQuery({ houjin_site: e.target.value });
                      }}
                    >
                      {sites.map((s) => (
                        <option key={s.key} value={s.key}>
                          {s.name}（契約{s.rows.length}件）
                        </option>
                      ))}
                    </select>
                  </label>
                  <p>
                    顧客の{deals.length}件のうち、この事業所の{siteDeals.length}件
                    {!query.get("houjin_site") && "（最新の契約がある事業所）"}
                  </p>
                  </div>
                  <h3>契約の系列</h3>
                  {dealTable(siteDeals)}
                  <Figure
                    title="契約の連なり"
                    id="hj-contracts"
                    onDealClick={open}
                    note="案件ごとの開始日と満了日。線にマウスを置くと案件名と期間が出ます。"
                    height={Math.max(160, siteDeals.length * 22 + 56)}
                    option={{
                      ...chartOption([], []),
                      // 凡例は縦の軸の案件名と同じなので出さない。案件名は軸と tooltip で読む。
                      legend: { show: false },
                      grid: { left: 12, right: 28, top: 12, bottom: 28, containLabel: true },
                      tooltip: {
                        trigger: "item",
                        confine: true,
                        formatter: (p: { dataIndex: number; seriesIndex: number }) => {
                          const d = siteDeals[p.seriesIndex];
                          return d
                            ? `${d.name.replace(/[&<>"']/g, (c) => `&#${String(c.charCodeAt(0))};`)}<br/>${formatDateJst(d.start, "—")}〜${formatDateJst(d.expiration, "—")}`
                            : "";
                        },
                      },
                      xAxis: {
                        type: "time",
                        axisLabel: {
                          formatter: (value: number) =>
                            new Date(value).toLocaleDateString("ja-JP", {
                              year: "numeric",
                              month: "numeric",
                            }),
                        },
                      },
                      yAxis: {
                        type: "category",
                        data: siteDeals.map((d) => d.name),
                        axisLabel: { interval: 0, fontSize: 11 },
                      },
                      series: siteDeals.map((d, i) => ({
                        name: d.name,
                        type: "line",
                        data: [
                          { value: [d.start, i], dealId: d.deal_id },
                          { value: [d.expiration, i], dealId: d.deal_id },
                        ],
                        symbolSize: 8,
                      })),
                    }}
                  />
                </section>
                <Fold summary={`分析の図と事業所の比較（図${String(figureCount)}点）`} id="hj-analysis">
                <section>
                  <h2>事業所の比較</h2>
                  <p className="jh-note">
                    金額と採用は値がある契約の合計。括弧内は採用の値がある契約数。
                  </p>
                  <div className="hj-scroll">
                    <table aria-label="事業所の比較">
                      <thead>
                        <tr>
                          {[
                            "事業所",
                            "契約",
                            "稼働中",
                            "最長の継続回数",
                            "金額の合計",
                            "採用の合計",
                            "最初の開始",
                            "最後の満了",
                          ].map((t, i) => (
                            <th key={t} className={i >= 1 && i <= 5 ? "hj-num" : undefined}>{t}</th>
                          ))}
                        </tr>
                      </thead>
                      <tbody>
                        {sites.map((s) => (
                          <tr key={s.key}>
                            <th>
                              <button
                                className="jc-go"
                                onClick={() => {
                                  updateJobCopyQuery({ houjin_site: s.key });
                                }}
                              >
                                {s.name}
                              </button>
                            </th>
                            <td className="hj-num">{s.rows.length}</td>
                            <td className="hj-num">{s.rows.filter((d) => d.is_active).length}</td>
                            <td className="hj-num">
                              {Math.max(
                                0,
                                ...s.rows.map((d) => d.renewal_no ?? 0),
                              )}
                            </td>
                            <td className="hj-num">{yen(sumKnown(s.rows, (d) => d.amount))}</td>
                            <td className="hj-num">
                              {sumKnown(s.rows, (d) => d.syoudaku) ?? "—"}（
                              {s.rows.filter((d) => d.syoudaku !== null).length}
                              件）
                            </td>
                            <td className="hj-nowrap">
                              {formatDateJst(
                                s.rows
                                  .map((d) => d.start)
                                  .filter(Boolean)
                                  .sort()[0],
                                "—",
                              )}
                            </td>
                            <td className="hj-nowrap">
                              {formatDateJst(
                                s.rows
                                  .map((d) => d.expiration)
                                  .filter(Boolean)
                                  .sort()
                                  .at(-1),
                                "—",
                              )}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </section>
                <section>
                  <div className="hj-site-details" id="hj-site-details">
                    <div>
                      {" "}
                      <h3>応募・面接・採用の推移</h3>
                      {data.monthly
                        .filter((m) => siteIds.has(m.deal_id))
                        .map((mm) => (
                          <MonthlyCharts key={mm.deal_id} mm={mm} data={data} />
                        ))}
                    </div>
                    <aside>
                      {" "}
                      <h3>こちらの動き</h3>
                      <p className="jh-note">接触はMTGと60秒超の通話。</p>
                      <div className="hj-scroll">
                        <table aria-label="接触と担当交代">
                          <thead>
                            <tr>
                              <th>案件</th>
                              <th>接触日</th>
                              <th>担当の交代</th>
                            </tr>
                          </thead>
                          <tbody>
                            {siteDeals.map((d) => (
                              <tr key={d.deal_id}>
                                <th>{d.name}</th>
                                <td>
                                  {data.contacts
                                    .find((c) => c.deal_id === d.deal_id)
                                    ?.dates.map((date) => formatDateJst(date, date)).join("、") ?? "記録なし"}
                                </td>
                                <td>
                                  {data.handover
                                    .filter((h) => h.deal_id === d.deal_id)
                                    .map(
                                      (h) =>
                                        `${formatDateJst(h.date, h.date)} ${h.from} → ${h.to}（${h.reflected || "反映状況不明"}）`,
                                    )
                                    .join("、") || "記録なし"}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                      <Figure
                        title="接触と担当交代の推移"
                        id="hj-movement"
                        height={190}
                        option={movementOption(data, siteDeals)}
                        onDealClick={open}
                      />
                      <h3>MTGの履歴</h3>
                      <div className="hj-scroll">
                        <table aria-label="MTGの履歴" className="hj-mtg-table">
                          <thead>
                            <tr>
                              {[
                                "開催日",
                                "案件",
                                "リスク判定",
                                "約束",
                                "懸念",
                                "前向きな話",
                                "次回予定",
                                "抽出",
                              ].map((t) => (
                                <th key={t}>{t}</th>
                              ))}
                            </tr>
                          </thead>
                          <tbody>
                            {data.mtgs
                              .filter((m) => siteIds.has(m.deal_id))
                              .map((m, i) => (
                                <tr key={i}>
                                  <td>{formatDateJst(m.date, m.date)}</td>
                                  <th>
                                    <button
                                      className="jc-go"
                                      onClick={() => {
                                        open(m.deal_id);
                                      }}
                                    >
                                      {
                                        deals.find(
                                          (d) => d.deal_id === m.deal_id,
                                        )?.name
                                      }
                                    </button>
                                  </th>
                                  <td>{m.risk || "—"}</td>
                                  {m.text_hidden === true ? (
                                    <td colSpan={4}>
                                      {hiddenPromises(m.promises)}
                                    </td>
                                  ) : (
                                    <>
                                      <td>{m.todo || "—"}</td>
                                      <td>{m.concern || "—"}</td>
                                      <td>{m.positive || "—"}</td>
                                      <td>{m.next || "—"}</td>
                                    </>
                                  )}
                                  <td>{m.extracted ? "済" : "未"}</td>
                                </tr>
                              ))}
                          </tbody>
                        </table>
                      </div>
                    </aside>
                  </div>
                  <h3>採用単価の推移</h3>
                  <CpaCharts data={data} deals={siteDeals} prefix="hj-site" />
                </section>
                <section>
                  <h2>事業所をまたいだ図</h2>
                  <h3>図に入れる案件</h3>
                  <div className="hj-controls">
                    <button
                      className="jc-button"
                      onClick={() => {
                        setSelection({
                          houjin: ready.selected_houjin ?? "",
                          excluded: [],
                        });
                      }}
                    >
                      全部選ぶ
                    </button>
                    <button
                      className="jc-button"
                      onClick={() => {
                        setSelection({
                          houjin: ready.selected_houjin ?? "",
                          excluded: deals.map((d) => d.deal_id),
                        });
                      }}
                    >
                      全部外す
                    </button>
                  </div>
                  <div className="hj-picks">
                    {deals.map((d) => (
                      <label key={d.deal_id}>
                        <input
                          type="checkbox"
                          checked={!excluded.includes(d.deal_id)}
                          onChange={() => {
                            toggle(d.deal_id);
                          }}
                        />
                        {d.name}・{d.site_name}・{yen(d.amount)}
                      </label>
                    ))}
                  </div>
                  <p>
                    全{deals.length}件中{deals.length - excluded.length}
                    件を図に表示
                  </p>
                  <AcrossCharts
                    data={data}
                    deals={deals.filter((d) => !excluded.includes(d.deal_id))}
                  />
                </section>
                <section>
                  <h2>重点顧客の内訳</h2>
                  <Figure
                    title="全担当の重点顧客"
                    id="hj-focus"
                    height={210}
                    option={{
                      animation: false,
                      tooltip: { trigger: "item" },
                      legend: { type: "scroll", top: 0 },
                      series: [
                        {
                          type: "pie",
                          radius: ["35%", "60%"],
                          center: ["50%", "60%"],
                          label: { formatter: "{b}：{c}社" },
                          data: [
                            { name: "重点顧客", value: data.focus.n_focus },
                            {
                              name: "その他",
                              value: data.focus.n_display - data.focus.n_focus,
                            },
                          ],
                        },
                      ],
                    }}
                  />
                  <p>
                    {data.customer.focus ? "重点顧客" : "通常の顧客"}：
                    {data.customer.focus_why.join(" ／ ") || "該当する条件なし"}
                  </p>
                  <p>
                    表示対象 {data.focus.n_display}社中 {data.focus.n_focus}社
                    ／ 全{data.focus.n_houjin}顧客中 {data.focus.n_focus_all}社
                  </p>
                  <p>
                    月額30万円以上 {data.focus.monthly_over_300k}社 ／
                    従業員1,000人以上 {data.focus.enterprise}社 ／ 事業所3つ以上{" "}
                    {data.focus.multi_site}社
                  </p>
                  <p className="jh-note">
                    条件は重複。表示対象には追加契約のみの
                    {data.focus.n_display_option_only}
                    社を含み、全顧客の集計は追加契約のみの
                    {data.focus.n_houjin_option_only}社を除く。
                  </p>
                </section>
                </Fold>
                <section className="hj-card">
                  <h2>案件と求人</h2>
                  {endedCount > 0 && activeDeals.length > 0 && (
                    <div className="hj-ended-toggle">
                      <ChoiceSwitch
                        label="表に出す案件"
                        value={showEnded ? "all" : "active"}
                        onChange={(value) => {
                          setShowEnded(value === "all");
                        }}
                        options={[
                          { key: "active", label: "稼働中だけ", count: activeDeals.length },
                          { key: "all", label: `終了した案件も出す（${String(endedCount)}件）` },
                        ]}
                      />
                    </div>
                  )}
                  {showEnded || !endedCount || !activeDeals.length
                    ? dealTable(deals, "案件と求人の案件")
                    : dealTable(activeDeals, "案件と求人の案件")}

                  {ready.companies.map((company) => (
                    <div key={company.id} className="hj-company">
                      {/^\d+$/.test(data.meta.hubspot_portal_id ?? "") && (
                        <p className="hj-company-out">
                          <OutLink
                            href={`https://app.hubspot.com/contacts/${data.meta.hubspot_portal_id ?? ""}/record/0-2/${company.id}`}
                            name="HubSpotで会社を開く"
                          />
                        </p>
                      )}
                      <CompanyView
                        embedded
                        company={{
                          id: company.id,
                          name: company.name ?? data.customer?.name ?? "",
                        }}
                        billingByJob={{}}
                        onName={Boolean}
                        onOpenDeal={(d) => {
                          setExtraDeal({ ...d, scope });
                          open(d.id);
                        }}
                        onOpenListing={(job) => {
                          navigateJobCopy(
                            new URL(
                              jobsHref(
                                search,
                                job.listingDealIds?.[0] ?? "",
                                job.hubspotId ?? job.id,
                              ),
                              window.location.origin,
                            ),
                          );
                        }}
                      />
                    </div>
                  ))}
                  {!ready.companies.length && (
                    <p>結び付く会社が見つかりませんでした。</p>
                  )}
                </section>
                <p className="jh-note">
                  集計日 {formatDateJst(data.meta.today, data.meta.today)} ／ 取得元{" "}
                  {formatDateJst(data.meta.source_as_of, data.meta.source_as_of ?? "不明")} ／ 案件 {deals.length}
                  件・稼働中 {deals.filter((d) => d.is_active).length}件
                </p>
              </>
            )}
            {rows.length > 0 && !data && <p role="status">顧客を読み込んでいます…</p>}
            <p className="jh-note">
              会社との結び付き：{ready.linkage.total}顧客中{" "}
              {ready.linkage.unmatched}顧客が未確認
            </p>
            {selected && (
              <RiskDetail
                key={selected.deal_id}
                row={detailRow(
                  selected.deal_id,
                  selected.name,
                  data?.customer?.name,
                )}
                onClose={() => {
                  updateJobCopyQuery({ risk_deal: null });
                }}
                onSaved={() => {
                  setReload((n) => n + 1);
                }}
              />
            )}
          </>
        )}
      </main>
    </div>
  );
}
