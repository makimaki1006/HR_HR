// 求人チェックの「修正箇所」: 巡回の結果（HRハッカー・AirWork は週 1 回、ブルル・アイデムは毎朝）の直すところを、担当ごとに並べる。
// データは GET /api/listing-check/fixes（巡回のシートの「修正箇所 一覧」と「チェックの記録」）。
// 「直した」「問題ない」はシートと同じ記録に残る（POST /api/listing-check/checks）。
import { useCallback, useEffect, useMemo, useState } from "react";
import { apiGet, apiPost, ApiHttpError } from "../../api/client";

type State = "直した" | "問題ない" | "";

interface FixRow {
  owner: string;
  company: string;
  media: string;
  listing_id: string;
  category: string;
  detail: string;
  status: string;
  severity: string;
  first_seen: string;
  job_id: string;
  title: string;
  page: string;
  state: State;
  at: string;
  by: string;
  /** 顧客とのやり取りから作った直し方（毎朝 9 時以降。まだ作っていない・指摘の内容が変わったときは null）。 */
  hint: FixHint | null;
}
interface FixHint {
  confidence: string;
  how: string;
  value: string;
  basis: string[];
  related: { date: string; kind: string; line: string }[];
  made: string;
  has_deal: boolean;
  /** 引用と要約を外したか（その案件の担当と管理者だけが見られる。D281）。 */
  text_hidden?: boolean;
}
interface FixesResponse {
  made: string;
  rows: FixRow[];
  /** 記録に移せていない・一覧が古いなど、止まっているときに出す文。 */
  warnings: string[];
}

const MEDIA = ["HRハッカー", "AirWork", "ブルル", "アイデム"] as const;
const NO_OWNER = "（担当なし）";

function keyOf(r: FixRow): string {
  return `${r.media}|${r.listing_id}|${r.category}`;
}

function counts(rows: FixRow[]): { open: number; done: number; fine: number } {
  let open = 0;
  let done = 0;
  let fine = 0;
  for (const r of rows) {
    if (r.state === "直した") done += 1;
    else if (r.state === "問題ない") fine += 1;
    else open += 1;
  }
  return { open, done, fine };
}

