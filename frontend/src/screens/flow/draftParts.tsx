// 下書き 1 つの共通の見せ方と、部品ごとの画面（drafts/*.tsx）に渡すもの。
// 書く値・送る文は、スイッチが OFF でも必ず見せる。
import type { FlowPaymentMarksSaved } from "../../generated/FlowPaymentMarksSaved";
import { withBack } from "../../shared/backToFlow";
import { useState } from "react";
import type { FlowActionStatus } from "../../generated/FlowActionStatus";
import type { FlowDraft } from "../../generated/FlowDraft";
import type { FlowDraftGroup } from "../../generated/FlowDraftGroup";
import type { FlowDraftResponse } from "../../generated/FlowDraftResponse";
import type { FlowTask } from "../../generated/FlowTask";
import type { WouldWrite } from "../../generated/WouldWrite";
import { formatDateTimeJst } from "../job-copy/format";
import { formatCount } from "./flowModel";

/** まとめて入れる入金の印 1 つ。base は見ていた値、value が空なら取り消し。 */
export interface PaymentMark {
  deal_id: string;
  value: string;
  base: string;
}

export interface DraftViewProps {
  task: FlowTask;
  group: FlowDraftGroup;
  /** 応答の全体（ほかの部品の下書き・この取引の記録を見るとき）。 */
  response: FlowDraftResponse;
  /** 書く・送る・記録の途中（ボタンを押せなくする）。 */
  busy: boolean;
  /** 「この案で書く」「作る」。choice は choose が one のときに選んだ番号。 */
  act: (draft: FlowDraft, choice: number | null) => Promise<void>;
  /** 「分からない」の結果を入れる（管理者だけ。response.viewer_can_settle のとき）。 */
  settle: (draftId: string, done: boolean, result: string) => Promise<void>;
  /** HR_HR 側の記録を入れる（HubSpot には書かない。担当と管理者だけ）。入ったら true。 */
  saveRecord: (kind: string, value: string, subId?: string) => Promise<boolean>;
  /** ほかの取引の記録を入れる（入金の印）。base は見ていた値。入ったら true。 */
  saveDealRecord?: (dealId: string, kind: string, value: string, base: string) => Promise<boolean>;
  /** 入金の印をまとめて入れる・取り消す。入らなければ null。 */
  savePaymentMarks?: (marks: PaymentMark[]) => Promise<FlowPaymentMarksSaved | null>;
  /** 下書きを作り直す（部品の中で HR_HR の記録を変えたあと）。 */
  reload?: () => Promise<void>;
}

/** 担当でない人に、外したものの代わりに出す文。 */
export const OWNER_ONLY = "担当の人だけが見られます。";

const EMPTY = "（空）";
const CHANNEL_LABEL = { slack: "Slack", zoom: "Zoom" } as const;

function fromText(w: WouldWrite): string {
  return w.from_text ?? w.from ?? EMPTY;
}

/** 出すものがある部品か。下書きを作らなかった部品は、見出しだけ残さない。 */
export function hasContent(g: FlowDraftGroup): boolean {
  return g.error !== null || g.drafts.length > 0 || g.hidden_drafts > 0 || g.actions.length > 0;
}

/** 開いてよいリンクだけにする（https と社内の画面）。 */
export function safeHref(url: string | null): string | null {
  if (url === null) return null;
  return url.startsWith("https://") || /^\/app\/[^/]/.test(url) ? url : null;
}

/** 本文を人に渡す部品（引き継ぎの 4 行・報告書・継続の提案）。メール・貼る文のほかは、これだけにコピーを付ける。 */
const HANDED_OVER = new Set(["handover", "regular_report", "renewal_proposal"]);

/** 本文が、人に送る文・渡す文か（説明や確かめることの一覧にはコピーを付けない）。 */
export function isTextToSend(draft: FlowDraft, drafter: string): boolean {
  if (draft.kind === "mail" || draft.mail !== null || HANDED_OVER.has(drafter)) return true;
  // 知らせの文。送る口が別にあるもの（朝のまとめの説明）は、貼る文ではない
  return draft.kind === "notice" && draft.would_send.length === 0;
}

/** 作り手の名前（表・設定の名前）を、画面に出す前に外す。 */
export function plainText(text: string): string {
  return text
    .replace(/（flow_[a-z_]+ の [a-z_]+）/g, "")
    .replace(/\bFLOW_[A-Z0-9_]+\b/g, "設定");
}

export function CopyButton({ text, label }: { text: string; label: string }) {
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      setState("copied");
    } catch {
      setState("failed");
    }
  }
  return (
    <button type="button" className="jc-button" onClick={() => void copy()}>
      {state === "copied"
        ? "コピーしました"
        : state === "failed"
          ? "コピーできません。選んでコピーしてください"
          : label}
    </button>
  );
}

