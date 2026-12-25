// OK にした直しを、求人の下書き（案件管理の「手で直した案」）に入れる。
// 押す前に、どの欄が何から何に変わるかと、今の下書き（だれの・いつの）を全部見せる。保存は案件管理の下書きと同じ道で、
// 媒体への公開・送信にはつながない。途中で失敗したときは「入った」と見せない。
import { useState } from "react";
import { ApiHttpError, apiGet, apiPost, type ApiError } from "../../api/client";
import type { FixDraftOption } from "../../generated/FixDraftOption";
import type { FixDraftPreview } from "../../generated/FixDraftPreview";
import type { FixDraftResult } from "../../generated/FixDraftResult";
import type { FixQuote } from "../../generated/FixQuote";

/** OK にした直し 1 つ（直し × 当てる求人）。 */
export interface DraftChange {
  field: string;
  before: string;
  replaceFrom: string;
  replaceTo: string;
  quotes: FixQuote[];
}

type Base = "published" | "draft";

const STATUS_LABEL: Record<string, string> = {
  pending: "確認待ち",
  adopted: "採用",
  rejected: "見送り",
};

export function draftErrorText(
  error: ApiError,
  fallback: (e: ApiError) => string,
): string {
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown } | null;
    switch (body?.code) {
      case "draft_conflict":
      case "draft_changed":
        return "確かめたあとに、ほかの人がこの求人の下書きを保存しました。何も入れていません。もう一度「下書きに入れる内容を確かめる」を押して、今の下書きを見てから選び直してください。";
      case "preview_changed":
        return "確かめた内容と、いまの求人の文から作った内容が違うため、何も入れていません。もう一度確かめてください。";
      case "listing_changed":
        return "掲載中の求人の文が、修正案を作ったときから変わっています。何も入れていません。「作り直す」で案を作り直してください。";
      case "change_not_applicable":
        return "OK にした直しのうち当てられないものがあるため、何も入れていません。";
      case "airwork_not_supported":
        return "AirWork の求人は、いまは下書きに入れられません。下の「ファイルの中身を作る」で直したあとの文を作り、それを見ながら媒体の画面で直してください。";
      case "listing_media_unknown":
        return "媒体が分からない求人のため、下書きに入れられません。";
      case "listing_body_missing":
        return "求人の本文が無いため、下書きに入れられません。";
      case "draft_writes_disabled":
        return "いまは下書きを保存できない設定です。何も入れていません。";
      case "draft_rate_limited":
        return "短い間に保存が多すぎます。少し待ってから押してください。何も入れていません。";
      case "account_disabled":
        return "このアカウントは使えません。何も入れていません。";
      case "draft_queue_unavailable":
      case "record_busy":
        return "いまは保存を受け付けられません。少し待ってから押してください。何も入れていません。";
      case "draft_identity_changed":
        return "求人の番号が変わっているため、何も入れていません。";
      case "operation_id_conflict":
        return "同じ操作の番号が別の内容で使われています。もう一度確かめてください。何も入れていません。";
    }
  }
  return fallback(error);
}

function quoteRefs(items: DraftChange[]) {
  const seen = new Set<string>();
  const out: { field: string; n: number; at: string; text: string }[] = [];
  for (const c of items) {
    for (const q of c.quotes) {
      const k = `${c.field}|${String(q.n)}`;
      if (seen.has(k)) continue;
      seen.add(k);
      out.push({ field: c.field, n: q.n, at: q.at, text: q.text });
    }
  }
  return out.slice(0, 80);
}

