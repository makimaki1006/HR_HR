// /app/list-intake: リストの受け取りと配る案（管理者だけ、5-6）。
// 受け取ったリストを読み、HubSpot との重なりを外して、配る案と取り込み用の CSV を作る。
// 読むだけ。HubSpot には何も書かない。取り込みは、オーナーが CSV を使って行う。
import { useCallback, useEffect, useRef, useState } from "react";
import { apiGet, apiUpload } from "../../api/client";
import { BackToFlow } from "../../shared/backToFlow";
import { formatCount } from "./flowModel";
import type { ClassifiedRow } from "../../generated/ClassifiedRow";
import type { ListIntakeCheckResponse } from "../../generated/ListIntakeCheckResponse";
import type { ListIntakeResponse } from "../../generated/ListIntakeResponse";
import {
  BUCKET_FILTERS,
  BUCKET_LABEL,
  TEAM_LABEL,
  bucketFilterLabel,
  checkProgress,
  csvFileName,
  downloadCsv,
  errorText,
  hasImportRows,
  jobLabel,
  visibleRows,
  type BucketFilter,
} from "./listIntakeModel";

const ENDPOINT = "/api/admin/flow/list-intake";
/** HubSpot を読み終わったかを見に行く間隔 */
const POLL_MS = 5000;
const STOPPED =
  "途中で止まりました。照らし終わっていません。もう一度「HubSpot と照らす」を押してください。";

/** 空の値は「—」で出す。 */
function orDash(value: string): string {
  return value === "" ? "—" : value;
}

function Row({ row }: { row: ClassifiedRow }) {
  return (
    <tr>
      <td className="li-num">{row.row_no}</td>
      <td>{row.company_name}</td>
      <td>{orDash(row.address)}</td>
      <td>{orDash(row.phone)}</td>
      <td>{jobLabel(row.has_job)}</td>
      <td>
        <span className={`li-bucket li-bucket-${row.bucket}`}>
          {BUCKET_LABEL[row.bucket]}
        </span>
      </td>
      <td>
        <ul className="li-reasons">
          {row.reasons.map((reason) => (
            <li key={reason}>{reason}</li>
          ))}
        </ul>
      </td>
      <td>
        {row.team === null ? (
          "—"
        ) : (
          <>
            {TEAM_LABEL[row.team]}
            {row.assignee === null ? "（担当なし）" : ` / ${row.assignee}`}
          </>
        )}
      </td>
      <td>
        {row.matched.length === 0 ? (
          "—"
        ) : (
          <ul className="li-matched">
            {row.matched.map((m) => (
              <li key={`${m.kind}-${m.id}`}>
                <a href={m.url} target="_blank" rel="noreferrer">
                  {m.kind === "company" ? "会社" : "取引"}: {m.name === "" ? m.id : m.name}
                </a>
              </li>
            ))}
          </ul>
        )}
      </td>
    </tr>
  );
}

