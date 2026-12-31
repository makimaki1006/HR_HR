// 5-3 商談の下調べ（J07）。下書きは共通の見せ方で出し、その下に「Indeed の一覧を入れる」欄を置く（D151）。
// 人が集めた Indeed の一覧を、CSV のファイルか表の貼り付けで入れる。HR_HR の記録に入れ、HubSpot には書かない。
// 会社の番号が付いた調べものは、その会社の取引に出る（成約の後の取引にも引き継がれる）。
// 会社を決められない調べもの（会社名だけ・職種と地域・公式の検索）は、人が選ぶ一覧から、この取引に付ける。
// 機能が止まっている間（スイッチが off）は、この欄を出さない。
import { useCallback, useEffect, useState } from "react";
import {
  apiGet,
  apiPost,
  ApiHttpError,
  ApiNetworkError,
  ApiTimeoutError,
  type ApiError,
  type ApiResult,
} from "../../../api/client";
import type { FlowIndeedDealResponse } from "../../../generated/FlowIndeedDealResponse";
import type { FlowIndeedImportResponse } from "../../../generated/FlowIndeedImportResponse";
import type { FlowIndeedSet } from "../../../generated/FlowIndeedSet";
import { formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, OWNER_ONLY, type DraftViewProps } from "../draftParts";
import { formatCount } from "../flowModel";

const KIND_LABEL: Record<FlowIndeedSet["kind"], string> = {
  company: "会社で調べた",
  market: "職種と地域で調べた",
  official: "公式の検索",
  table: "貼り付けた表",
};

/** 書けたかどうか分からないときの文（Rust の routes_indeed::UNKNOWN と同じ）。 */
export const UNKNOWN =
  "入ったか確かめられません。開き直して確かめてください。CSV の分は、もう一度入れても二重になりません（貼り付けた表だけは二重になることがあります）";

/** 送った後に返事が無い（待ちが切れた・通信が切れた）ときは、書けたかどうか分からない。 */
function sendErrorText(error: ApiError, fallback: string): string {
  if (error instanceof ApiTimeoutError || error instanceof ApiNetworkError) return UNKNOWN;
  return errorText(error, fallback);
}

function errorText(error: ApiError, fallback: string): string {
  if (error instanceof ApiHttpError) {
    const body = error.body as { message?: unknown } | null | undefined;
    if (typeof body?.message === "string") return body.message;
  }
  return fallback;
}

function who(email: string): string {
  return email.split("@")[0] ?? email;
}

/** 区分ごとの件数・0 件・一覧がまだ。 */
export function setSummary(s: FlowIndeedSet): string {
  const partway = s.search_done === false ? "（検索は途中）" : "";
  if (s.has_jobs ? s.jobs.length === 0 : s.searched === 0) return `調べたが 0 件${partway}`;
  if (!s.has_jobs) {
    return s.searched === null
      ? "求人の一覧はまだ入っていません"
      : `検索で ${formatCount(s.searched)} 件（求人の一覧はまだ入っていません）`;
  }
  const sides: [FlowIndeedSet["jobs"][number]["side"], string][] = [
    ["own", "相手の会社"],
    ["rival", "競合"],
    ["check", "確かめが要る"],
  ];
  const parts = sides
    .map(([side, label]) => [label, s.jobs.filter((j) => j.side === side).length] as const)
    .filter(([, n]) => n > 0)
    .map(([label, n]) => `${label} ${formatCount(n)} 件`);
  if (s.search_done === false) parts.push("検索は途中");
  if (s.searched === 0 && s.searched_at > s.items_at) parts.push(`${s.searched_at} に調べ直して 0 件`);
  return parts.join("・");
}

/** ファイルの文字を読む。UTF-8 で読めなければ、Excel で保存し直した CSV（Shift_JIS）として読む。 */
export async function readCsvFile(file: Blob): Promise<string> {
  const bytes = await file.arrayBuffer();
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return new TextDecoder("shift_jis").decode(bytes);
  }
}

function setName(s: FlowIndeedSet): string {
  const label = s.label !== "" ? s.label : s.company_name;
  return label === "" ? KIND_LABEL[s.kind] : `${KIND_LABEL[s.kind]}: ${label}`;
}

function provenance(s: FlowIndeedSet): string {
  const collected = s.items_at !== "" ? s.items_at : s.searched_at;
  const parts = [];
  if (collected !== "") parts.push(`${collected} に集めた`);
  parts.push(`${who(s.imported_by)} が ${formatDateTimeJst(s.imported_at)} に入れた`);
  return parts.join("・");
}

