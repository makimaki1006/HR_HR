// /app/fix-from-mtg: MTG の文字起こしから、求人のどこをどう直すかを、発言の引用つきで並べる。
// テスターにだけ返る。OK にした直しは、確かめてから求人の下書き（案件管理の手で直した案）に入れられる（DraftInsert）。
// 掲載中の求人と媒体には何も送らない。
import { useCallback, useEffect, useRef, useState } from "react";
import {
  ApiHttpError,
  apiGet,
  apiPost,
  AuthRequiredError,
  type ApiError,
} from "../../api/client";
import type { FixMeeting } from "../../generated/FixMeeting";
import type { FixMeetingsResponse } from "../../generated/FixMeetingsResponse";
import type { FixProposal } from "../../generated/FixProposal";
import type { FixQuote } from "../../generated/FixQuote";
import type { FixTarget } from "../../generated/FixTarget";
import type { FixRunResponse } from "../../generated/FixRunResponse";
import { DraftInsert } from "./DraftInsert";

const RUN_TIMEOUT_MS = 620_000;

export function errorText(error: ApiError): string {
  if (error instanceof AuthRequiredError)
    return "ログインが切れています。開き直してログインしてください。";
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown; error?: unknown } | null;
    const code = body?.code ?? body?.error;
    switch (code) {
      case "consulting_tester_only":
        return "この画面は、いまは決まった人だけが使えます。";
      case "deal_not_yours":
        return "MTG の文字起こしを使えるのは、この案件の担当コンサルと管理者だけです。";
      case "deal_access_unknown":
        return "この案件の担当を確かめられませんでした。少し待ってからもう一度押してください。";
      case "invalid_record_id":
        return "取引の番号か URL を入れてください。";
      case "mtg_sheet_unavailable":
        return "MTG の一覧（コンサルKPI のシート）を読めませんでした。少し待ってからもう一度押してください。";
      case "mtg_not_in_deal":
        return "この MTG は、この取引の録画ではありません。一覧から選び直してください。";
      case "recording_not_found":
      case "transcript_not_found":
        return "この MTG の文字起こしが Zoom にありません。";
      case "zoom_not_configured":
      case "zoom_unreachable":
      case "zoom_failed":
        return "Zoom から録画を読めませんでした。少し待ってからもう一度押してください。";
      case "no_listing_in_deal":
        return "この取引に、読める求人（HRハッカー・AirWork）がありません。";
      case "fix_busy":
        return "ほかの修正案を作っています。終わってからもう一度押してください。";
      case "fix_timeout":
      case "fix_ai_timeout":
        return "AI が 10 分以内に答えを返しませんでした。少し待ってからもう一度押してください。";
      case "fix_ai_bad_answer":
        return "AI の答えを読めませんでした（空の答え・断りの文・別の形の答え）。直す所が無いという意味ではありません。少し待ってから「修正案を作る」をもう一度押してください。";
      case "fix_ai_cut_off":
        return "AI が考えるうちに答えの長さの上限に達し、案を 1 件も読めませんでした。直す所が無いという意味ではありません。少し待ってから「修正案を作る」をもう一度押してください。";
      case "change_not_applicable":
        return "選んだ直しを、いまの求人の文に当てられませんでした。作り直してください。";
      case "fix_ai_not_configured":
      case "fix_ai_failed":
      case "fix_ai_unreachable":
      case "fix_ai_limit":
        return "修正案を作る AI につながりませんでした。少し待ってからもう一度押してください。";
      case "listing_changed":
        return "求人の文が、修正案を作ったあとに変わっています。作り直してください。";
      case "hubspot_busy":
      case "hubspot_rate_limited":
        return "HubSpot が混み合っています。少し待ってからもう一度押してください。";
    }
    if (error.status === 403) return "この画面を見る権限がありません。";
  }
  return "読み込めませんでした。少し待ってからもう一度押してください。";
}

/** 取引の URL か番号から、取引の番号を取り出す。 */
export function dealIdOf(text: string): string | null {
  const t = text.trim();
  const url = /\/(?:record\/0-3|deal)\/(\d{1,20})/.exec(t);
  if (url?.[1]) return url[1];
  return /^\d{1,20}$/.test(t) ? t : null;
}

