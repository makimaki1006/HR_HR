// OK にした直しを、求人の下書き（案件管理の「手で直した案」）に入れる。
// 押す前に、どの欄が何から何に変わるかと、今の下書き（だれの・いつの）を全部見せる。保存は案件管理の下書きと同じ道で、
// 媒体への公開・送信にはつながない。途中で失敗したときは「入った」と見せない。
// 結果が分からない失敗（5xx・待ち時間切れ・通信切れ）は「入ったか確かめられません」とし、同じ操作の番号で確かめる
// （案件管理の手で直した案の保存と同じ扱い）。
import { useEffect, useState } from "react";
import {
  ApiHttpError,
  AuthRequiredError,
  apiGet,
  apiPost,
  type ApiError,
} from "../../api/client";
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

/** 保存とその結果の確かめの待ち時間（案件管理の手で直した案の保存と同じ）。 */
const SAVE_TIMEOUT_MS = 120_000;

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
      case "draft_unreadable":
        return "この求人の今の下書きを読めないため、上書きしないように止めました。何も入れていません。案件管理でもこの下書きは開けないので、管理者に「この求人の下書きが読めない」と知らせてください。";
      case "already_applied":
        return "OK にした直しは、どれも今の下書きにすでに入っています。何も入れていません。";
      case "operation_id_conflict":
        return "同じ操作の番号が別の内容で使われています。もう一度確かめてください。何も入れていません。";
    }
  }
  return fallback(error);
}

/** 失敗したと分かっている（何も入っていないと言える）か。5xx・待ち時間切れ・通信切れは結果が分からない。 */
export function certainlyNotSaved(error: ApiError): boolean {
  if (error instanceof AuthRequiredError) return true;
  return error instanceof ApiHttpError && error.status < 500;
}