export function FixesView() {
  const [rows, setRows] = useState<FixRow[] | null>(null);
  const [made, setMade] = useState("");
  const [warnings, setWarnings] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [owner, setOwner] = useState("");
  const [media, setMedia] = useState("");
  const [onlyOpen, setOnlyOpen] = useState(true);

  useEffect(() => {
    const controller = new AbortController();
    void apiGet<FixesResponse>("/api/listing-check/fixes", {
      signal: controller.signal,
      timeoutMs: 60_000,
    }).then((result) => {
      if (controller.signal.aborted) return;
      if (result.ok) {
        setRows(result.data.rows);
        setMade(result.data.made);
        setWarnings(result.data.warnings);
      } else {
        setError(
          result.error instanceof ApiHttpError && result.error.status === 403
            ? "会社の Google アカウントでログインすると見られます。"
            : "修正箇所を読み込めませんでした。少し待ってから、もう一度開いてください。",
        );
      }
    });
    return () => {
      controller.abort();
    };
  }, []);

  const setState = useCallback((r: FixRow, next: State) => {
    const key = keyOf(r);
    const patch = (state: State, at: string, by: string) => {
      setRows((prev) =>
        prev === null
          ? prev
          : prev.map((x) => (keyOf(x) === key ? { ...x, state, at, by } : x)),
      );
    };
    patch(next, "保存中…", "");
    setSaveError(null);
    void apiPost<{ ok: boolean; at: string; by: string }>(
      "/api/listing-check/checks",
      {
        media: r.media,
        listing_id: r.listing_id,
        category: r.category,
        state: next,
        company: r.company,
        detail: r.detail,
      },
    ).then((result) => {
      if (result.ok) patch(next, result.data.at, result.data.by);
      else {
        patch(r.state, r.at, r.by);
        setSaveError(
          "保存できませんでした。少し待ってから、もう一度付けてください。",
        );
      }
    });
  }, []);

  const owners = useMemo(() => {
    const set = new Set((rows ?? []).map((r) => r.owner || NO_OWNER));
    return [...set].sort((a, b) =>
      a === NO_OWNER ? 1 : b === NO_OWNER ? -1 : a.localeCompare(b, "ja"),
    );
  }, [rows]);

  const shown = useMemo(
    () =>
      (rows ?? []).filter(
        (r) =>
          (owner === "" || (r.owner || NO_OWNER) === owner) &&
          (media === "" || r.media === media) &&
          (!onlyOpen || r.state === ""),
      ),
    [rows, owner, media, onlyOpen],
  );

  const groups = useMemo(() => {
    const map = new Map<string, FixRow[]>();
    for (const r of shown) {
      const k = r.owner || NO_OWNER;
      map.set(k, [...(map.get(k) ?? []), r]);
    }
    return [...map.entries()];
  }, [shown]);

  if (error !== null)
    return (
      <p className="lc-error" role="alert">
        {error}
      </p>
    );
  if (rows === null)
    return (
      <p className="lc-loading" role="status">
        修正箇所を読んでいます…
      </p>
    );

  const scoped = rows.filter(
    (r) => owner === "" || (r.owner || NO_OWNER) === owner,
  );
  const all = counts(scoped);

  return (
    <div className="fx">
      {warnings.map((w) => (
        <p key={w} className="lc-error" role="alert">
          {w}
        </p>
      ))}
      <p className="lc-meta">
        {made}
        <span aria-hidden="true">｜</span>
        HRハッカー・AirWork
        は毎週月曜の巡回、ブルル・アイデムは毎朝の取得。「直した」「問題ない」は巡回のシートと同じ記録です。
      </p>

      <section className="fx-summary" aria-label="対応の状況">
        <div className="fx-total">
          <span className="fx-total-label">まだ手を付けていない</span>
          <strong>{all.open}</strong>
          <span className="fx-total-unit">
            件 / 全 {scoped.length} 件（直した {all.done}・問題ない {all.fine}）
          </span>
        </div>
        <table className="fx-media">
          <thead>
            <tr>
              <th scope="col">媒体</th>
              <th scope="col">手つかず</th>
              <th scope="col">直した</th>
              <th scope="col">問題ない</th>
            </tr>
          </thead>
          <tbody>
            {MEDIA.map((m) => {
              const c = counts(scoped.filter((r) => r.media === m));
              return (
                <tr key={m}>
                  <th scope="row">{m}</th>
                  <td className={c.open > 0 ? "fx-open" : ""}>{c.open}</td>
                  <td>{c.done}</td>
                  <td>{c.fine}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </section>

      <div className="fx-filters">
        <label>
          担当
          <select
            value={owner}
            onChange={(e) => {
              setOwner(e.target.value);
            }}
          >
            <option value="">全員</option>
            {owners.map((o) => (
              <option key={o} value={o}>
                {o}
              </option>
            ))}
          </select>
        </label>
        <div className="lc-filter" role="group" aria-label="媒体で絞り込む">
          {["", ...MEDIA].map((m) => (
            <button
              key={m}
              type="button"
              aria-pressed={media === m}
              onClick={() => {
                setMedia(m);
              }}
            >
              {m === "" ? "すべての媒体" : m}
            </button>
          ))}
        </div>
        <label>
          <input
            type="checkbox"
            checked={onlyOpen}
            onChange={(e) => {
              setOnlyOpen(e.target.checked);
            }}
          />
          まだ手を付けていないものだけ
        </label>
        {saveError !== null && (
          <span className="lc-error" role="alert">
            {saveError}
          </span>
        )}
      </div>

      {groups.length === 0 && (
        <p className="lc-empty">
          {onlyOpen
            ? "手を付けていない直すところはありません。"
            : "直すところはありません。"}
        </p>
      )}

      {groups.map(([o, list]) => (
        <section key={o} className="fx-owner">
          <h2>
            {o}
            <span className="fx-owner-count">{list.length} 件</span>
          </h2>
          <table className="lc-table fx-table">
            <thead>
              <tr>
                <th scope="col">会社・事業所</th>
                <th scope="col">直すところ</th>
                <th scope="col">対応</th>
                <th scope="col">求人のURL</th>
              </tr>
            </thead>
            <tbody>
              {list.map((r) => (
                <tr
                  key={keyOf(r)}
                  className={`fx-row fx-row-${r.state === "" ? "open" : r.state === "直した" ? "done" : "fine"}`}
                >
                  <td className="lc-listing">
                    <div className="lc-name">
                      {r.company || "（会社名なし）"}
                    </div>
                    <div className="lc-sub">
                      {r.media}
                      {r.job_id !== "" && <> 求人ID {r.job_id}</>}
                      {r.title !== "" && <>・{r.title}</>}
                    </div>
                  </td>
                  <td>
                    <span
                      className={`lc-tag ${r.severity === "強い" ? "lc-tag-strong" : "lc-tag-text"}`}
                    >
                      {r.category}
                    </span>
                    <span className="lc-detail">{r.detail}</span>
                    <div className="lc-sub">
                      {r.status}
                      {r.first_seen !== "" && <>・{r.first_seen} から</>}
                    </div>
                    {r.hint !== null && <HintBlock hint={r.hint} />}
                  </td>
                  <td className="fx-state">
                    {(["直した", "問題ない"] as const).map((s) => (
                      <label key={s}>
                        <input
                          type="checkbox"
                          checked={r.state === s}
                          onChange={() => {
                            setState(r, r.state === s ? "" : s);
                          }}
                        />
                        {s}
                      </label>
                    ))}
                    {r.state !== "" && (
                      <span className="lc-check-by">
                        {r.by}
                        {r.by !== "" && "・"}
                        {r.at}
                      </span>
                    )}
                  </td>
                  <td className="fx-url">
                    {r.page.startsWith("http") ? (
                      <a href={r.page} target="_blank" rel="noreferrer">
                        {r.page}
                      </a>
                    ) : (
                      <span className="fx-url-none">
                        URL が登録されていない
                      </span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      ))}
    </div>
  );
}

const CONFIDENCE_CLASS: Record<string, string> = {
  確定: "fx-conf-sure",
  かもしれない: "fx-conf-maybe",
  一応情報はあった: "fx-conf-some",
  全くない: "fx-conf-none",
};

/** やり取りから: 確度・正しい値・直し方・根拠は常に出し、関係するやり取りの一覧は畳む。 */
function HintBlock({ hint }: { hint: FixHint }) {
  if (!hint.has_deal)
    return (
      <div className="fx-hint fx-hint-empty">
        求人票が取引につながっていないため、やり取りをたどれません
      </div>
    );
  const related = Array.isArray(hint.related) ? hint.related : [];
  if (hint.how === "" && hint.value === "" && related.length === 0)
    return (
      <div className="fx-hint fx-hint-empty">
        この指摘に関係するやり取りは見つかりませんでした
      </div>
    );
  return (
    <div className="fx-hint">
      <div className="fx-hint-head">
        やり取りから
        {hint.confidence !== "" && (
          <span
            className={`fx-conf ${CONFIDENCE_CLASS[hint.confidence] ?? "fx-conf-none"}`}
          >
            {hint.confidence}
          </span>
        )}
      </div>
      {hint.value !== "" && (
        <div className="fx-hint-value">正しい値: {hint.value}</div>
      )}
      {hint.how !== "" && <p className="fx-hint-how">{hint.how}</p>}
      {hint.text_hidden === true && (
        <p className="fx-hint-hidden">
          やり取りの引用と要約は、この案件の担当と管理者だけが見られます
        </p>
      )}
      {hint.basis.length > 0 && (
        <ul className="fx-hint-basis">
          {hint.basis.map((b) => (
            <li key={b}>{b}</li>
          ))}
        </ul>
      )}
      {related.length > 0 && (
        <details className="fx-hint-related">
          <summary>関係するやり取り {related.length} 件</summary>
          <ul>
            {related.map((x) => (
              <li key={`${x.date}|${x.kind}|${x.line}`}>
                <span className="fx-hint-date">
                  {x.date} {x.kind}
                </span>
                {x.line !== "" && x.line}
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
