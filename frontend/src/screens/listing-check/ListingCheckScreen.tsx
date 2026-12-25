// /app/listing-check: 求人チェック。HRハッカーと AirWork に掲載中の求人の、給与の入力の誤り・最低賃金・記載の誤りを一覧にする。
// データは GET /api/listing-check/salary（案件管理と同じ条件の人にだけ返る。読み取りのみ）。
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  apiGet,
  apiPost,
  ApiHttpError,
  AuthRequiredError,
  type ApiError,
  type ApiResult,
} from "../../api/client";
import type { SalaryCheckFinding } from "../../generated/SalaryCheckFinding";
import type { SalaryCheckResponse } from "../../generated/SalaryCheckResponse";
import { FixesView } from "./FixesView";

type View = "fixes" | "now";
function viewFromUrl(): View {
  return new URLSearchParams(window.location.search).get("view") === "now"
    ? "now"
    : "fixes";
}

/** 全件を読むので、最初の 1 回は時間がかかる。 */
const LOAD_TIMEOUT_MS = 180_000;
/** AirWork の求人ページを確かめている間、結果を読み直す間隔。 */
const PENDING_POLL_MS = 20_000;

function fetchCheck(
  fresh: boolean,
  signal?: AbortSignal,
): Promise<ApiResult<SalaryCheckResponse>> {
  return apiGet<SalaryCheckResponse>(
    `/api/listing-check/salary${fresh ? "?fresh=1" : ""}`,
    {
      timeoutMs: LOAD_TIMEOUT_MS,
      ...(signal ? { signal } : {}),
    },
  );
}

/** 「直した」「問題ない」（巡回のシートの「チェックの記録」と共有。シートで付けても同じ）。 */
export type CheckState = "直した" | "問題ない" | "";
export interface CheckMark {
  state: CheckState;
  at: string;
  by: string;
}
interface ChecksResponse {
  checks: {
    media: string;
    listing_id: string;
    category: string;
    state: CheckState;
    at: string;
    by: string;
  }[];
  /** シートで付けた対応を記録に移せていないときに出す文。 */
  warning: string | null;
}
export function checkKey(
  media: string,
  listingId: string,
  category: string,
): string {
  return `${media}|${listingId}|${category}`;
}
type SetCheck = (f: SalaryCheckFinding, state: CheckState) => void;

type Tier = "strong" | "mismatch" | "text" | "unknown";

export function tierOf(severity: string): Tier {
  if (severity === "strong") return "strong";
  if (severity === "unknown") return "unknown";
  if (severity === "text") return "text";
  return "mismatch";
}

export interface ListingGroup {
  listingId: string;
  mediaLabel: string;
  mediaId: string;
  mediaUrl: string | null;
  hubspotUrl: string;
  name: string;
  prefecture: string;
  items: SalaryCheckFinding[];
}

/** 指摘を求人ごとにまとめる（応答の並び＝強い順を保つ）。 */
export function groupByListing(findings: SalaryCheckFinding[]): ListingGroup[] {
  const byId = new Map<string, ListingGroup>();
  for (const f of findings) {
    let group = byId.get(f.listing_id);
    if (!group) {
      group = {
        listingId: f.listing_id,
        mediaLabel: f.media_label,
        mediaId: f.media_id,
        mediaUrl: f.media_url,
        hubspotUrl: f.hubspot_url,
        name: f.name,
        prefecture: f.prefecture,
        items: [],
      };
      byId.set(f.listing_id, group);
    }
    group.items.push(f);
  }
  return [...byId.values()];
}

function formatTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const parts = new Intl.DateTimeFormat("ja-JP", {
    timeZone: "Asia/Tokyo",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  }).formatToParts(d);
  const get = (type: string): string =>
    parts.find((p) => p.type === type)?.value ?? "";
  return `${get("year")}/${get("month")}/${get("day")} ${get("hour")}:${get("minute")}`;
}