const mediaLabel = (m: string) =>
  m === "hrh" ? "HRハッカー" : m === "airwork" ? "AirWork" : m;
const sideLabel = (s: FixQuote["side"]) =>
  s === "ours" ? "弊社" : s === "customer" ? "お客様" : "話し手不明";

function recordingLink(run: FixRunResponse, q: FixQuote): string | null {
  if (!run.share_url) return null;
  const start = run.recording_start ? Date.parse(run.recording_start) : NaN;
  if (Number.isNaN(start)) return run.share_url;
  const sep = run.share_url.includes("?") ? "&" : "?";
  return `${run.share_url}${sep}startTime=${String(start + q.offset_sec * 1000)}`;
}

function Quotes({ run, quotes }: { run: FixRunResponse; quotes: FixQuote[] }) {
  return (
    <ul className="fm-quotes">
      {quotes.map((q) => {
        const href = recordingLink(run, q);
        return (
          <li key={`${String(q.n)}-${q.text}`}>
            <span className="fm-who">
              {q.at}・{q.speaker || "話し手不明"}（{sideLabel(q.side)}）
            </span>
            <q>{q.text}</q>
            {href ? (
              <a href={href} target="_blank" rel="noreferrer">
                録画で聞く
              </a>
            ) : null}
            <details>
              <summary>発言の全文</summary>
              <p>{q.utterance}</p>
            </details>
          </li>
        );
      })}
    </ul>
  );
}

/** 下書きに渡すファイル（サーバーが作る。画面はこの中身をそのまま見せて保存する）。 */
interface HandoffFile {
  changes: { field: string; before: string; after: string }[];
  not_applied: { field: string; replace_from: string; replace_to: string }[];
}
interface Preview {
  listingId: string;
  title: string;
  keys: string;
  file: HandoffFile;
}
/** OK にした直し 1 つ（直し × 当てる求人）。 */
interface Chosen {
  key: string;
  listingId: string;
  title: string;
  field: string;
  before: string;
  replaceFrom: string;
  replaceTo: string;
  quotes: FixQuote[];
}

const targetKey = (i: number, t: FixTarget) => `${String(i)}|${t.listing_id}`;