/** 「分からない」の結果を、管理者が相手の画面で確かめて入れる所。 */
function SettleBlock({
  draftId,
  busy,
  settle,
}: {
  draftId: string;
  busy: boolean;
  settle: DraftViewProps["settle"];
}) {
  const [result, setResult] = useState("");
  return (
    <div className="flow-settle">
      <p>相手の画面で確かめてから、結果を入れてください。</p>
      <label>
        会議の URL など（あれば）
        <input
          type="text"
          value={result}
          maxLength={500}
          disabled={busy}
          onChange={(event) => {
            setResult(event.currentTarget.value);
          }}
        />
      </label>
      <button
        type="button"
        className="jc-button"
        disabled={busy}
        onClick={() => void settle(draftId, true, result)}
      >
        できていた
      </button>
      <button
        type="button"
        className="jc-button"
        disabled={busy}
        onClick={() => void settle(draftId, false, "")}
      >
        できていなかった（もう一度押せるようにする）
      </button>
    </div>
  );
}

function ActionNote({ action, canSettle }: { action: FlowActionStatus; canSettle: boolean }) {
  const when = formatDateTimeJst(action.at);
  const unknown = !action.can_settle
    ? "できたかどうかを確かめている途中です。10 分ほどたってから作り直すと結果が出ます"
    : canSettle
      ? "できたかどうか分かりません"
      : "できたかどうか分かりません。管理者が確かめて結果を入れるまで、もう一度は押せません";
  const head = {
    reserved: "実行しています",
    done: "済み",
    failed: "できませんでした（何も変わっていません）",
    unknown,
  }[action.state];
  return (
    <p className={`flow-action-note flow-action-${action.state}`} role="status">
      <b>{head}</b>
      <span>
        {action.by} ・ {when}
      </span>
      {action.choice_label !== "" && <span>選んだ案: {action.choice_label}</span>}
      {action.result !== "" && <span>{action.result}</span>}
      {action.settled_by !== null && <span>結果を入れた人: {action.settled_by}</span>}
    </p>
  );
}

