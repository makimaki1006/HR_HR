// /app/list-intake: リストの受け取りと配る案（管理者だけ、5-6）。
// 受け取ったリストを読み、HubSpot との重なりを外して、配る案と取り込み用の CSV を作る。
// 読むだけ。HubSpot には何も書かない。取り込みは、オーナーが CSV を使って行う。
import { useState } from "react";
import { apiUpload } from "../../api/client";
import type { ClassifiedRow } from "../../generated/ClassifiedRow";
import type { ListIntakeResponse } from "../../generated/ListIntakeResponse";
import {
  BUCKET_FILTERS,
  BUCKET_LABEL,
  TEAM_LABEL,
  bucketFilterLabel,
  csvFileName,
  downloadCsv,
  errorText,
  hasImportRows,
  jobLabel,
  visibleRows,
  type BucketFilter,
} from "./listIntakeModel";

const ENDPOINT = "/api/admin/flow/list-intake";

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

export function ListIntakeScreen() {
  const [file, setFile] = useState<File | null>(null);
  const [hubspotText, setHubspotText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [response, setResponse] = useState<ListIntakeResponse | null>(null);
  const [filter, setFilter] = useState<BucketFilter>("all");
  const [downloadNote, setDownloadNote] = useState("");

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
      <h1>リストの受け取りと配る案</h1>
      <p className="li-note">
        管理者だけの画面です。受け取ったリストを読み、HubSpot との重なりを外して、配る案と
        取り込み用の CSV を作ります。HubSpot には何も書きません（取り込みは CSV を見て行います）。
      </p>

      <form className="li-form" onSubmit={(e) => void submit(e)}>
        <label className="li-field">
          <span>受け取ったリスト（CSV）</span>
          <input
            type="file"
            accept=".csv,.tsv,.txt"
            onChange={(e) => {
              setFile(e.target.files?.[0] ?? null);
            }}
          />
        </label>
        <details className="li-check">
          <summary>確かめ用：HubSpot の会社・取引の記録（任意）</summary>
          <p className="li-note">
            ここは確かめ用の口です。本物の HubSpot は読みません。JSON の配列で渡します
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
        <button type="submit" disabled={busy}>
          {busy ? "読み込んでいます…" : "読み込む"}
        </button>
      </form>

      {error !== "" && (
        <p className="li-error" role="alert">
          {error}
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
              HubSpot の会社・取引と照らしていません。全ての行が「判断が要る」になり、
              取り込み用の CSV は空です。
            </p>
          ) : (
            <p className="li-warning">
              照らしたのは確かめ用に渡された記録（{response.existing_count} 件）です。本物の
              HubSpot ではありません。
            </p>
          )}

          <ul className="li-counts">
            <li>
              読めた行: <b>{response.counts.total}</b>
            </li>
            <li>
              新しい: <b>{response.counts.new}</b>
            </li>
            <li>
              HubSpot にある: <b>{response.counts.existing}</b>
            </li>
            <li>
              判断が要る: <b>{response.counts.needs_review}</b>
            </li>
            <li>
              番号なし: <b>{response.counts.no_phone}</b>
            </li>
            <li>
              同じリストの中の重なり: <b>{response.counts.within_list_duplicates}</b>
            </li>
            <li>
              読まなかった行（社名が空）: <b>{response.counts.skipped}</b>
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
            新しい会社 {response.plan.total} 件のうち、FS {response.plan.fs_count} 件・BPO{" "}
            {response.plan.bpo_count} 件です。
          </p>
          {response.plan.per_assignee.length > 0 && (
            <ul className="li-assignees">
              {response.plan.per_assignee.map((a) => (
                <li key={`${a.team}-${a.assignee}`}>
                  {TEAM_LABEL[a.team]} / {a.assignee}: {a.count} 件
                </li>
              ))}
            </ul>
          )}
          {response.plan.unassigned > 0 && (
            <p className="li-note">
              担当が設定されていない行が {response.plan.unassigned} 件あります（設定で担当を足せます）。
            </p>
          )}

          <h2>取り込み用の CSV</h2>
          <button
            type="button"
            disabled={!hasImportRows(response)}
            onClick={() => {
              const ok = downloadCsv(response.csv, csvFileName(new Date()));
              setDownloadNote(
                ok
                  ? "取り込み用の CSV を保存しました。"
                  : "この画面では保存できませんでした。",
              );
            }}
          >
            取り込み用の CSV を保存する
          </button>
          {hasImportRows(response) ? (
            <p className="li-note">
              新しい行 {response.counts.new} 件だけが入っています（判断が要る行は入りません）。
            </p>
          ) : (
            <p className="li-note">
              新しい行が無いため、CSV は見出しだけです（保存できません）。
            </p>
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
              絞り込んだ行のうち、ほか {shown.hidden} 件は表示していません（CSV には全部入っています）。
            </p>
          )}
          {shown.rows.length === 0 && <p className="li-note">該当する行がありません。</p>}
        </section>
      )}
    </main>
  );
}