function importText(r: FlowIndeedImportResponse): string {
  const n = formatCount;
  const parts = [`${r.file_kind}を ${n(r.rows)} 行読み、調べもの ${n(r.sets)} 件を入れました`];
  if (r.attached > 0) parts.push(`この取引に付いたもの ${n(r.attached)} 件`);
  if (r.other_company > 0) parts.push(`ほかの会社の取引に出るもの ${n(r.other_company)} 件`);
  if (r.pending > 0) parts.push(`会社を決められず、下の一覧から選ぶもの ${n(r.pending)} 件`);
  if (r.unchanged > 0) parts.push(`前と同じ中身で、もう入っていたもの ${n(r.unchanged)} 件`);
  if (r.skipped > 0) parts.push(`中身が無く飛ばした行 ${n(r.skipped)} 行`);
  if (r.jobs_cut > 0) parts.push(`多すぎて持たなかった求人 ${n(r.jobs_cut)} 件`);
  return `${parts.join("。")}。`;
}

/** 外すボタンの名前（調べものの付き方で、外したあとが違う）。 */
function removeLabel(s: FlowIndeedSet): string {
  if (s.kind === "table") return "消す";
  if (s.company_key !== null) return "この取引に出さない";
  return s.kind === "market" ? "この取引から外す" : "この取引から外す（一覧に戻す）";
}

function removedText(s: FlowIndeedSet): string {
  if (s.kind === "table") return "貼り付けた表を消しました。";
  if (s.company_key !== null) return "この取引には出さないようにしました。入れ直しても戻りません。";
  return s.kind === "market"
    ? "この取引から外しました。ほかの取引に付いた分は、そのままです。"
    : "この取引から外し、会社を決められなかった調べものの一覧に戻しました。";
}

/** 人が選ぶ前に中身を見られるように、求人を 3 件まで（求人名・会社名・勤務地）。 */
function preview(s: FlowIndeedSet): string[] {
  return s.jobs.slice(0, 3).map((j) => [j.title, j.company, j.location].filter((v) => v !== "").join(" / "));
}