/** 入らなかった（failed）ときの理由。内部の言葉は出さない。 */
export function failedText(code: string): string {
  switch (code) {
    case "draft_conflict":
      return "保存する前に、ほかの人がこの求人の下書きか掲載中の文を変えました";
    case "draft_forbidden":
      return "下書きを保存できる設定・権限ではありません";
    case "listing_media_unknown":
      return "媒体が分からない求人です";
    case "draft_write_failed":
    case "draft_read_failed":
      return "HubSpot に保存できませんでした";
    default:
      return "理由は分かりません";
  }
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

function NowText({ label, text }: { label: string; text: string }) {
  return (
    <div className="fm-now">
      <h4>{label}のこの欄の全文</h4>
      <pre>{text || "（空）"}</pre>
    </div>
  );
}

function Diffs({
  option,
  beforeLabel,
}: {
  option: FixDraftOption;
  /** 「（いま）」の中身: 重ねるときは今の下書き、掲載中の文から作るときは掲載中の文。 */
  beforeLabel: string;
}) {
  return (
    <>
      {option.already.length ? (
        <div className="fm-notice">
          <p>
            次の直しは、すでに入っています（掲載中の文に当てた結果と、
            {beforeLabel}
            のその欄が同じです。入れ直しません）。
          </p>
          <ul>
            {option.already.map((n, i) => (
              <li key={`${n.field}-${String(i)}`}>
                {n.field}:「{n.replace_from}」→「{n.replace_to || "（消す）"}」
                <NowText label={beforeLabel} text={n.now} />
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {option.repeated.length ? (
        <div className="fm-warn">
          <p>
            次の直しは、直す元の文が同じ欄にほかにもあります。最初の 1
            か所だけが変わります。下の全文で確かめてください。
          </p>
          <ul>
            {option.repeated.map((r, i) => (
              <li key={`${r.field}-${String(i)}`}>
                {r.field}:「{r.text}」が {r.count} か所
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {option.not_applied.length ? (
        <div className="fm-warn">
          <p>
            次の直しは当てられないため、この入れ方では下書きに入れられません（一部だけは入れません）。
          </p>
          <ul>
            {option.not_applied.map((n, i) => (
              <li key={`${n.field}-${String(i)}`}>
                {n.field}:「{n.replace_from}」→「{n.replace_to || "（消す）"}」
                <NowText label={beforeLabel} text={n.now} />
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
            <h4>
              {c.field}（{beforeLabel}）
            </h4>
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
  itemsKey,
  disabled,
  fallbackError,
  onHold,
}: {
  dealId: string;
  meetingUuid: string;
  listingId: string;
  title: string;
  /** OK にした直し。結果を確かめている間に OK を全部外すと空になる。 */
  items: DraftChange[];
  /** OK にした直しの並び（変われば、確かめた内容は使えない）。 */
  itemsKey: string;
  disabled: boolean;
  fallbackError: (e: ApiError) => string;
  /** 結果を確かめる操作・結果を見せている間は true（親は OK を外しても、この求人の欄を残す）。 */
  onHold?: (listingId: string, title: string, hold: boolean) => void;
}) {
  const [preview, setPreview] = useState<FixDraftPreview | null>(null);
  const [base, setBase] = useState<Base | null>(null);
  const [opId, setOpId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [result, setResult] = useState<FixDraftResult | null>(null);
  // 保存の結果が分からない（5xx・待ち時間切れ・通信切れ）
  const [unsure, setUnsure] = useState(false);
  // 結果を確かめたら、まだ見つからなかった（受け付ける前で、これから入ることもある）
  const [notFound, setNotFound] = useState(false);
  // 確かめた内容を作ったときの OK の並び
  const [previewKey, setPreviewKey] = useState("");
  // 操作の番号を作ったときの OK の並び（結果を確かめる操作がどの直しのものか）
  const [opKey, setOpKey] = useState("");
  const holding = unsure || notFound || result !== null;
  useEffect(() => {
    onHold?.(listingId, title, holding);
  }, [onHold, listingId, title, holding]);
  // OK の選び方が変わった。確かめた内容は使えない（結果を確かめる操作と番号は残す）
  const stale = preview !== null && previewKey !== itemsKey;
  const opStale = opId !== "" && opKey !== itemsKey;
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
    setUnsure(false);
    setNotFound(false);
    setPreview(null);
    setBase(null);
    const key = itemsKey;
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
    setPreviewKey(key);
    // 今の下書きが無ければ置き換わる案は無いので、掲載中の文から作る入れ方だけになる
    setBase(r.data.current ? null : "published");
    setOpId(crypto.randomUUID());
    setOpKey(key);
  };

  const insert = async (p: FixDraftPreview, b: Base) => {
    const option =
      b === "draft" && p.current ? p.current.on_draft : p.published;
    setBusy(true);
    setError("");
    setUnsure(false);
    setNotFound(false);
    const r = await apiPost<FixDraftResult>(
      "/api/fix-from-mtg/draft",
      {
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
      },
      { timeoutMs: SAVE_TIMEOUT_MS },
    );
    setBusy(false);
    if (!r.ok) {
      if (!certainlyNotSaved(r.error)) {
        // 入ったかどうか分からない。同じ操作の番号で確かめる（もう一度は押させない）
        setUnsure(true);
        return;
      }
      // 確かめた内容はもう使えない（自動でやり直さない）
      setPreview(null);
      setBase(null);
      setError(draftErrorText(r.error, fallbackError));
      return;
    }
    setResult(r.data);
    if (r.data.status !== "pending") setPreview(null);
  };

  // 結果を確かめる（案件管理の下書きの保存と同じ口。同じ操作の番号で照会する）
  const recheck = async () => {
    setBusy(true);
    setError("");
    const r = await apiGet<{ status: string; code: string }>(
      `/api/job-copy/draft-operations/${encodeURIComponent(opId)}`,
      { timeoutMs: SAVE_TIMEOUT_MS },
    );
    setBusy(false);
    if (!r.ok) {
      const body =
        r.error instanceof ApiHttpError
          ? (r.error.body as { status?: unknown; code?: unknown } | null)
          : null;
      if (
        r.error instanceof ApiHttpError &&
        r.error.status === 409 &&
        body?.status === "failed"
      ) {
        setUnsure(false);
        setNotFound(false);
        setPreview(null);
        setResult({
          status: "failed",
          code: typeof body.code === "string" ? body.code : "",
          operation_id: opId,
          listing_id: listingId,
        });
        return;
      }
      if (r.error instanceof ApiHttpError && r.error.status === 404) {
        // まだ見つからない。受け付ける前で、これから入ることもある（言い切らない）。同じ番号のまま、もう一度押せる
        setUnsure(false);
        setNotFound(true);
        setResult(null);
        return;
      }
      setError(
        "結果を確かめられませんでした。少し待ってからもう一度押してください。",
      );
      return;
    }
    setUnsure(false);
    setNotFound(false);
    const status = r.data.status;
    setResult({
      status,
      code: r.data.code,
      operation_id: opId,
      listing_id: listingId,
    });
    if (status !== "pending") setPreview(null);
  };

  const shown = stale ? null : preview;
  const chosen =
    shown && base
      ? base === "draft" && shown.current
        ? shown.current.on_draft
        : shown.published
      : null;
  const cur = shown?.current ?? null;
  const author = cur?.author ?? "作った人は不明";

  return (
    <div className="fm-draft">
      {items.length ? (
        <button
          type="button"
          disabled={disabled || busy || unsure || result?.status === "pending"}
          onClick={() => void check()}
        >
          「{title}」の {items.length} 件を下書きに入れる内容を確かめる
        </button>
      ) : (
        <p className="fm-muted">
          「{title}」には、いま OK にした直しはありません。
        </p>
      )}
      {holding && opStale ? (
        <p className="fm-muted">
          下の結果は、OK の選び方を変える前に入れようとした直しのものです。
        </p>
      ) : null}
      {stale && !holding ? (
        <p className="fm-muted">
          OK
          の選び方が変わったので、もう一度「下書きに入れる内容を確かめる」を押してください。
        </p>
      ) : null}
      {error ? <p className="fm-error">{error}</p> : null}
      {unsure ? (
        <div className="fm-draft-result" role="status">
          <p className="fm-warn">
            入ったか確かめられません（応答が返らなかったか、途中で失敗しました）。あとで入ることもあります。
            <button
              type="button"
              disabled={busy}
              onClick={() => void recheck()}
            >
              結果を確かめる
            </button>
          </p>
        </div>
      ) : null}
      {notFound ? (
        <div className="fm-draft-result" role="status">
          <p className="fm-warn">
            まだ見つかりません。受け付けの途中で、これから入ることもあります。少し待ってから「結果を確かめる」を押してください。
            {shown
              ? "もう一度「この内容で下書きに入れる」を押しても、同じ操作の番号なので二重には入りません。"
              : ""}
            <button
              type="button"
              disabled={busy}
              onClick={() => void recheck()}
            >
              結果を確かめる
            </button>
          </p>
        </div>
      ) : null}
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
              HubSpot
              への反映を確かめている途中です。入ったかどうかは、まだ分かりません。10
              分ほどしてから「結果を確かめる」を押してください。
              <button
                type="button"
                disabled={busy}
                onClick={() => void recheck()}
              >
                結果を確かめる
              </button>
            </p>
          ) : (
            <p className="fm-error">
              下書きには入りませんでした（{failedText(result.code)}
              ）。何も入れていません。
            </p>
          )}
        </div>
      ) : null}
      {shown ? (
        <div className="fm-preview">
          <h3>「{shown.listing_title || title}」の下書きに入れる内容</h3>
          {!shown.can_write ? (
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
                    disabled={!usable(shown.published)}
                    onChange={() => {
                      setBase("published");
                    }}
                  />
                  掲載中の文から作り、今の下書き（{author}・
                  {when(cur.created_at)}{" "}
                  に作成）を置き換える。前の案は案件管理の過去の案に残ります。
                </label>
              </fieldset>
              {base !== "draft" && cur.only_in_draft.length ? (
                <p className="fm-warn">
                  置き換えると、今の下書きにだけある次の欄の直しは下書きから消えます（過去の案には残ります）:{" "}
                  {cur.only_in_draft.join("・")}
                </p>
              ) : null}
              {base === null ? (
                <>
                  <h4>今の下書きの上に重ねたとき</h4>
                  <Diffs option={cur.on_draft} beforeLabel="今の下書き" />
                  <h4>掲載中の文から作ったとき</h4>
                  <Diffs option={shown.published} beforeLabel="掲載中の文" />
                </>
              ) : null}
            </>
          ) : (
            <p className="fm-muted">
              この求人に今の下書きはありません。掲載中の文から作ります。
            </p>
          )}
          {chosen ? (
            <Diffs
              option={chosen}
              beforeLabel={base === "draft" ? "今の下書き" : "掲載中の文"}
            />
          ) : null}
          {/* 反映待ち・結果が分からない間は、もう一度入れさせない（結果は同じ操作の番号で確かめる） */}
          {unsure || result?.status === "pending" ? null : (
            <button
              type="button"
              className="fm-primary"
              disabled={
                busy || !shown.can_write || !chosen || !usable(chosen) || !base
              }
              onClick={() => {
                if (base) void insert(shown, base);
              }}
            >
              この内容で下書きに入れる
            </button>
          )}
          <p className="fm-muted">
            入れるのは OK
            にした直しだけです。掲載中の求人と媒体には何も送りません。公開は案件管理で人が押します。
          </p>
        </div>
      ) : null}
    </div>
  );
}