function errorMessage(error: ApiError): string {
  if (error instanceof AuthRequiredError)
    return "ログインの期限が切れました。ログインし直してください。";
  if (error instanceof ApiHttpError) {
    if (error.status === 403)
      return "会社の Google アカウントでログインすると見られます。";
    if (error.status === 503)
      return "HubSpot が混み合っています。少し待ってから、もう一度読み込んでください。";
  }
  return "求人を読み込めませんでした。少し待ってから、もう一度読み込んでください。";
}

function CheckBoxes({
  f,
  mark,
  onSet,
}: {
  f: SalaryCheckFinding;
  mark: CheckMark | undefined;
  onSet: SetCheck | null;
}) {
  const state = mark?.state ?? "";
  const toggle = (s: Exclude<CheckState, "">) => {
    onSet?.(f, state === s ? "" : s);
  };
  return (
    <span className="lc-checks">
      {(["直した", "問題ない"] as const).map((s) => (
        <label key={s}>
          <input
            type="checkbox"
            checked={state === s}
            disabled={onSet === null}
            onChange={() => {
              toggle(s);
            }}
          />
          {s}
        </label>
      ))}
      {mark && mark.state !== "" && (
        <span className="lc-check-by">
          {mark.by}・{mark.at}
        </span>
      )}
    </span>
  );
}