function Diffs({ option }: { option: FixDraftOption }) {
  return (
    <>
      {option.not_applied.length ? (
        <div className="fm-warn">
          <p>
            次の直しは当てられないため、この入れ方では下書きに入れられません（一部だけは入れません）。
          </p>
          <ul>
            {option.not_applied.map((n, i) => (
              <li key={`${n.field}-${String(i)}`}>
                {n.field}:「{n.replace_from}」→「{n.replace_to || "（消す）"}」
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {option.changes.length === 0 && option.not_applied.length === 0 ? (
        <p className="fm-muted">この入れ方では、変わる欄がありません。</p>
      ) : null}
      {option.changes.map((c) => (
        <div className="fm-diff" key={c.field}>
          <div>
            <h4>{c.field}（いま）</h4>
            <pre>{c.before || "（空）"}</pre>
          </div>
          <div>
            <h4>{c.field}（下書きに入る文）</h4>
            <pre>{c.after || "（空）"}</pre>
          </div>
        </div>
      ))}
    </>
  );
}

const usable = (o: FixDraftOption) =>
  o.changes.length > 0 && o.not_applied.length === 0;

const when = (iso: string) => {
  const d = new Date(iso);
  return Number.isNaN(d.getTime())
    ? "日時は不明"
    : d.toLocaleString("ja-JP", { timeZone: "Asia/Tokyo" });
};

export function DraftInsert({
  dealId,
  meetingUuid,
  listingId,
  title,
  items,
  disabled,
  fallbackError,
}: {
  dealId: string;
  meetingUuid: string;
  listingId: string;
  title: string;
  items: DraftChange[];
  disabled: boolean;
  fallbackError: (e: ApiError) => string;
}) {
  const [preview, setPreview] = useState<FixDraftPreview | null>(null);
  const [base, setBase] = useState<Base | null>(null);
  const [opId, setOpId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [result, setResult] = useState<FixDraftResult | null>(null);
  const changes = items.map((c) => ({
    field: c.field,
    before: c.before,
    replace_from: c.replaceFrom,
    replace_to: c.replaceTo,
  }));

  const check = async () => {
    setBusy(true);
    setError("");
    setResult(null);
    setPreview(null);
    setBase(null);
    const r = await apiPost<FixDraftPreview>(
      "/api/fix-from-mtg/draft/preview",
      {
        deal_id: dealId,
        listing_id: listingId,
        meeting_uuid: meetingUuid,
        changes,
      },
    );
    setBusy(false);
    if (!r.ok) {
      setError(draftErrorText(r.error, fallbackError));
      return;
    }
    setPreview(r.data);
    // 今の下書きが無ければ置き換わる案は無いので、掲載中の文から作る入れ方だけになる
    setBase(r.data.current ? null : "published");
    setOpId(crypto.randomUUID());
  };

  const insert = async (p: FixDraftPreview, b: Base) => {
    const option =
      b === "draft" && p.current ? p.current.on_draft : p.published;
    setBusy(true);
    setError("");
    const r = await apiPost<FixDraftResult>("/api/fix-from-mtg/draft", {
      deal_id: dealId,
      listing_id: listingId,
      meeting_uuid: meetingUuid,
      changes,
      base: b,
      draft_id: p.current?.draft_id ?? null,
      base_revision: p.draft_revision,
      preview_hash: option.preview_hash,
      operation_id: opId,
      quotes: quoteRefs(items),
    });
    setBusy(false);
    if (!r.ok) {
      // 確かめた内容はもう使えない（自動でやり直さない）
      setPreview(null);
      setBase(null);
      setError(draftErrorText(r.error, fallbackError));
      return;
    }
    setResult(r.data);
    if (r.data.status !== "pending") setPreview(null);
  };

  // 反映待ちの結果を確かめる（案件管理の下書きの保存と同じ口）
  const recheck = async (res: FixDraftResult) => {
    setBusy(true);
    const r = await apiGet<{ status: string; code: string }>(
      `/api/job-copy/draft-operations/${encodeURIComponent(res.operation_id)}`,
    );
    setBusy(false);
    if (!r.ok) {
      setError(
        "結果を確かめられませんでした。少し待ってからもう一度押してください。",
      );
      return;
    }
    setResult({ ...res, status: r.data.status, code: r.data.code });
  };

  const chosen =
    preview && base
      ? base === "draft" && preview.current
        ? preview.current.on_draft
        : preview.published
      : null;
  const cur = preview?.current ?? null;
  const author = cur?.author ?? "作った人は不明";

  return (
    <div className="fm-draft">
      <button
        type="button"
        disabled={disabled || busy}
        onClick={() => void check()}
      >
        「{title}」の {items.length} 件を下書きに入れる内容を確かめる
      </button>
      {error ? <p className="fm-error">{error}</p> : null}
      {result ? (
        <div className="fm-draft-result" role="status">
          {result.status === "saved" ? (
            <p>
              下書きに入りました（掲載中の求人と媒体は変えていません）。
              <a
                href={`/app/job-copy?listing=${encodeURIComponent(result.listing_id)}`}
              >
                案件管理で今の文面と下書きを比べる
              </a>
            </p>
          ) : result.status === "pending" ? (
            <p>
              HubSpot への反映待ちです。まだ下書きには入っていません。
              <button
                type="button"
                disabled={busy}
                onClick={() => void recheck(result)}
              >
                結果を確かめる
              </button>
            </p>
          ) : (
            <p className="fm-error">
              下書きには入りませんでした（{result.code || "理由は不明"}
              ）。何も入れていません。
            </p>
          )}
        </div>
      ) : null}
      {preview ? (
        <div className="fm-preview">
          <h3>「{preview.listing_title || title}」の下書きに入れる内容</h3>
          {!preview.can_write ? (
            <p className="fm-warn">
              いまは下書きを保存できない設定です。内容だけ確かめられます。
            </p>
          ) : null}
          {cur ? (
            <>
              <p className="fm-notice">
                この求人には今の下書きがあります: {author}・
                {when(cur.created_at)} に作成・
                {STATUS_LABEL[cur.review_status] ?? "確認状態は不明"}
                {cur.mtg_date ? `・MTG（${cur.mtg_date}）から入れた案` : ""}
                {!cur.manual ? "・求人票の作成で作った案" : ""}
              </p>
              <fieldset className="fm-draft-base">
                <legend>入れ方を選んでください</legend>
                <label>
                  <input
                    type="radio"
                    name={`base-${listingId}`}
                    checked={base === "draft"}
                    disabled={!usable(cur.on_draft)}
                    onChange={() => {
                      setBase("draft");
                    }}
                  />
                  今の下書きの上に重ねる
                </label>
                <label>
                  <input
                    type="radio"
                    name={`base-${listingId}`}
                    checked={base === "published"}
                    disabled={!usable(preview.published)}
                    onChange={() => {
                      setBase("published");
                    }}
                  />
                  掲載中の文から作り、今の下書き（{author}・
                  {when(cur.created_at)}{" "}
                  に作成）を置き換える。前の案は案件管理の過去の案に残ります。
                </label>
              </fieldset>
              {base === null ? (
                <>
                  <h4>今の下書きの上に重ねたとき</h4>
                  <Diffs option={cur.on_draft} />
                  <h4>掲載中の文から作ったとき</h4>
                  <Diffs option={preview.published} />
                </>
              ) : null}
            </>
          ) : (
            <p className="fm-muted">
              この求人に今の下書きはありません。掲載中の文から作ります。
            </p>
          )}
          {chosen ? <Diffs option={chosen} /> : null}
          <button
            type="button"
            className="fm-primary"
            disabled={
              busy || !preview.can_write || !chosen || !usable(chosen) || !base
            }
            onClick={() => {
              if (base) void insert(preview, base);
            }}
          >
            この内容で下書きに入れる
          </button>
          <p className="fm-muted">
            入れるのは OK
            にした直しだけです。掲載中の求人と媒体には何も送りません。公開は案件管理で人が押します。
          </p>
        </div>
      ) : null}
    </div>
  );
}
