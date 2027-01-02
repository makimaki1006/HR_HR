// 裏で作る（MiniMax）: 求人の自動作成（設計 docs/architecture/jobgen-auto-draft-plan.html）。
// 初稿 = 顧客の求人票だけ、完全体 = 初稿を土台に初回MTGの記録で直す。作っている間は画面を閉じてよい。
// 案件管理の案件から開いたとき (?deal=) は、その案件の実行として残し、一覧もその案件の分だけにする。
// 「開く」と結果をこの画面の84列の表示・案の保存・CSVに読み込む。
import { useCallback, useEffect, useRef, useState } from "react";
import type { NormalizedJob } from "../../generated/NormalizedJob";
import type { FlowDraftResponse } from "../../generated/FlowDraftResponse";
import { ApiHttpError, apiGet } from "../../api/client";
import type { WorkspaceResponse } from "../../generated/WorkspaceResponse";
import {
  type AutoRun,
  callAuto as call,
  dealPageUrl,
  loadRuns,
  RUNS_POLL_MS,
  STAGE_LABEL,
  when,
} from "./autoRuns";
import { buildNormalizeRequest } from "./JobgenScreen";
import type { InputKind } from "./state";

/** 引き継ぎの全文の欄 (サーバの `HANDOVER_ALL` と同じ名前) */
const HANDOVER_ALL = "引き継ぎの全文";

export interface AutoResult {
  source_text: string;
  facts: unknown;
  facts_text: string;
  hrhacker: unknown;
  tidy_notes?: string[];
  review_notes?: Record<string, string>;
  digest?: { quoted: number; dropped: number } | null;
  /** 引き継ぎから作った初稿か */
  from_handover?: boolean;
  /** 引き継ぎから作った初稿の文に見つけた、社内の言葉 (契約の金額・プラン・自社の名前など) */
  handover_check?: string[];
}

/** 求人票の入れ方。ファイルは拡張子で種類を決め、求人票生成の取り込み (/api/jobgen/normalize) で文字にする。 */
type Source = "paste" | "url" | "file";
const FILE_ACCEPT = ".pdf,.html,.htm,.xlsx,.csv,.txt";
function fileKind(name: string): InputKind | null {
  if (/\.pdf$/i.test(name)) return "pdf";
  if (/\.html?$/i.test(name)) return "html";
  if (/\.xlsx$/i.test(name)) return "excel";
  if (/\.csv$/i.test(name)) return "csv";
  if (/\.txt$/i.test(name)) return "free_text";
  return null;
}
/** Zoom の文字起こし (.vtt) から時刻と番号の行を除く。 */
function vttToText(text: string): string {
  return text
    .split(/\r?\n/)
    .filter(
      (l) =>
        l.trim() &&
        !l.startsWith("WEBVTT") &&
        !l.includes("-->") &&
        !/^\d+$/.test(l.trim()),
    )
    .join("\n");
}

/** 案件を読めたか。読み込み中と、案件が無い・見られないときは始められない。確かめられなかったときは、断ったうえで始められる。 */
type DealCheck = "loading" | "ok" | "blocked" | "unverified";
function useDeal(dealId: string): { name: string; check: DealCheck } {
  const [deal, setDeal] = useState<{ name: string; check: DealCheck }>({
    name: "",
    check: dealId ? "loading" : "ok",
  });
  useEffect(() => {
    if (!dealId) return;
    const ctl = new AbortController();
    void apiGet<WorkspaceResponse>(
      `/api/crm/workspace/deals/${encodeURIComponent(dealId)}?deal_only=1`,
      { signal: ctl.signal, timeoutMs: 35_000 },
    ).then(
      (r) => {
        if (ctl.signal.aborted) return;
        if (r.ok) setDeal({ name: r.data.deal.name ?? "", check: "ok" });
        else
          setDeal({
            name: "",
            check:
              r.error instanceof ApiHttpError &&
              [400, 403, 404].includes(r.error.status)
                ? "blocked"
                : "unverified",
          });
      },
      () => {
        if (!ctl.signal.aborted) setDeal({ name: "", check: "unverified" });
      },
    );
    return () => {
      ctl.abort();
    };
  }, [dealId]);
  return deal;
}