function Rows({
  groups,
  tier,
  checks,
  onSet,
}: {
  groups: ListingGroup[];
  tier: Tier;
  checks: Map<string, CheckMark>;
  onSet: SetCheck | null;
}) {
  return (
    <table className={`lc-table lc-table-${tier}`}>
      <thead>
        <tr>
          <th scope="col">求人</th>
          <th scope="col">見つかったこと</th>
          <th scope="col">開く</th>
        </tr>
      </thead>
      <tbody>
        {groups.map((g) => (
          <tr key={g.listingId}>
            <td className="lc-listing">
              <div className="lc-name">
                {g.name === "" ? "（案件名なし）" : g.name}
              </div>
              <div className="lc-sub">
                {g.prefecture === "" ? "都道府県なし" : g.prefecture}
                <span aria-hidden="true">・</span>
                {g.mediaLabel} 求人ID {g.mediaId}
              </div>
            </td>
            <td>
              <ul className="lc-items">
                {g.items.map((f, i) => (
                  <li key={`${f.category}-${String(i)}`}>
                    <span className={`lc-tag lc-tag-${tierOf(f.severity)}`}>
                      {f.category_label}
                    </span>
                    <span className="lc-detail">{f.detail}</span>
                    <CheckBoxes
                      f={f}
                      mark={checks.get(
                        checkKey(f.media_label, f.listing_id, f.category_label),
                      )}
                      onSet={onSet}
                    />
                  </li>
                ))}
              </ul>
            </td>
            <td className="lc-links">
              {g.mediaUrl !== null && (
                <a href={g.mediaUrl} target="_blank" rel="noreferrer">
                  {g.mediaLabel}
                </a>
              )}
              <a href={g.hubspotUrl} target="_blank" rel="noreferrer">
                HubSpot
              </a>
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function ListingCheckScreen() {
  const [data, setData] = useState<SalaryCheckResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [view, setView] = useState<View>(viewFromUrl);
  const switchView = (v: View): void => {
    setView(v);
    const url = new URL(window.location.href);
    if (v === "now") url.searchParams.set("view", "now");
    else url.searchParams.delete("view");
    window.history.replaceState(null, "", url);
  };
  const [category, setCategory] = useState<string>("");
  const [checks, setChecks] = useState<Map<string, CheckMark>>(new Map());
  const [checksReady, setChecksReady] = useState(false);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [onlyOpen, setOnlyOpen] = useState(false);

  // 「直した」「問題ない」は巡回のシートと共有。シートで付けた分もここに出る。
  useEffect(() => {
    const controller = new AbortController();
    void apiGet<ChecksResponse>("/api/listing-check/checks", {
      signal: controller.signal,
    }).then((result) => {
      if (controller.signal.aborted) return;
      if (result.ok) {
        setChecks(
          new Map(
            result.data.checks.map((c) => [
              checkKey(c.media, c.listing_id, c.category),
              { state: c.state, at: c.at, by: c.by },
            ]),
          ),
        );
        setChecksReady(true);
        setCheckError(result.data.warning);
      } else {
        setCheckError(
          "「直した」「問題ない」の記録を読めませんでした。いまは付けられません。",
        );
      }
    });
    return () => {
      controller.abort();
    };
  }, []);

  const setCheck = useCallback<SetCheck>((f, state) => {
    const key = checkKey(f.media_label, f.listing_id, f.category_label);
    let before: CheckMark | undefined;
    setChecks((prev) => {
      before = prev.get(key);
      const next = new Map(prev);
      next.set(key, { state, at: "保存中…", by: "" });
      return next;
    });
    setCheckError(null);
    void apiPost<{ ok: boolean; at: string; by: string }>(
      "/api/listing-check/checks",
      {
        media: f.media_label,
        listing_id: f.listing_id,
        category: f.category_label,
        state,
        company: f.name,
        detail: f.detail,
      },
    ).then((result) => {
      setChecks((prev) => {
        const next = new Map(prev);
        if (result.ok)
          next.set(key, { state, at: result.data.at, by: result.data.by });
        else if (before) next.set(key, before);
        else next.delete(key);
        return next;
      });
      if (!result.ok)
        setCheckError(
          "保存できませんでした。少し待ってから、もう一度付けてください。",
        );
    });
  }, []);

  // 読み直して無くなった区分で絞ったままにすると、指摘があるのに 0 件に見えるので外す
  const showData = useCallback((next: SalaryCheckResponse) => {
    setData(next);
    setCategory((current) =>
      next.counts.some((c) => c.category === current) ? current : "",
    );
  }, []);

  const apply = useCallback((result: ApiResult<SalaryCheckResponse>) => {
    if (result.ok) showData(result.data);
    else setError(errorMessage(result.error));
    setLoading(false);
  }, [showData]);

  // 今の求人の点検は HubSpot を全件読むので、そのタブを開いたときだけ読む
  useEffect(() => {
    if (view !== "now" || data !== null) return;
    const controller = new AbortController();
    void fetchCheck(false, controller.signal).then((result) => {
      if (!controller.signal.aborted) apply(result);
    });
    return () => {
      controller.abort();
    };
  }, [apply, view, data]);

  // AirWork の求人ページは 1 秒に 1 件ずつ確かめるので、終わるまで結果を読み直す。
  const pending = data?.airwork_pending ?? 0;
  useEffect(() => {
    if (pending === 0 || loading) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      void fetchCheck(false, controller.signal).then((result) => {
        if (!controller.signal.aborted && result.ok) showData(result.data);
      });
    }, PENDING_POLL_MS);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [data, pending, loading, showData]);

  const reload = (): void => {
    setLoading(true);
    setError(null);
    void fetchCheck(true).then(apply);
  };

  const shown = useMemo(
    () =>
      data === null
        ? []
        : data.findings.filter(
            (f) =>
              (category === "" || f.category === category) &&
              (!onlyOpen ||
                (checks.get(
                  checkKey(f.media_label, f.listing_id, f.category_label),
                )?.state ?? "") === ""),
          ),
    [data, category, onlyOpen, checks],
  );
  const tiers = useMemo(() => {
    const pick = (tier: Tier): ListingGroup[] =>
      groupByListing(shown.filter((f) => tierOf(f.severity) === tier));
    return {
      strong: pick("strong"),
      mismatch: pick("mismatch"),
      text: pick("text"),
      unknown: pick("unknown"),
    };
  }, [shown]);
  const total = (tier: Tier): number =>
    data === null
      ? 0
      : data.counts
          .filter((c) => tierOf(c.severity) === tier)
          .reduce((sum, c) => sum + c.count, 0);

  return (
    <div className="lc-page">
      <div className="lc-sheet">
        <nav className="lc-nav" aria-label="求人チェック">
          <a href="/">← ダッシュボード</a>
        </nav>
        <header className="lc-header">
          <div>
            <h1>求人チェック</h1>
            <p className="lc-lead">
              {view === "fixes"
                ? "HRハッカー・AirWork・ブルル・アイデムの直すところと、その対応"
                : "HRハッカーと AirWork に掲載中の求人の、給与の入力・最低賃金・記載の誤り（いまの HubSpot の値）"}
            </p>
          </div>
          {view === "now" && (
            <button
              type="button"
              className="lc-reload"
              disabled={loading}
              onClick={reload}
            >
              {loading ? "読み込み中…" : "最新にする"}
            </button>
          )}
        </header>
        <div className="fx-tabs" role="tablist" aria-label="表示の切り替え">
          <button
            type="button"
            role="tab"
            aria-selected={view === "fixes"}
            onClick={() => {
              switchView("fixes");
            }}
          >
            修正箇所（巡回の結果）
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={view === "now"}
            onClick={() => {
              switchView("now");
            }}
          >
            いまの求人の点検
          </button>
        </div>
        {view === "fixes" ? (
          <FixesView />
        ) : (
          <>
            {data !== null && (
              <p className="lc-meta">
                {formatTime(data.checked_at)} 時点
                <span aria-hidden="true">｜</span>
                HubSpot で公開中 {data.total_listings.toLocaleString(
                  "ja-JP",
                )}{" "}
                件（HRハッカー {data.hrh_listings.toLocaleString("ja-JP")}{" "}
                件・AirWork {data.airwork_listings.toLocaleString("ja-JP")}{" "}
                件）のうち指摘あり{" "}
                {data.flagged_listings.toLocaleString("ja-JP")} 件
                <span aria-hidden="true">｜</span>
                最低賃金：{data.min_wage_source}
              </p>
            )}

            {data !== null &&
              (data.ended_listings > 0 || data.unconfirmed_listings > 0) && (
                <p className="lc-meta">
                  {data.ended_listings > 0 && (
                    <>
                      求人ページが無くなっていた {data.ended_listings}{" "}
                      件は、掲載が終わったものとして除いています。
                    </>
                  )}
                  {data.unconfirmed_listings > 0 && (
                    <>
                      求人ページを開けず、掲載中かを確かめられなかった求人が{" "}
                      {data.unconfirmed_listings} 件含まれます。
                    </>
                  )}
                </p>
              )}

            {data !== null && data.airwork_listings === 0 && (
              <p className="lc-meta">
                AirWork の求人の本文がまだ HubSpot に入っていないため、AirWork
                の求人は点検していません。
              </p>
            )}

            {data !== null && data.airwork_pending > 0 && (
              <p className="lc-meta" role="status">
                AirWork の求人ページを順に確かめています（残り{" "}
                {data.airwork_pending}{" "}
                件）。掲載が終わっていた求人は、確かめ終わると一覧から外れます。
              </p>
            )}

            {error !== null && (
              <p className="lc-error" role="alert">
                {error}
              </p>
            )}
            {data === null && loading && (
              <p className="lc-loading" role="status">
                掲載中の求人を読んでいます。1 分ほどかかることがあります。
              </p>
            )}

            {data !== null && (
              <>
                <section className="lc-summary" aria-label="件数">
                  <div className="lc-figure lc-figure-strong">
                    <span className="lc-figure-label">桁の誤り・最低賃金</span>
                    <strong>{total("strong")}</strong>
                    <span className="lc-figure-unit">件</span>
                  </div>
                  <div className="lc-figure lc-figure-mismatch">
                    <span className="lc-figure-label">本文との食い違い</span>
                    <strong>{total("mismatch")}</strong>
                    <span className="lc-figure-unit">件</span>
                  </div>
                  <div className="lc-figure lc-figure-text">
                    <span className="lc-figure-label">記載の誤り</span>
                    <strong>{total("text")}</strong>
                    <span className="lc-figure-unit">件</span>
                  </div>
                  <div className="lc-figure lc-figure-unknown">
                    <span className="lc-figure-label">判断できないもの</span>
                    <strong>{total("unknown")}</strong>
                    <span className="lc-figure-unit">件</span>
                  </div>
                </section>

                <div
                  className="lc-filter"
                  role="group"
                  aria-label="区分で絞り込む"
                >
                  <button
                    type="button"
                    aria-pressed={category === ""}
                    onClick={() => {
                      setCategory("");
                    }}
                  >
                    すべて
                  </button>
                  {data.counts.map((c) => (
                    <button
                      key={c.category}
                      type="button"
                      aria-pressed={category === c.category}
                      onClick={() => {
                        setCategory(c.category);
                      }}
                    >
                      {c.label}
                      <span className="lc-filter-count">{c.count}</span>
                    </button>
                  ))}
                </div>

                <div className="lc-check-bar">
                  <label>
                    <input
                      type="checkbox"
                      checked={onlyOpen}
                      onChange={(e) => {
                        setOnlyOpen(e.target.checked);
                      }}
                    />
                    まだ手を付けていない指摘だけ出す
                  </label>
                  <span className="lc-note">
                    「直した」「問題ない」は巡回のシート（修正箇所
                    一覧）と同じ記録です。どちらで付けても両方に出ます。
                  </span>
                  {checkError !== null && (
                    <span className="lc-error" role="alert">
                      {checkError}
                    </span>
                  )}
                </div>

                {data.findings.length === 0 && (
                  <p className="lc-empty">指摘はありません。</p>
                )}

                {tiers.strong.length > 0 && (
                  <section className="lc-section lc-section-strong">
                    <h2>桁の誤り・最低賃金</h2>
                    <p className="lc-note">
                      額の桁が給与の種類と合わないもの、時給に直すと都道府県の最低賃金を下回るもの。
                    </p>
                    <Rows
                      groups={tiers.strong}
                      tier="strong"
                      checks={checks}
                      onSet={checksReady ? setCheck : null}
                    />
                  </section>
                )}

                {tiers.mismatch.length > 0 && (
                  <section className="lc-section lc-section-mismatch">
                    <h2>本文との食い違い</h2>
                    <p className="lc-note">
                      入力した額と、給与補足の文に書いた額が違うもの。AirWork
                      は、固定残業代の「あり／なし」と給与の詳細の文が合わないもの。
                    </p>
                    <Rows
                      groups={tiers.mismatch}
                      tier="mismatch"
                      checks={checks}
                      onSet={checksReady ? setCheck : null}
                    />
                  </section>
                )}

                {tiers.text.length > 0 && (
                  <section className="lc-section lc-section-text">
                    <h2>記載の誤り</h2>
                    <p className="lc-note">
                      書きかけの語、文字化け、金額の書き間違い、空の欄、題名・キャッチコピーと入力した給与の食い違い、年間休日の食い違い。
                    </p>
                    <Rows
                      groups={tiers.text}
                      tier="text"
                      checks={checks}
                      onSet={checksReady ? setCheck : null}
                    />
                  </section>
                )}

                {tiers.unknown.length > 0 && (
                  <details className="lc-section lc-section-unknown">
                    <summary>
                      判断できないもの（
                      {tiers.unknown.reduce(
                        (sum, g) => sum + g.items.length,
                        0,
                      )}{" "}
                      件）
                    </summary>
                    <p className="lc-note">
                      働く時間や日数が分からず、最低賃金と比べられなかった求人。
                    </p>
                    <Rows
                      groups={tiers.unknown}
                      tier="unknown"
                      checks={checks}
                      onSet={checksReady ? setCheck : null}
                    />
                  </details>
                )}
              </>
            )}
          </>
        )}
      </div>
    </div>
  );
}