export function IndeedPanel({ dealId, onChanged }: { dealId: string; onChanged?: () => Promise<void> }) {
  const base = `/api/flow/indeed/${encodeURIComponent(dealId)}`;
  const [data, setData] = useState<FlowIndeedDealResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [paste, setPaste] = useState("");

  const apply = useCallback((res: ApiResult<FlowIndeedDealResponse>) => {
    if (res.ok) {
      setData(res.data);
      setError(null);
    } else {
      setError(errorText(res.error, "Indeed の一覧を読めませんでした。無いとは限りません。"));
    }
  }, []);
  const load = useCallback(async () => {
    apply(await apiGet<FlowIndeedDealResponse>(base));
  }, [apply, base]);

  useEffect(() => {
    const abort = new AbortController();
    void apiGet<FlowIndeedDealResponse>(base, { signal: abort.signal }).then((res) => {
      if (!abort.signal.aborted) apply(res);
    });
    return () => {
      abort.abort();
    };
  }, [apply, base]);

  async function after() {
    await load();
    if (onChanged) await onChanged();
  }

  async function send(text: string, fileName: string) {
    setBusy(true);
    setMessage("");
    const res = await apiPost<FlowIndeedImportResponse>(`${base}/import`, { text, file_name: fileName }, { timeoutMs: 60_000 });
    if (res.ok) {
      setMessage(importText(res.data));
      setPaste("");
      await after();
    } else {
      // 1 回でまとめて書くので、断られたときは何も入っていない。返事が無いときだけは分からない
      setMessage(sendErrorText(res.error, "入れられませんでした。何も変わっていません。"));
    }
    setBusy(false);
  }

  async function change(path: "assign" | "detach" | "restore", setKey: string, done: string) {
    setBusy(true);
    setMessage("");
    const res = await apiPost<unknown>(`${base}/${path}`, { set_key: setKey });
    setMessage(
      res.ok
        ? done
        : res.error instanceof ApiTimeoutError || res.error instanceof ApiNetworkError
          ? "変わったか確かめられません。開き直して確かめてください。"
          : errorText(res.error, "変えられませんでした。何も変わっていません。"),
    );
    await after();
    setBusy(false);
  }

  if (error !== null) return <p role="alert">{error}</p>;
  // 止まっている間は出さない（今までどおり）
  if (!data?.enabled) return null;
  return (
    <section className="flow-draft" aria-label="Indeed の一覧を入れる">
      <h4>Indeed の一覧を入れる</h4>
      <p>
        人が集めた Indeed の求人の一覧を、CSV のファイルか表の貼り付けで入れます（HR_HR の記録。HubSpot
        には書きません）。会社名・職種・勤務地・給与・URL のどれかが見出しにあれば、足りない列があっても入ります。
        無くても下調べは進められます。
      </p>
      <label>
        CSV のファイル
        <input
          type="file"
          accept=".csv,.tsv,.txt,text/csv"
          disabled={busy}
          onChange={(event) => {
            const file = event.target.files?.[0];
            event.target.value = "";
            if (file === undefined) return;
            void readCsvFile(file).then((text) => send(text, file.name));
          }}
        />
      </label>
      <label>
        表の貼り付け
        <textarea
          rows={4}
          value={paste}
          disabled={busy}
          placeholder={"会社名\t職種\t勤務地\t給与\tURL"}
          onChange={(event) => {
            setPaste(event.target.value);
          }}
        />
      </label>
      <button
        type="button"
        className="jc-button"
        disabled={busy || paste.trim() === ""}
        onClick={() => {
          void send(paste, "");
        }}
      >
        貼り付けた表を入れる
      </button>
      {message !== "" && <p role="status">{message}</p>}

      <h4>この取引に出ている調べもの</h4>
      {data.sets.length === 0 ? (
        <p>まだありません（無くても進められます）</p>
      ) : (
        <ul>
          {data.sets.map((s) => (
            <li key={s.key}>
              {setName(s)} {setSummary(s)}（{provenance(s)}）
              <button
                type="button"
                className="jc-button"
                disabled={busy}
                onClick={() => {
                  void change("detach", s.key, removedText(s));
                }}
              >
                {removeLabel(s)}
              </button>
            </li>
          ))}
        </ul>
      )}

      {data.hidden.length > 0 && (
        <details>
          <summary>この取引に出さないことにした調べもの {formatCount(data.hidden.length)} 件</summary>
          <p>会社の番号で出ていたものです。入れ直しても戻りません。</p>
          <ul>
            {data.hidden.map((s) => (
              <li key={s.key}>
                {setName(s)} {setSummary(s)}（{provenance(s)}）
                <button
                  type="button"
                  className="jc-button"
                  disabled={busy}
                  onClick={() => {
                    void change("restore", s.key, "この取引にまた出すようにしました。");
                  }}
                >
                  また出す
                </button>
              </li>
            ))}
          </ul>
        </details>
      )}

      {data.pending.length > 0 && (
        <>
          <h4>会社を決められなかった調べもの（人が選ぶ）</h4>
          <p>
            会社の番号が無いため、自動では付けていません。この取引の分だけを付けてください。職種と地域で調べたものは、ほかの取引にも付けられます。
          </p>
          <ul>
            {data.pending.map((s) => (
              <li key={s.key}>
                {setName(s)} {setSummary(s)}（{provenance(s)}）
                {s.same_base_deals.length > 0 &&
                  (s.kind === "market" ? (
                    <span className="flow-off">ほかの取引（{formatCount(s.same_base_deals.length)} 件）でも使っています。</span>
                  ) : (
                    <span className="flow-off">
                      同じ名前・同じ条件の調べものが、ほかの取引（{formatCount(s.same_base_deals.length)} 件）に付いています。別の会社のことがあります。下の求人を確かめてから付けてください。
                    </span>
                  ))}
                {s.jobs.length > 0 && (
                  <ul>
                    {preview(s).map((line, i) => (
                      <li key={`${s.key}-${String(i)}`}>{line}</li>
                    ))}
                    {s.jobs.length > 3 && <li>ほか {formatCount(s.jobs.length - 3)} 件</li>}
                  </ul>
                )}
                <button
                  type="button"
                  className="jc-button"
                  disabled={busy}
                  onClick={() => {
                    void change("assign", s.key, "この取引に付けました。");
                  }}
                >
                  この取引に付ける
                </button>
              </li>
            ))}
          </ul>
          {data.pending_more > 0 && (
            <p>ほかに {formatCount(data.pending_more)} 件あります（新しい 100 件だけを出しています）。</p>
          )}
        </>
      )}
    </section>
  );
}

export default function IndeedImport({ task, group, response, busy, act, settle, reload }: DraftViewProps) {
  return (
    <>
      {group.drafts.map((draft) => (
        <DraftCard
          key={draft.id}
          draft={draft}
          task={task}
          group={group}
          response={response}
          busy={busy}
          act={act}
          settle={settle}
        />
      ))}
      {group.hidden_drafts > 0 && <p className="flow-off">{OWNER_ONLY}</p>}
      {/* 入れられるのは担当と管理者だけ（口も断る）。ほかの人には欄を出さない */}
      {response.viewer_is_owner && task.object_type === "deal" && (
        <IndeedPanel dealId={task.object_id} {...(reload ? { onChanged: reload } : {})} />
      )}
    </>
  );
}