export function AutoDraftPanel({
  onOpen,
  dealId = "",
  runId = "",
  fromTask = "",
}: {
  onOpen: (run: AutoRun, result: AutoResult) => void;
  /** 案件管理の案件 (HubSpot の取引 ID)。空なら案件なし。 */
  dealId?: string;
  /** 開いたときに読み込む実行。 */
  runId?: string;
  /** 開いた「やること」の番号 (流れの見張り役の行から来たとき)。引き継ぎの文を材料に入れられる */
  fromTask?: string;
}) {
  const deal = useDeal(dealId);
  const dealStops = deal.check === "loading" || deal.check === "blocked";
  const [runs, setRuns] = useState<AutoRun[]>([]);
  const [listError, setListError] = useState("");
  const [title, setTitle] = useState("");
  const [posting, setPosting] = useState("");
  const [mtg, setMtg] = useState("");
  const [fullFor, setFullFor] = useState<string | null>(null);
  const [fullMtg, setFullMtg] = useState("");
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [source, setSource] = useState<Source>("paste");
  const [url, setUrl] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [jobs, setJobs] = useState<NormalizedJob[]>([]);
  const [pick, setPick] = useState(0);
  /** 引き継ぎから初稿に渡す欄 (人が消す・直す)。null なら使わない */
  const [handover, setHandover] = useState<
    { label: string; value: string; source: string }[] | null
  >(null);
  /** 引き継ぎの欄の注意 (性別・年齢を外したなど) */
  const [handoverNotes, setHandoverNotes] = useState<string[]>([]);

  /** 求人票の本文を用意する。複数の求人が入ったファイルは、選んでもらってから使う (null を返す)。 */
  const resolvePosting = async (): Promise<string | null> => {
    if (source === "paste") return posting;
    if (jobs.length > 1) return jobs[pick]?.source_text ?? null;
    let kind: InputKind = "url";
    if (source === "file") {
      if (!file) throw new Error("ファイルを選んでください。");
      const k = fileKind(file.name);
      if (!k)
        throw new Error(
          "PDF・HTML・Excel（.xlsx）・CSV・テキストのファイルを選んでください。",
        );
      if (k === "free_text") return await file.text();
      kind = k;
    }
    const prepared = await buildNormalizeRequest({
      kind,
      freeText: "",
      url,
      file,
      pasteText: "",
    });
    if (!prepared.ok) throw new Error(prepared.message);
    if (!prepared.body) throw new Error("求人票を読み取れませんでした。");
    const r = await call<{ jobs: NormalizedJob[] }>("/api/jobgen/normalize", {
      method: "POST",
      body: JSON.stringify(prepared.body),
    });
    const found = r.jobs.filter((j) => j.source_text.trim());
    if (!found.length)
      throw new Error(
        "求人票の本文を読み取れませんでした。画像だけのPDFなら、本文を貼り付けてください。",
      );
    if (found.length === 1) return found[0]?.source_text ?? null;
    setJobs(found);
    setPick(0);
    setMessage(
      "このファイルには求人が複数あります。下で選んでから、もう一度押してください。",
    );
    return null;
  };
  const clearSource = () => {
    setJobs([]);
    setPick(0);
  };
  /**
   * 「やること」の行の引き継ぎから、初稿に渡す欄 (求人に使う欄と、引き継ぎの全文。D316) を読む。
   */
  const readHandover = async () => {
    setMessage("");
    try {
      const r = await apiGet<FlowDraftResponse>(
        `/api/flow/tasks/${encodeURIComponent(fromTask)}/draft`,
        { timeoutMs: 60_000 },
      );
      if (!r.ok) throw r.error;
      const draft = r.data.groups
        .find((g) => g.drafter === "handover")
        ?.drafts.find((d) => d.id === "job_fields");
      // 値のある欄と、元の文はあったが取り出せずに空にした欄 (人が入れる) を並べる
      const fields = (draft?.fields ?? [])
        .filter(
          (f) =>
            Boolean(f.current?.trim()) ||
            f.source.includes("から取り出せませんでした"),
        )
        .map((f) => ({
          label: f.label,
          value: f.current ?? "",
          source: f.source,
        }));
      setHandoverNotes(draft?.warnings ?? []);
      if (!fields.length) {
        setHandover(null);
        setMessage(
          "この行には、初稿に渡せる引き継ぎの欄がありません（担当と管理者だけが見られます）。求人票を貼り付けてください。",
        );
        return;
      }
      setHandover(fields);
    } catch {
      setMessage("引き継ぎを読めませんでした。");
    }
  };

  const load = useCallback(
    () =>
      loadRuns(dealId).then(
        (found) => {
          setRuns(found);
          setListError("");
        },
        (e: unknown) => {
          setListError(
            e instanceof Error ? e.message : "一覧を読み込めませんでした",
          );
        },
      ),
    [dealId],
  );

  useEffect(() => {
    if (runId) return; // 結果を開くときは、下でまとめて読む
    const t = window.setTimeout(() => {
      void load();
    }, 0);
    return () => {
      window.clearTimeout(t);
    };
  }, [load, runId]);
  const anyRunning = runs.some((r) => r.status === "running");
  useEffect(() => {
    if (!anyRunning) return;
    const t = window.setInterval(() => {
      if (!document.hidden) void load();
    }, RUNS_POLL_MS);
    return () => {
      window.clearInterval(t);
    };
  }, [anyRunning, load]);

  const start = async (body: Record<string, unknown>) => {
    setBusy(true);
    setMessage("");
    try {
      await call<{ id: string }>("/api/jobgen/auto/runs", {
        method: "POST",
        body: JSON.stringify(dealId ? { ...body, deal_id: dealId } : body),
      });
      setMessage(
        typeof body.mtg_text === "string" && body.mtg_text.trim()
          ? "作り始めました。MTGの記録を読むので10〜15分ほどかかります。この画面を閉じても裏で進みます。"
          : "作り始めました。初稿は数分でできます。この画面を閉じても裏で進みます。",
      );
      await load();
      return true;
    } catch (e) {
      setMessage(e instanceof Error ? e.message : "始められませんでした");
      return false;
    } finally {
      setBusy(false);
    }
  };

  const open = async (id: string) => {
    try {
      const { run } = await call<{ run: AutoRun & { result: AutoResult | null } }>(
        `/api/jobgen/auto/runs/${encodeURIComponent(id)}`,
      );
      if (dealId && run.deal_id !== dealId)
        throw new Error("この案件で作った求人ではないため、開きませんでした。");
      if (!run.result)
        throw new Error("まだできていません。下の一覧で進み具合を確かめてください。");
      onOpen(run, run.result);
      // 結果の欄は開くまで隠れているので、描かれてから送る。
      window.setTimeout(() => {
        document
          .getElementById("res-hrhacker")
          ?.scrollIntoView({ behavior: "smooth" });
      }, 100);
    } catch (e) {
      setMessage(e instanceof Error ? e.message : "開けませんでした");
    }
  };

  // 案件のページの「開く」から来たときは、その結果を読み込んで見せる。
  const openRef = useRef(open);
  useEffect(() => {
    openRef.current = open;
  });
  useEffect(() => {
    if (!runId) return;
    let closed = false;
    // 一覧が後から入って結果の位置がずれないよう、一覧を読んでから開く。
    const t = window.setTimeout(() => {
      void load().then(() => {
        if (!closed) void openRef.current(runId);
      });
    }, 0);
    return () => {
      closed = true;
      window.clearTimeout(t);
    };
  }, [runId, load]);

  return (
    <div className="panel jg-auto" aria-label="裏で作る">
      {dealId ? (
        <div className="jg-auto-deal" role="group" aria-label="案件">
          <p>
            <b>案件：{deal.name || `ID ${dealId}`}</b>
            <br />
            下の「裏で作る」で作った求人だけが、この案件に残ります。
          </p>
          {deal.check === "loading" ? (
            <p role="status">案件を確かめています…</p>
          ) : null}
          {deal.check === "blocked" ? (
            <p className="err">
              この案件を開けません。案件管理から開き直してください。
            </p>
          ) : null}
          {deal.check === "unverified" ? (
            <p className="err">
              案件を確かめられていません。このまま作れますが、案件が違っていないか、先に案件のページで確かめてください。
            </p>
          ) : null}
          <p>
            <a href={dealPageUrl(dealId)}>← 案件のページに戻る</a>
            <a href="/app/jobgen">案件を決めずに作る</a>
          </p>
        </div>
      ) : null}
      <h2>裏で作る（MiniMax）</h2>
      <p className="note">
        顧客の求人票だけなら初稿、初回MTGの記録もあれば MTG
        を反映して作ります。作るのは84列の本文です。初稿は数分、MTGの記録を入れると10〜15分ほどかかります。閉じても裏で進み、下の一覧から開けます。
      </p>
      <label htmlFor="autoTitle">職種名</label>
      <input
        id="autoTitle"
        type="text"
        value={title}
        maxLength={60}
        onChange={(e) => {
          setTitle(e.target.value);
        }}
        disabled={busy}
      />
      <label>顧客の求人票</label>
      {fromTask ? (
        <div
          className="jg-handover"
          role="group"
          aria-label="引き継ぎから渡す欄"
        >
          <p>
            <button
              type="button"
              className="btn"
              disabled={busy}
              onClick={() => {
                void readHandover();
              }}
            >
              引き継ぎを読む
            </button>{" "}
            <span className="note">
              職種・人数・入社の時期などの欄と、引き継ぎの全文を読みます。全文は AI（MiniMax）に渡すだけで、できた初稿の記録には残しません。
            </span>
          </p>
          {handoverNotes.map((n) => (
            <p key={n} className="note">
              {n}
            </p>
          ))}
          {handover ? (
            <>
              <p className="note">
                AI に渡すのは下の欄です。渡したくない内容は消すか直してから、「この欄で初稿を作る」を押してください。
              </p>
              {handover.map((f, i) => (
                <div key={f.label} className="jg-handover-field">
                  <label htmlFor={`hf-${String(i)}`}>{f.label}</label>
                  <textarea
                    id={`hf-${String(i)}`}
                    rows={f.label === HANDOVER_ALL ? 8 : 2}
                    value={f.value}
                    maxLength={f.label === HANDOVER_ALL ? 5000 : 500}
                    disabled={busy}
                    onChange={(e) => {
                      const v = e.target.value;
                      setHandover((cur) =>
                        (cur ?? []).map((x, j) =>
                          j === i ? { ...x, value: v } : x,
                        ),
                      );
                    }}
                  />
                  {f.source ? (
                    <span className="note">根拠：{f.source}</span>
                  ) : null}
                  <button
                    type="button"
                    className="btn"
                    disabled={busy}
                    onClick={() => {
                      setHandover((cur) =>
                        (cur ?? []).filter((_, j) => j !== i),
                      );
                    }}
                  >
                    {f.label}を消す
                  </button>
                </div>
              ))}
              <p>
                <button
                  type="button"
                  className="btn primary"
                  disabled={
                    busy || dealStops || !handover.some((f) => f.value.trim())
                  }
                  onClick={() => {
                    void (async () => {
                      const ok = await start({
                        stage: "first",
                        title,
                        posting_text: source === "paste" ? posting : "",
                        mtg_text: "",
                        handover_fields: handover
                          .filter((f) => f.value.trim())
                          .map((f) => ({ label: f.label, value: f.value })),
                        from_task: fromTask,
                      });
                      if (ok) {
                        setHandover(null);
                        setHandoverNotes([]);
                      }
                    })();
                  }}
                >
                  この欄で初稿を作る
                </button>{" "}
                <span className="note">
                  引き継ぎだけでは給与・勤務時間・休日などは埋まりません。顧客の今の求人票があれば、下の欄に貼ってから押すと一緒に使います。
                </span>
              </p>
            </>
          ) : null}
        </div>
      ) : null}
      <div className="tabs" role="tablist" aria-label="求人票の入れ方">
        {(
          [
            ["paste", "貼り付け"],
            ["url", "URL"],
            ["file", "ファイル（PDF・HTML・Excel・CSV）"],
          ] as const
        ).map(([k, label]) => (
          <button
            key={k}
            type="button"
            role="tab"
            aria-selected={source === k}
            className={`tab${source === k ? " on" : ""}`}
            disabled={busy}
            onClick={() => {
              setSource(k);
              clearSource();
            }}
          >
            {label}
          </button>
        ))}
      </div>
      {source === "paste" ? (
        <textarea
          id="autoPosting"
          aria-label="顧客の求人票"
          value={posting}
          onChange={(e) => {
            setPosting(e.target.value);
          }}
          disabled={busy}
          placeholder="顧客からもらった求人票の本文を貼り付けてください。"
        />
      ) : null}
      {source === "url" ? (
        <input
          id="autoUrl"
          type="url"
          aria-label="求人票のURL"
          value={url}
          onChange={(e) => {
            setUrl(e.target.value);
            clearSource();
          }}
          disabled={busy}
          placeholder="https://…（他の媒体の掲載ページなど）"
        />
      ) : null}
      {source === "file" ? (
        <>
          <input
            id="autoFile"
            type="file"
            aria-label="求人票のファイル"
            accept={FILE_ACCEPT}
            onChange={(e) => {
              setFile(e.target.files?.[0] ?? null);
              clearSource();
            }}
            disabled={busy}
          />
          <div className="hint">
            ハローワークの求人票などの PDF（文字の入ったもの）、求人ページの
            HTML、Excel（.xlsx）・CSV（1行1求人）が読めます。
          </div>
        </>
      ) : null}
      {jobs.length > 1 ? (
        <div>
          <label htmlFor="autoPick">使う求人</label>
          <select
            id="autoPick"
            value={pick}
            onChange={(e) => {
              setPick(Number(e.target.value));
            }}
            disabled={busy}
          >
            {jobs.map((j, i) => (
              <option key={i} value={i}>
                {j.title_hint || `求人 ${String(i + 1)}`}
              </option>
            ))}
          </select>
        </div>
      ) : null}
      <label htmlFor="autoMtg">初回MTGの文字起こし・メモ（任意）</label>
      <textarea
        id="autoMtg"
        value={mtg}
        onChange={(e) => {
          setMtg(e.target.value);
        }}
        disabled={busy}
        placeholder="MTG の後なら貼り付けてください。求人票が無くても作れます。"
      />
      <input
        id="autoMtgFile"
        type="file"
        aria-label="初回MTGの文字起こしのファイル"
        accept=".vtt,.txt"
        onChange={(e) => {
          const f = e.target.files?.[0];
          if (!f) return;
          void f.text().then((t) => {
            setMtg(/\.vtt$/i.test(f.name) ? vttToText(t) : t);
          });
        }}
        disabled={busy}
      />
      <div className="hint">
        Zoom
        の文字起こしのファイル（.vtt）やテキスト（.txt）を選ぶと、上の欄に読み込みます。
      </div>
      <div style={{ marginTop: "8px" }}>
        <button
          type="button"
          className="btn"
          disabled={
            busy ||
            dealStops ||
            (!mtg.trim() &&
              ((source === "paste" && !posting.trim()) ||
                (source === "url" && !url.trim()) ||
                (source === "file" && !file)))
          }
          onClick={() => {
            void (async () => {
              setBusy(true);
              setMessage("");
              let text: string | null = "";
              try {
                const hasPosting =
                  (source === "paste" && posting.trim()) ||
                  (source === "url" && url.trim()) ||
                  (source === "file" && file);
                if (hasPosting) {
                  setMessage("求人票を読み取っています…");
                  text = await resolvePosting();
                }
              } catch (e) {
                setMessage(
                  e instanceof Error
                    ? e.message
                    : "求人票を読み取れませんでした。",
                );
                setBusy(false);
                return;
              }
              setBusy(false);
              if (text === null) return;
              const stage = mtg.trim() ? "full" : "first";
              const ok = await start({
                stage,
                title,
                posting_text: text,
                mtg_text: mtg,
              });
              if (ok) {
                setPosting("");
                setMtg("");
                setUrl("");
                setFile(null);
                clearSource();
              }
            })();
          }}
        >
          {mtg.trim() ? "MTGを反映して作る" : "初稿を作る"}
        </button>
      </div>
      {message ? <p role="status">{message}</p> : null}

      <h3>{dealId ? "この案件で作ったもの" : "作ったもの"}</h3>
      {listError ? <p className="err">{listError}</p> : null}
      {runs.length === 0 && !listError ? (
        <p className="note">まだありません。</p>
      ) : null}
      <ul className="jg-auto-list">
        {runs.map((run) => (
          <li key={run.id}>
            <div>
              <b>{run.title || "（職種名なし）"}</b>{" "}
              <span className="tag">{STAGE_LABEL[run.stage]}</span>{" "}
              <span className="note">
                {when(run.created_at)}・{run.created_by.split("@")[0]}
              </span>
              {!dealId && run.deal_id ? (
                <>
                  {" "}
                  {/* この画面は旧画面の枠の中にも出るので、案件は新しいタブで開く */}
                  <a
                    href={dealPageUrl(run.deal_id)}
                    target="_blank"
                    rel="noreferrer"
                  >
                    ↗ 案件を開く
                  </a>
                </>
              ) : null}
            </div>
            <div>
              {run.status === "running" ? (
                <span>作成中：{run.step ?? "順番待ち"}</span>
              ) : null}
              {run.status === "failed" ? (
                <span className="err">止まりました：{run.error}</span>
              ) : null}
              {run.status === "done" ? (
                <>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => {
                      void open(run.id);
                    }}
                  >
                    開く
                  </button>{" "}
                  {run.stage === "first" ? (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        setFullFor(fullFor === run.id ? null : run.id);
                        setFullMtg("");
                      }}
                    >
                      初回MTGで完全体を作る
                    </button>
                  ) : null}
                </>
              ) : null}
            </div>
            {fullFor === run.id ? (
              <div>
                <label htmlFor={`fullMtg-${run.id}`}>
                  初回MTGの文字起こし・メモ
                </label>
                <textarea
                  id={`fullMtg-${run.id}`}
                  value={fullMtg}
                  onChange={(e) => {
                    setFullMtg(e.target.value);
                  }}
                  disabled={busy}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={busy || dealStops || !fullMtg.trim()}
                  onClick={() => {
                    void start({
                      stage: "full",
                      title: run.title,
                      mtg_text: fullMtg,
                      base_run_id: run.id,
                    }).then((ok) => {
                      if (ok) setFullFor(null);
                    });
                  }}
                >
                  この初稿を土台に作る
                </button>
              </div>
            ) : null}
          </li>
        ))}
      </ul>
    </div>
  );
}