function TargetRow({
  p,
  t,
  ok,
  onToggle,
}: {
  p: FixProposal;
  t: FixTarget;
  ok: boolean;
  onToggle: () => void;
}) {
  return (
    <li className={t.state === "check" ? "fm-check" : ""}>
      <div className="fm-target-head">
        {t.after !== null ? (
          <label className="fm-ok">
            <input type="checkbox" checked={ok} onChange={onToggle} />{" "}
            {mediaLabel(t.media)}「{t.listing_title || t.listing_id}
            」（番号の末尾 {t.listing_id.slice(-5)}
            {t.place ? `・${t.place}` : ""}）に当てる
          </label>
        ) : (
          <span>
            {mediaLabel(t.media)}「{t.listing_title || t.listing_id}
            」（番号の末尾 {t.listing_id.slice(-5)}
            {t.place ? `・${t.place}` : ""}）
          </span>
        )}
        <span
          className={`fm-badge ${t.state === "check" ? "fm-badge-check" : ""}`}
        >
          {t.state === "ready" ? "すぐ使える" : "確かめてください"}
        </span>
      </div>
      {t.reasons.length ? (
        <ul className="fm-reasons">
          {t.reasons.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      ) : null}
      {!p.same_from ? (
        <p className="fm-target-from">
          置き換える文:{" "}
          {t.replace_from.trim() ? (
            <del>{t.replace_from}</del>
          ) : (
            "（いまの文に足す）"
          )}
        </p>
      ) : null}
      <details className="fm-whole" open={p.cautions.length > 0}>
        <summary>この求人の「{p.field}」の全文を並べて見る</summary>
        <div className="fm-diff">
          <div>
            <h4>いまの文</h4>
            <pre>{t.before || "（空）"}</pre>
          </div>
          <div>
            <h4>直したあとの文</h4>
            <pre>
              {t.after ??
                `（いまの文に「${t.replace_from}」が見つかりません。入れたい文: ${p.replace_to}）`}
            </pre>
          </div>
        </div>
      </details>
    </li>
  );
}

function Card({
  run,
  p,
  index,
  ok,
  onToggle,
}: {
  run: FixRunResponse;
  p: FixProposal;
  index: number;
  ok: Set<string>;
  onToggle: (key: string) => void;
}) {
  return (
    <article className={`fm-card ${p.state === "check" ? "fm-check" : ""}`}>
      <header>
        <span className="fm-field">{p.field}</span>
        <span className="fm-listing">当てる求人 {p.targets.length} 件</span>
        <span className="fm-decision">
          {p.decision === "decided" ? "お客様が決めた" : "弊社の提案"}
        </span>
      </header>
      {p.cautions.length ? (
        <div className="fm-caution" role="alert">
          <strong>全文を見比べてから使ってください</strong>
          <ul>
            {p.cautions.map((c) => (
              <li key={c}>{c}</li>
            ))}
          </ul>
        </div>
      ) : null}
      {p.why ? <p className="fm-why">{p.why}</p> : null}
      {p.reasons.length ? (
        <ul className="fm-reasons">
          {p.reasons.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      ) : null}
      <div className="fm-change">
        <div>
          <h4>
            {!p.same_from
              ? "直すところ（求人ごとに違います）"
              : !p.replace_from.trim()
                ? "足すところ（いまの文に無い）"
                : p.replace_to.trim()
                  ? "直すところ"
                  : "消すところ"}
          </h4>
          {!p.same_from ? (
            <p className="fm-muted">
              下の求人ごとに、置き換える文を出しています。
            </p>
          ) : p.replace_from.trim() ? (
            <del>{p.replace_from}</del>
          ) : null}
        </div>
        <div>
          <h4>こう直す</h4>
          {p.replace_to.trim() ? (
            <ins>{p.replace_to}</ins>
          ) : (
            <p className="fm-muted">（左の文を消す）</p>
          )}
        </div>
      </div>
      <h4>根拠の発言</h4>
      <Quotes run={run} quotes={p.quotes} />
      {p.dropped_quotes.length ? (
        <details className="fm-dropped-quotes" open>
          <summary>
            文字起こしに無かったので捨てた引用 {p.dropped_quotes.length} 個
          </summary>
          <ul>
            {p.dropped_quotes.map((q) => (
              <li key={q}>
                <q>{q}</q>
              </li>
            ))}
          </ul>
        </details>
      ) : null}
      <h4>当てる求人（求人ごとに選びます）</h4>
      <ul className="fm-targets">
        {p.targets.map((t) => {
          const k = targetKey(index, t);
          return (
            <TargetRow
              key={k}
              p={p}
              t={t}
              ok={ok.has(k)}
              onToggle={() => {
                onToggle(k);
              }}
            />
          );
        })}
      </ul>
      {p.left_out.length ? (
        <div className="fm-left-out">
          <h4>当てる求人から外した求人 {p.left_out.length} 件</h4>
          <ul>
            {p.left_out.map((x) => (
              <li key={`${x.listing_id}|${x.listing_title}|${x.reason}`}>
                {x.media ? `${mediaLabel(x.media)}「` : "「"}
                {x.listing_title}」
                {x.listing_id ? `（番号の末尾 ${x.listing_id.slice(-5)}）` : ""}
                : {x.reason}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </article>
  );
}

/** 作った結果 1 回分。OK とファイルの中身はこの中に持つ（作り直しても消えない）。 */
function RunView({
  run,
  old,
  busy,
  setBusy,
  onRemake,
}: {
  run: FixRunResponse;
  old: boolean;
  busy: string;
  setBusy: (b: "" | "file") => void;
  onRemake: () => void;
}) {
  const [ok, setOk] = useState<Set<string>>(new Set());
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState("");
  const indexed = run.proposals.map((p, i) => ({ p, i }));
  const ready = indexed.filter(({ p }) => p.state === "ready");
  const check = indexed.filter(({ p }) => p.state === "check");
  const targets = run.proposals.reduce((n, p) => n + p.targets.length, 0);
  const chosen: Chosen[] = run.proposals.flatMap((p, i) =>
    p.targets
      .filter((t) => t.after !== null && ok.has(targetKey(i, t)))
      .map((t) => ({
        key: targetKey(i, t),
        listingId: t.listing_id,
        title: t.listing_title || t.listing_id,
        field: p.field,
        before: t.before,
        replaceFrom: t.replace_from,
        replaceTo: p.replace_to,
        quotes: p.quotes,
      })),
  );
  const byListing = [
    ...chosen
      .reduce(
        (m, c) => m.set(c.listingId, [...(m.get(c.listingId) ?? []), c]),
        new Map<string, Chosen[]>(),
      )
      .entries(),
  ];
  const toggle = (k: string) => {
    setPreview(null);
    setOk((s) => {
      const n = new Set(s);
      if (n.has(k)) n.delete(k);
      else n.add(k);
      return n;
    });
  };
  const keysOf = (items: Chosen[]) => items.map((c) => c.key).join("\n");
  // 下書きに入れた結果を確かめている・見せている求人（OK を全部外しても、その求人の欄を残す）
  const [holding, setHolding] = useState<Map<string, string>>(new Map());
  const onHold = useCallback((id: string, title: string, hold: boolean) => {
    setHolding((m) => {
      if (hold === m.has(id)) return m;
      const n = new Map(m);
      if (hold) n.set(id, title);
      else n.delete(id);
      return n;
    });
  }, []);
  const draftRows: [string, Chosen[], string][] = [
    ...byListing.map(([id, items]): [string, Chosen[], string] => [
      id,
      items,
      items[0]?.title ?? id,
    ]),
    ...[...holding.entries()]
      .filter(([id]) => !byListing.some(([b]) => b === id))
      .map(([id, title]): [string, Chosen[], string] => [id, [], title]),
  ];

  // 同じ項目の直しは、サーバーが OK にした順に重ねる。画面は返ってきたファイルの中身をそのまま見せ、
  // 「保存する」で同じ中身を保存する（見せた文と保存する文が違わないように）。
  const makeFile = async (listingId: string, items: Chosen[]) => {
    setBusy("file");
    setError("");
    setPreview(null);
    const r = await apiPost<HandoffFile>("/api/fix-from-mtg/handoff", {
      deal_id: run.deal_id,
      listing_id: listingId,
      meeting_uuid: run.meeting.uuid,
      changes: items.map((c) => ({
        field: c.field,
        before: c.before,
        replace_from: c.replaceFrom,
        replace_to: c.replaceTo,
      })),
    });
    setBusy("");
    if (!r.ok) {
      setError(errorText(r.error));
      return;
    }
    setPreview({
      listingId,
      title: items[0]?.title ?? listingId,
      keys: keysOf(items),
      file: r.data,
    });
  };

  const save = (p: Preview) => {
    const blob = new Blob([JSON.stringify(p.file, null, 2)], {
      type: "application/json",
    });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `fix-from-mtg-${p.listingId}-${run.meeting.date}.json`;
    a.click();
    URL.revokeObjectURL(a.href);
  };

  const body = (
    <section className="fm-result">
      <div className="fm-summary">
        <p>
          {run.meeting.at || run.meeting.date}「{run.meeting.subject}」 発言{" "}
          {run.utterances.toLocaleString("ja-JP")} 件・
          {run.transcript_chars.toLocaleString("ja-JP")} 字を読みました（
          {run.made_at} に作成）。
        </p>
        <p>
          修正案 {ready.length} 件・確かめてほしいもの {check.length}{" "}
          件（当てる求人は合わせて {targets} 件）・検討中{" "}
          {run.considering.length} 件
          {!old ? (
            <>
              <button
                type="button"
                className="fm-link"
                disabled={busy !== ""}
                onClick={onRemake}
              >
                作り直す
              </button>
              <span className="fm-muted">
                作り直しても、いまの案と OK は下の「前に作った案」に残ります。
              </span>
            </>
          ) : null}
        </p>
        <p className="fm-notice">
          AI の案は作るたびに変わります。ここに無い直しがあるかもしれません。MTG
          で決めたことの控えと照らしてください。
        </p>
        <p className="fm-muted">
          見た求人:{" "}
          {run.listings
            .filter((l) => l.shown)
            .map(
              (l) => `${mediaLabel(l.media)}「${l.title}」（${l.publication}）`,
            )
            .join("、")}
          {run.listings.some((l) => !l.shown)
            ? ` ほか ${String(run.listings.filter((l) => !l.shown).length)} 件は見ていません`
            : ""}
        </p>
        {run.listings.some((l) => l.shown && l.changed_after) ? (
          <ul className="fm-warn">
            {run.listings
              .filter((l) => l.shown && l.changed_after)
              .map((l) => (
                <li key={l.listing_id}>
                  {mediaLabel(l.media)}「{l.title}」: {l.changed_after}
                </li>
              ))}
          </ul>
        ) : null}
        {run.ai.broken_lines > 0 ? (
          <p className="fm-warn">
            AI の答えのうち {run.ai.broken_lines}{" "}
            行が形が崩れていて読めず、捨てました。直しが欠けているかもしれません。「作り直す」を押すと、もう一度作ります。
          </p>
        ) : null}
        {run.ai.truncated ? (
          <p className="fm-warn">
            AI
            の答えが長すぎて途中で切れました。後ろの方の直しが欠けているかもしれません。
          </p>
        ) : null}
      </div>
      {run.proposals.length === 0 ? (
        <p className="fm-warn">
          案は出ませんでした。直す所が無いとは限りません。
        </p>
      ) : null}
      <h2>修正案（お客様が決めたこと）</h2>
      {ready.length === 0 ? (
        <p className="fm-muted">（この区分の案は出ていません）</p>
      ) : null}
      {ready.map(({ p, i }) => (
        <Card key={i} run={run} p={p} index={i} ok={ok} onToggle={toggle} />
      ))}
      <h2>確かめてください</h2>
      <p className="fm-muted">
        はっきりした了承の発言が無い・お客様が断っている・まだ決めていない・了承のあとに取り消している・数字が発言と合わない・数字の根拠の発言がはっきりしない・弊社の提案だけ・話し手が分からない・別の勤務地の話に読める・MTG
        のあとに求人が変わった・AI
        が挙げた引用の一部が文字起こしに無い・求人を直す話か分からない・いまの文に直す元が無い・日本語でない字が混じる・使えない表現の疑い、のどれかです。理由は各案と各求人に書いています。
      </p>
      {check.length === 0 ? (
        <p className="fm-muted">（この区分の案は出ていません）</p>
      ) : null}
      {check.map(({ p, i }) => (
        <Card key={i} run={run} p={p} index={i} ok={ok} onToggle={toggle} />
      ))}
      <h2>まだ検討中のこと（修正案にしていません）</h2>
      {run.considering.length === 0 ? (
        <p className="fm-muted">（出ていません）</p>
      ) : null}
      {run.considering.map((c) => (
        <article className="fm-card fm-plain" key={`${c.field}-${c.why}`}>
          <header>
            <span className="fm-field">{c.field || "（項目なし）"}</span>
            <span className="fm-listing">{c.listing_title}</span>
          </header>
          {c.why ? <p className="fm-why">{c.why}</p> : null}
          <Quotes run={run} quotes={c.quotes} />
        </article>
      ))}
      {run.dropped.length ? (
        <details className="fm-dropped">
          <summary>使わなかった案 {run.dropped.length} 件</summary>
          <ul>
            {run.dropped.map((d, i) => (
              <li key={`${d.field}-${String(i)}`}>
                {d.reason}: {d.field}
                {d.why ? `（${d.why}）` : ""}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
      <section className="fm-handoff">
        <h2>OK にした直しを、求人の下書きに入れる</h2>
        <p className="fm-muted">
          求人ごとに、どの欄が何から何に変わるかを確かめてから、案件管理の下書き（手で直した案）に入れます。掲載中の求人と媒体には何も送りません。
          AirWork
          の求人は下書きに入れられないので、下の「ファイルの中身を作る」で直したあとの文を作ってください。
        </p>
        {byListing.length === 0 ? (
          <p className="fm-muted">まだ OK にした直しはありません。</p>
        ) : null}
        {/* 求人ごとに 1 つ。OK の選び方を変えても作り直さない（結果を確かめる操作の番号を消さないため） */}
        {draftRows.map(([id, items, title]) => (
          <DraftInsert
            key={id}
            dealId={run.deal_id}
            meetingUuid={run.meeting.uuid}
            listingId={id}
            title={title}
            items={items}
            itemsKey={keysOf(items)}
            disabled={busy !== ""}
            fallbackError={errorText}
            onHold={onHold}
          />
        ))}
        <h3>ファイルにする（下書きに入れない）</h3>
        {error ? <p className="fm-error">{error}</p> : null}
        {byListing.map(([id, items]) => (
          <button
            key={id}
            type="button"
            disabled={busy !== ""}
            onClick={() => void makeFile(id, items)}
          >
            「{items[0]?.title ?? id}」の {items.length}{" "}
            件でファイルの中身を作る
          </button>
        ))}
        {preview &&
        byListing.some(
          ([id, items]) =>
            id === preview.listingId && keysOf(items) === preview.keys,
        ) ? (
          <div className="fm-preview">
            <h3>「{preview.title}」のファイルに入る文</h3>
            {preview.file.not_applied.length ? (
              <div className="fm-warn">
                <p>
                  次の直しは、先に OK
                  にした同じ項目の直しで直す元の文が変わったため、当てられませんでした。ファイルには入っていません。
                </p>
                <ul>
                  {preview.file.not_applied.map((n, i) => (
                    <li key={`${n.field}-${String(i)}`}>
                      {n.field}:「{n.replace_from}」→「
                      {n.replace_to || "（消す）"}」
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
            {preview.file.changes.map((c) => (
              <div className="fm-diff" key={c.field}>
                <div>
                  <h4>{c.field}（いまの文）</h4>
                  <pre>{c.before || "（空）"}</pre>
                </div>
                <div>
                  <h4>{c.field}（ファイルに入る文）</h4>
                  <pre>{c.after || "（空）"}</pre>
                </div>
              </div>
            ))}
            <button
              type="button"
              className="fm-primary"
              onClick={() => {
                save(preview);
              }}
            >
              この中身でファイルを保存する
            </button>
          </div>
        ) : null}
      </section>
    </section>
  );
  if (!old) return body;
  return (
    <details className="fm-old">
      <summary>
        前に作った案（{run.made_at} 作成・{run.meeting.date}「
        {run.meeting.subject}」・案 {run.proposals.length} 件・OK{" "}
        {chosen.length} 件）
      </summary>
      {body}
    </details>
  );
}

interface Made {
  no: number;
  run: FixRunResponse;
}

export function FixFromMtgScreen() {
  const initial = new URLSearchParams(window.location.search).get("deal") ?? "";
  const [dealText, setDealText] = useState(initial);
  const [deal, setDeal] = useState<string | null>(dealIdOf(initial));
  const [meetings, setMeetings] = useState<FixMeeting[] | null>(null);
  const [uuid, setUuid] = useState("");
  // 作った結果（新しい順）。作り直しても前の結果と OK は残す
  const [runs, setRuns] = useState<Made[]>([]);
  const [busy, setBusy] = useState<"" | "list" | "run" | "file">("");
  const [error, setError] = useState("");
  const running = useRef<AbortController | null>(null);
  const counter = useRef(0);
  useEffect(
    () => () => {
      running.current?.abort();
    },
    [],
  );

  useEffect(() => {
    if (!deal) return;
    const ctrl = new AbortController();
    /* eslint-disable react-hooks/set-state-in-effect -- 案件を変えたら、その案件の MTG を読み直す（前の結果を消してから） */
    setBusy("list");
    setError("");
    setMeetings(null);
    setRuns([]);
    /* eslint-enable react-hooks/set-state-in-effect */
    void apiGet<FixMeetingsResponse>(
      `/api/fix-from-mtg/meetings?deal=${deal}`,
      { signal: ctrl.signal },
    ).then((r) => {
      if (ctrl.signal.aborted) return;
      setBusy("");
      if (!r.ok) {
        setError(errorText(r.error));
        return;
      }
      setMeetings(r.data.meetings);
      setUuid(r.data.meetings[0]?.uuid ?? "");
    });
    return () => {
      ctrl.abort();
    };
  }, [deal]);

  const make = async (fresh: boolean) => {
    if (!deal || !uuid) return;
    running.current?.abort();
    const ctrl = new AbortController();
    running.current = ctrl;
    setBusy("run");
    setError("");
    const r = await apiPost<FixRunResponse>(
      "/api/fix-from-mtg/run",
      { deal_id: deal, uuid, fresh },
      { timeoutMs: RUN_TIMEOUT_MS, signal: ctrl.signal },
    );
    if (ctrl.signal.aborted) return;
    setBusy("");
    if (!r.ok) {
      setError(errorText(r.error));
      return;
    }
    const run = r.data;
    setRuns((list) => {
      // 覚えていた同じ結果をもう一度並べない
      if (
        list.some(
          (m) =>
            m.run.meeting.uuid === run.meeting.uuid &&
            m.run.made_at === run.made_at,
        )
      )
        return list;
      counter.current += 1;
      return [{ no: counter.current, run }, ...list];
    });
  };

  return (
    <div className="fm-page">
      <main className="fm-sheet">
        <nav className="fm-nav">
          <a href="/app/job-copy">案件管理へ戻る</a>
        </nav>
        <h1>MTG から求人の修正案</h1>
        <p className="fm-lead">
          MTG
          の文字起こしから、求人のどこをどう直すかを、発言の引用つきで並べます。求人・媒体・HubSpot
          には何も書きません。修正案を作れるのは、その案件の担当コンサルと管理者だけです。
        </p>
        <form
          className="fm-form"
          onSubmit={(e) => {
            e.preventDefault();
            const id = dealIdOf(dealText);
            if (!id) {
              setError("取引の番号か URL を入れてください。");
              return;
            }
            setDeal(id);
          }}
        >
          <label htmlFor="fm-deal">取引（HubSpot の URL か番号）</label>
          <div className="fm-line">
            <input
              id="fm-deal"
              value={dealText}
              onChange={(e) => {
                setDealText(e.target.value);
              }}
            />
            <button type="submit" disabled={busy !== ""}>
              MTG を探す
            </button>
          </div>
          {runs.length > 0 ? (
            <p className="fm-muted">
              ほかの取引を探すと、いま出ている案と OK
              は消えます。先にファイルを保存してください。
            </p>
          ) : null}
        </form>
        {busy === "list" ? (
          <p className="fm-progress">MTG の一覧を読んでいます…</p>
        ) : null}
        {meetings?.length === 0 ? (
          <p className="fm-warn">
            この取引の録画 MTG は、コンサルKPI のシートにありません。
          </p>
        ) : null}
        {meetings && meetings.length > 0 ? (
          <section className="fm-meetings">
            <h2>MTG を選ぶ（新しい順）</h2>
            <ul>
              {meetings.map((m) => (
                <li key={m.uuid}>
                  <label>
                    <input
                      type="radio"
                      name="fm-mtg"
                      checked={uuid === m.uuid}
                      onChange={() => {
                        setUuid(m.uuid);
                      }}
                    />
                    <span>
                      {m.at || m.date} {m.subject || "（件名なし）"} {m.host}
                      {m.minutes ? ` ${m.minutes}分` : ""}
                      {m.link_certainty && m.link_certainty !== "高"
                        ? ` （この取引の録画か: ${m.link_certainty}）`
                        : ""}
                    </span>
                  </label>
                </li>
              ))}
            </ul>
            <button
              type="button"
              className="fm-primary"
              disabled={busy !== "" || !uuid}
              onClick={() => void make(false)}
            >
              修正案を作る
            </button>
            <span className="fm-muted">
              {" "}
              4〜10 分かかります。失敗することもあります。
            </span>
          </section>
        ) : null}
        {busy === "run" ? (
          <p className="fm-progress">
            文字起こしを読んで、修正案を作っています。4〜10
            分かかります。失敗することもあります。
          </p>
        ) : null}
        {error ? <p className="fm-error">{error}</p> : null}
        {runs.map((m, i) => (
          <RunView
            key={m.no}
            run={m.run}
            old={i > 0}
            busy={busy}
            setBusy={setBusy}
            onRemake={() => void make(true)}
          />
        ))}
      </main>
    </div>
  );
}