export function ListIntakeScreen({ pollMs = POLL_MS }: { pollMs?: number }) {
  const [file, setFile] = useState<File | null>(null);
  const [hubspotText, setHubspotText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [response, setResponse] = useState<ListIntakeResponse | null>(null);
  const [filter, setFilter] = useState<BucketFilter>("all");
  const [downloadNote, setDownloadNote] = useState("");
  // HubSpot と照らしている仕事。画面を閉じても裏で続き、開き直すと結果が出る（2 時間）
  const [check, setCheck] = useState<ListIntakeCheckResponse | null>(null);
  const reading = check?.status === "reading";
  // 画面を開いたときの読み取りが、押したあとに返っても、押した結果を上書きさせない
  const started = useRef(false);

  const applyCheck = useCallback((next: ListIntakeCheckResponse) => {
    setCheck(next);
    if (next.status === "ready" && next.result !== null) {
      setResponse(next.result);
      setFilter("all");
    }
  }, []);

  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<ListIntakeCheckResponse>(ENDPOINT, { signal: ctl.signal }).then((r) => {
      if (!ctl.signal.aborted && !started.current && r.ok) applyCheck(r.data);
    });
    return () => {
      ctl.abort();
    };
  }, [applyCheck]);

  useEffect(() => {
    if (!reading) return;
    const ctl = new AbortController();
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void apiGet<ListIntakeCheckResponse>(ENDPOINT, { signal: ctl.signal }).then((r) => {
        // 1 回読めなくても、裏の仕事は続いているので次の回で見る
        if (ctl.signal.aborted || !r.ok) return;
        // 照らしている途中でサーバが入れ替わると、仕事ごと消える
        applyCheck(r.data.status === "none" ? { ...r.data, status: "failed", message: STOPPED } : r.data);
      });
    }, pollMs);
    return () => {
      window.clearInterval(timer);
      ctl.abort();
    };
  }, [reading, applyCheck, pollMs]);

  async function startCheck(): Promise<void> {
    if (file === null) {
      setError("リストのファイルを選んでください。");
      return;
    }
    started.current = true;
    setBusy(true);
    setError("");
    setDownloadNote("");
    const form = new FormData();
    form.append("check", "1");
    form.append("file", file);
    const result = await apiUpload<ListIntakeCheckResponse>(ENDPOINT, form);
    setBusy(false);
    if (result.ok) {
      setResponse(null);
      applyCheck(result.data);
      return;
    }
    setError(errorText(result.error));
  }

  function save(csv: string, name: string, label: string): void {
    const ok = downloadCsv(csv, csvFileName(new Date(), name));
    setDownloadNote(ok ? `${label}を保存しました。` : "この画面では保存できませんでした。");
  }

  async function submit(event: React.SyntheticEvent): Promise<void> {
    event.preventDefault();
    if (file === null) {
      setError("リストのファイルを選んでください。");
      return;
    }
    setBusy(true);
    setError("");
    setDownloadNote("");
    const form = new FormData();
    form.append("file", file);
    if (hubspotText.trim() !== "") {
      form.append("hubspot", hubspotText);
    }
    const result = await apiUpload<ListIntakeResponse>(ENDPOINT, form);
    setBusy(false);
    if (result.ok) {
      setResponse(result.data);
      setFilter("all");
      return;
    }
    setResponse(null);
    setError(errorText(result.error));
  }

  const shown = response === null ? null : visibleRows(response.rows, filter);

  return (
    <main className="li-screen">
      <BackToFlow />
      <h1>リストの受け取りと配る案</h1>
      <p className="li-note">
        管理者だけの画面です。受け取ったリストを読み、重なりを分けて、配る案を出します。
        HubSpot には何も書きません。
      </p>

      <form className="li-form" onSubmit={(e) => void submit(e)}>
        <label className="li-field">
          <span>受け取ったリスト（CSV・タブ区切り）</span>
          <input
            type="file"
            accept=".csv,.tsv,.txt"
            onChange={(e) => {
              setFile(e.target.files?.[0] ?? null);
            }}
          />
        </label>
        <button type="button" disabled={busy || reading} onClick={() => void startCheck()}>
          HubSpot と照らす
        </button>
        <p className="li-note">
          HubSpot の会社と取引を全部読むので、20〜40 分ほどかかります（60 分で終わらなければ止めます）。画面を閉じても続き、結果は
          2 時間残ります。その間はほかの裏の読み取りが遅れるので、日中を避けてください。
        </p>
        <details className="li-check">
          <summary>確かめ用：HubSpot の会社・取引の記録（任意）</summary>
          <p className="li-note">
            ここは「照らさずに読み込む」のための確かめ用の口です。本物の HubSpot は読みません。JSON の配列で渡します
            （例: <code>{'[{"kind":"company","id":"1","name":"…","phone":"…"}]'}</code>
            ）。渡さないときは照らさないので、新しいとは判定しません。
          </p>
          <textarea
            value={hubspotText}
            onChange={(e) => {
              setHubspotText(e.target.value);
            }}
            rows={4}
            aria-label="確かめ用の HubSpot の記録（JSON）"
          />
        </details>
        <button type="submit" className="li-sub" disabled={busy || reading}>
          {busy ? "読み込んでいます…" : "照らさずに読み込む"}
        </button>
      </form>

      {error !== "" && (
        <p className="li-error" role="alert">
          {error}
        </p>
      )}

      {reading && (
        <p className="li-warning" role="status">
          {checkProgress(check.read, check.expected)}
        </p>
      )}
      {check?.status === "failed" && (
        <p className="li-error" role="alert">
          {check.message}
        </p>
      )}

      {response !== null && shown !== null && (
        <section className="li-result">
          <p className="li-note">
            受け取れる大きさの上限は {response.limits.max_bytes} バイト・{response.limits.max_rows}{" "}
            行です（超えたら読まずに知らせます）。文字コード: {response.encoding}
          </p>

          {response.hubspot_source === "none" ? (
            <p className="li-warning" role="alert">
              HubSpot の会社・取引と照らしていません。全ての行が「判断が要る」になります。
            </p>
          ) : response.hubspot_source === "hubspot" ? (
            <p className="li-note">
              HubSpot の会社・取引 {response.existing_count.toLocaleString("ja-JP")} 件と照らしました
              {check?.finished_at != null && `（${check.finished_at} まで）`}
              。その後に HubSpot に入った会社は見ていません。
            </p>
          ) : (
            <p className="li-warning">
              照らしたのは確かめ用に渡された記録（{formatCount(response.existing_count)} 件）です。本物の
              HubSpot ではありません。
            </p>
          )}

          <ul className="li-counts">
            <li>
              読めた行: <b>{formatCount(response.counts.total)}</b>
            </li>
            <li>
              新しい: <b>{formatCount(response.counts.new)}</b>
            </li>
            <li>
              HubSpot にある: <b>{formatCount(response.counts.existing)}</b>
            </li>
            <li>
              判断が要る: <b>{formatCount(response.counts.needs_review)}</b>
            </li>
            <li>
              番号なし: <b>{formatCount(response.counts.no_phone)}</b>
            </li>
            <li>
              同じリストの中の重なり: <b>{formatCount(response.counts.within_list_duplicates)}</b>
            </li>
            <li>
              読まなかった行（社名が空）: <b>{formatCount(response.counts.skipped)}</b>
            </li>
          </ul>

          {response.problems.length > 0 && (
            <ul className="li-problems">
              {response.problems.map((problem) => (
                <li key={problem}>{problem}</li>
              ))}
            </ul>
          )}

          <h2>配る案（案だけ。HubSpot には書きません）</h2>
          <p>
            新しい会社 {formatCount(response.plan.total)} 件のうち、FS {formatCount(response.plan.fs_count)} 件・BPO{" "}
            {formatCount(response.plan.bpo_count)} 件です。
          </p>
          {response.plan.per_assignee.length > 0 && (
            <ul className="li-assignees">
              {response.plan.per_assignee.map((a) => (
                <li key={`${a.team}-${a.assignee}`}>
                  {TEAM_LABEL[a.team]} / {a.assignee}: {formatCount(a.count)} 件
                </li>
              ))}
            </ul>
          )}
          {response.plan.unassigned > 0 && (
            <p className="li-note">
              担当が設定されていない行が {formatCount(response.plan.unassigned)} 件あります（設定で担当を足せます）。
            </p>
          )}

          {response.plan.same_company > 0 && (
            <p className="li-note">
              同じリストの中で会社が重なっているかもしれない {response.plan.same_company}{" "}
              行は、先の行と同じ担当にまとめています。
            </p>
          )}

          {response.no_phone_csv !== "" && (
            <>
              <h2>番号なしの会社（{formatCount(response.counts.no_phone)} 件）</h2>
              <button
                type="button"
                onClick={() => {
                  save(response.no_phone_csv, "list-no-phone", "番号なしの一覧");
                }}
              >
                番号なしの一覧を保存する
              </button>
              <p className="li-note">
                番号は人が調べます。保存したファイルの「電話番号」に入れて、そのまま上で選ぶと、もう一度照らせます。
              </p>
            </>
          )}

          {response.review_csv !== "" && (
            <>
              <h2>判断が要る会社（番号のあるもの）</h2>
              <button
                type="button"
                onClick={() => {
                  save(response.review_csv, "list-review", "判断が要る会社の一覧");
                }}
              >
                判断が要る会社の一覧を保存する
              </button>
              <p className="li-note">
                似ている HubSpot の記録を見て、別の会社なら「判断」の列に「新しい」と書きます。そのファイルを上で選んで照らし直すと、取り込み用の CSV に入ります。書かない会社は入りません。同じ法人の別の拠点に「新しい」と書くと、HubSpot に会社がもう 1 つできます。今ある会社に取引だけを足すときは、書かずに、HubSpot のその会社の画面で取引を作ります。
              </p>
            </>
          )}

          <h2>取り込み用の CSV</h2>
          <button
            type="button"
            disabled={!hasImportRows(response)}
            onClick={() => {
              save(response.csv, "list-intake", "取り込み用の CSV ");
            }}
          >
            取り込み用の CSV を保存する
          </button>
          {hasImportRows(response) ? (
            <p className="li-note">
              担当の決まった新しい行 {formatCount(response.import_count)} 件だけが入っています（判断が要る行・担当の決まっていない行は入りません）。
            </p>
          ) : response.hubspot_source === "hubspot" && response.counts.new > 0 ? (
            <p className="li-warning">
              新しい会社はありますが、担当が決まっていないため、取り込み用の CSV は作っていません（上の注意を見てください）。
            </p>
          ) : response.hubspot_source === "hubspot" ? (
            <p className="li-note">新しい会社が無いので、取り込み用の CSV はありません。</p>
          ) : (
            <p className="li-note">
              本物の HubSpot と照らし終わるまで、取り込み用の CSV は作りません（確かめ用の記録は
              HubSpot の一部かもしれず、そのまま取り込むと重複ができるためです）。
            </p>
          )}
          {hasImportRows(response) && (
            <details className="li-check">
              <summary>HubSpot への取り込み方と、その後</summary>
              <ol>
                <li>HubSpot の「インポート」で、会社と取引を 1 つのファイルで取り込むを選びます。</li>
                <li>
                  「会社_」の列は会社、「取引_」の列は取引の、同じ名前の項目に合わせます。「参考_」の列は取り込みません。
                </li>
                <li>
                  取引は、FS の分が「リクロジ受注管理_アポ前」、BPO の分が「bpo_リクロジ」の「未済」に、担当が付いて入ります。
                </li>
                <li>
                  預かり役の人を担当にした分は「取り込んだリストを配る」に、ほかの担当の分は、5 営業日たっても架電が無いと「配ったリストに架電する」に出ます（件数は朝 1 回数えます）。担当には、取り込んだらすぐ架電一覧に並びます。
                </li>
              </ol>
            </details>
          )}
          {downloadNote !== "" && <p className="li-note">{downloadNote}</p>}

          <h2>行の一覧</h2>
          <div className="li-filters" role="group" aria-label="区分の絞り込み">
            {BUCKET_FILTERS.map((f) => (
              <button
                key={f}
                type="button"
                aria-pressed={filter === f}
                onClick={() => {
                  setFilter(f);
                }}
              >
                {bucketFilterLabel(f)}
              </button>
            ))}
          </div>
          <div className="li-table-wrap">
            <table className="li-table">
              <thead>
                <tr>
                  <th className="li-num">行</th>
                  <th>会社名</th>
                  <th>所在地</th>
                  <th>電話番号</th>
                  <th>求人</th>
                  <th>区分</th>
                  <th>理由</th>
                  <th>配る先</th>
                  <th>HubSpot</th>
                </tr>
              </thead>
              <tbody>
                {shown.rows.map((row) => (
                  <Row key={row.row_no} row={row} />
                ))}
              </tbody>
            </table>
          </div>
          {shown.hidden > 0 && (
            <p className="li-note">
              絞り込んだ行のうち、ほか {formatCount(shown.hidden)} 件は表示していません。
            </p>
          )}
          {shown.rows.length === 0 && <p className="li-note">該当する行がありません。</p>}
        </section>
      )}
    </main>
  );
}