/** 書く・送るの一覧と、押す所。 */
function ActBlock({
  draft,
  action,
  response,
  busy,
  act,
  settle,
}: {
  draft: FlowDraft;
  action: FlowActionStatus | undefined;
} & Pick<DraftViewProps, "response" | "busy" | "act" | "settle">) {
  const [choice, setChoice] = useState<number | null>(null);
  const pick = draft.choose === "one";
  const total = draft.would_write.length + draft.would_send.length;
  if (total === 0) return null;
  const pressable =
    response.viewer_is_owner &&
    draft.switch?.mode === "button" &&
    (action === undefined || action.state === "failed");
  const name = `flow-choice-${draft.id}`;
  const chooser = (i: number, label: string) =>
    pick && (
      <input
        type="radio"
        name={name}
        aria-label={label}
        checked={choice === i}
        disabled={!pressable || busy}
        onChange={() => {
          setChoice(i);
        }}
      />
    );
  return (
    <div className="flow-would">
      {draft.would_write.length > 0 && (
        <table className="flow-table">
          <caption>HubSpot に書く値{pick ? "（1 つ選ぶ）" : ""}</caption>
          <thead>
            <tr>
              <th scope="col">項目</th>
              <th scope="col">今の値</th>
              <th scope="col">書く値</th>
            </tr>
          </thead>
          <tbody>
            {draft.would_write.map((w, i) => {
              const to = w.to_text ?? w.to;
              return (
                <tr key={`${w.id}:${w.property}:${w.to}`}>
                  <th scope="row">
                    {chooser(i, `${w.label} ${to}`)} {w.label}
                  </th>
                  <td>{fromText(w)}</td>
                  <td>
                    <span aria-hidden="true">→ </span>
                    {to === "" ? EMPTY : to}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
      {draft.would_send.length > 0 && (
        <ul className="flow-would-send">
          {draft.would_send.map((s, i) => (
            <li key={`${s.channel}:${s.to}:${s.summary}`}>
              {chooser(i, s.summary)}
              <b>{CHANNEL_LABEL[s.channel]}</b> {s.to}: {s.summary}
            </li>
          ))}
        </ul>
      )}
      {action !== undefined && (
        <ActionNote action={action} canSettle={response.viewer_can_settle} />
      )}
      {action?.state === "unknown" && action.can_settle && response.viewer_can_settle && (
        <SettleBlock draftId={draft.id} busy={busy} settle={settle} />
      )}
      {pressable ? (
        <button
          type="button"
          className="jc-button"
          disabled={busy || (pick && choice === null)}
          onClick={() => void act(draft, pick ? choice : null)}
        >
          {draft.would_write.length > 0 ? "この案で書く" : "この案で実行する"}
        </button>
      ) : (
        action === undefined && (
          <p className="flow-off">
            {draft.would_write.some((w) => w.property === "hubspot_owner_id")
              ? "取引の担当は、この画面からは替えられません。HubSpot の取引を開いて替えてください。"
              : draft.switch?.mode === "auto"
                ? "自動で実行する設定です。"
                : draft.switch?.mode === "button"
                  ? "押せるのは担当の人だけです。"
                  : "いまは見るだけの設定です。書き込みも送信もしません。"}
          </p>
        )
      )}
    </div>
  );
}

function sizeText(bytes: number): string {
  return bytes < 1024 * 1024
    ? `${String(Math.max(1, Math.round(bytes / 1024)))} KB`
    : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** ファイルのダウンロードの URL（見ていた下書きと違えば、サーバーが断る）。 */
function fileHref(taskKey: string, drafter: string, draft: FlowDraft, name: string): string {
  const query = new URLSearchParams({
    drafter,
    draft_id: draft.id,
    name,
    built_at: draft.built_at,
  });
  return `/api/flow/tasks/${encodeURIComponent(taskKey)}/draft/file?${query.toString()}`;
}

/** 下書き 1 つ。 */
export function DraftCard({
  draft,
  task,
  group,
  response,
  busy,
  act,
  settle,
}: Pick<DraftViewProps, "task" | "group" | "response" | "busy" | "act" | "settle"> & {
  draft: FlowDraft;
}) {
  const action = group.actions.find((a) => a.draft_id === draft.id);
  return (
    <section className="flow-draft" aria-label={draft.title}>
      <h4>{draft.title}</h4>
      {draft.warnings.length > 0 && (
        <ul className="flow-warnings" aria-label="確かめてください">
          {draft.warnings.map((w) => (
            <li key={w}>
              <span aria-hidden="true">▲ </span>
              {plainText(w)}
            </li>
          ))}
        </ul>
      )}
      {draft.fields.length > 0 && (
        <table className="flow-table">
          <thead>
            <tr>
              <th scope="col">項目</th>
              <th scope="col">今の値</th>
              <th scope="col">案</th>
              <th scope="col">元</th>
            </tr>
          </thead>
          <tbody>
            {draft.fields.map((f) => (
              <tr key={f.label}>
                <th scope="row">{f.label}</th>
                <td>{f.current ?? "—"}</td>
                <td>{f.proposed ?? "—"}</td>
                <td>{plainText(f.source)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {draft.mail !== null && (
        <dl className="flow-mail">
          <dt>宛先</dt>
          <dd>{draft.mail.to.join("、") || "（宛先が分かりません）"}</dd>
          {draft.mail.cc.length > 0 && (
            <>
              <dt>CC</dt>
              <dd>{draft.mail.cc.join("、")}</dd>
            </>
          )}
          <dt>件名</dt>
          <dd>
            {draft.mail.subject}{" "}
            <CopyButton text={draft.mail.subject} label="件名をコピー" />
          </dd>
        </dl>
      )}
      {draft.body_text !== null && (
        <>
          <pre className="flow-body-text">{draft.body_text}</pre>
          {isTextToSend(draft, group.drafter) && (
            <CopyButton text={draft.body_text} label="本文をコピー" />
          )}
        </>
      )}
      {draft.files.length > 0 && (
        <ul className="flow-files" aria-label="ファイル">
          {draft.files.map((f) => (
            <li key={f.name}>
              <a href={fileHref(task.key, group.drafter, draft, f.name)} download={f.name}>
                {f.name}
              </a>{" "}
              <small>{sizeText(f.size)}</small>
            </li>
          ))}
        </ul>
      )}
      <ActBlock
        draft={draft}
        action={action}
        response={response}
        busy={busy}
        act={act}
        settle={settle}
      />
      {draft.hidden_sources > 0 && (
        <p className="flow-off">
          根拠 {formatCount(draft.hidden_sources)} 件は、
          {response.viewer_is_owner ? "取引の担当と管理者だけが見られます。" : OWNER_ONLY}
        </p>
      )}
      {draft.sources.length > 0 && (
        <details className="flow-sources">
          <summary>根拠（{draft.sources.length}）</summary>
          <ul>
            {draft.sources.map((s, i) => {
              const href = safeHref(s.url);
              return (
                <li key={`${String(i)}:${s.label}`}>
                  {href === null ? (
                    s.label
                  ) : (
                    <a href={withBack(href)} target="_blank" rel="noreferrer">
                      {s.label}
                    </a>
                  )}
                  {s.at !== null && <small> {s.at}</small>}
                  {s.quote !== null && <q>{s.quote}</q>}
                </li>
              );
            })}
          </ul>
        </details>
      )}
    </section>
  );
}
