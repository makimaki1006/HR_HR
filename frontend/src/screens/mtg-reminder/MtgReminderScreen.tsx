// /app/mtg-reminder: MTG の前に、前回までに決まったことを見る（/api/mtg-reminder）。
// テスターにだけ返る。読み取りのみ。送らない。状態は記号と文字で示す（色だけで区別しない）。
import { useEffect, useState } from "react";
import { ApiHttpError, apiGet, AuthRequiredError, type ApiError } from "../../api/client";
import type { ReminderAnswer } from "../../generated/ReminderAnswer";
import type { ReminderDealCard } from "../../generated/ReminderDealCard";
import type { ReminderDealRef } from "../../generated/ReminderDealRef";
import type { ReminderItem } from "../../generated/ReminderItem";
import type { ReminderSourceKind } from "../../generated/ReminderSourceKind";
import type { ReminderWho } from "../../generated/ReminderWho";
import { runWhenDue } from "../../shared/preparingRetry";
import { day, num, Out } from "../ask/parts";

const TIMEOUT_MS = 120_000;
const WEEK = ["日", "月", "火", "水", "木", "金", "土"];

const WHO: Record<ReminderWho, string> = {
  ours: "弊社",
  customer: "お客様",
  both: "両方",
  unknown: "分からない",
};
const SOURCE: Record<ReminderSourceKind, string> = {
  zoom: "Zoom の予定",
  minutes: "議事の次回の予定",
  mail: "メールからの推定",
};

function errorText(error: ApiError): string {
  if (error instanceof AuthRequiredError) return "ログインが切れています。開き直してログインしてください。";
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown } | null;
    if (body?.code === "consulting_tester_only") return "この画面は、いまは決まった人だけが使えます。";
    if (body?.code === "reminder_timeout") return "時間内に読み終わりませんでした。少し待ってから読み直してください。";
    if (error.status === 403) return "この画面を見る権限がありません。";
  }
  return "読み込めませんでした。少し待ってから読み直してください。";
}

/** 2026-12-25 → 12/25（金） */
function dayWeek(iso: string): string {
  // 日本時間の正午は、世界時でも同じ日。
  const d = new Date(`${iso}T12:00:00+09:00`);
  return `${day(iso)}（${WEEK[d.getUTCDay()] ?? ""}）`;
}

export function MtgReminderScreen() {
  const params = new URLSearchParams(window.location.search);
  const [owner, setOwner] = useState(params.get("owner") ?? "me");
  const [days, setDays] = useState(params.get("days") ?? "7");
  const [data, setData] = useState<ReminderAnswer | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    const controller = new AbortController();
    const url = new URL(window.location.href);
    url.searchParams.set("owner", owner);
    url.searchParams.set("days", days);
    window.history.replaceState(null, "", url);
    const load = async () => {
      setLoading(true);
      setError("");
      const result = await apiGet<ReminderAnswer>(
        `/api/mtg-reminder?owner=${encodeURIComponent(owner)}&days=${encodeURIComponent(days)}`,
        { timeoutMs: TIMEOUT_MS, signal: controller.signal },
      );
      if (controller.signal.aborted) return;
      if (!result.ok) {
        setError(errorText(result.error));
        setLoading(false);
        return;
      }
      setData(result.data);
      setLoading(false);
      if (result.data.status === "preparing") runWhenDue(controller.signal, 15_000, () => void load());
    };
    void load();
    return () => { controller.abort(); };
  }, [owner, days]);

  return (
    <main className="ask-page">
      <div className="ask-sheet">
        <p className="ask-nav">
          <a href="/app/job-copy">案件管理へ</a>
        </p>
        <h1>MTG の前に確かめること</h1>
        <div className="rem-controls">
          <label>
            担当{" "}
            <select value={owner} onChange={(e) => { setOwner(e.target.value); }}>
              <option value="me">自分</option>
              <option value="all">全員</option>
              {(data?.owners ?? []).map((o) => (
                <option key={o.id} value={o.id}>{o.label}</option>
              ))}
            </select>
          </label>
          <label>
            期間{" "}
            <select value={days} onChange={(e) => { setDays(e.target.value); }}>
              <option value="3">今日から 3 日</option>
              <option value="7">今日から 7 日</option>
              <option value="14">今日から 14 日</option>
            </select>
          </label>
          <span className="rem-src">読むだけです。だれにも送りません。</span>
        </div>
        <p className="ask-progress" role="status">
          {loading && "読んでいます。Zoom の予定とシートを読むので 10〜30 秒かかります…"}
          {!loading && data?.status === "preparing" && "取引の一覧を準備しています。準備ができたら、このまま続けて読みます…"}
        </p>
        {error && <p className="ask-error" role="alert">{error}</p>}
        {data?.status === "cannot" && (
          <div className="ask-warn">{data.notes.map((n) => <p key={n}>{n}</p>)}</div>
        )}
        {data?.status === "ready" && <Body data={data} />}
      </div>
    </main>
  );
}

function Body({ data }: { data: ReminderAnswer }) {
  const c = data.counts;
  return (
    <>
      <section className="rem-summary" aria-label="まとめ">
        <p>
          {data.owner_label}の稼働中の取引 {num(c.deals)} 件のうち、{day(data.today)}〜{day(data.to)} に MTG の予定があるのは{" "}
          <strong>{num(c.with_meeting)} 件</strong>
          （出どころ: Zoom の予定 {num(c.from_zoom)}・議事の次回の予定 {num(c.from_minutes)}・メールからの推定 {num(c.from_mail)}。重なりあり）。
        </p>
        <p>
          予定が分からない取引は <strong>{num(c.unknown)} 件</strong>
          （そのうち HubSpot の「CSアクション予定日」がこの期間にある {num(c.unknown_with_action)} 件。MTG とは限りません）。
          {day(data.to)} より後にだけ予定がある取引は {num(c.later_only)} 件。
        </p>
      </section>
      {data.notes.length > 0 && (
        <div className="ask-warn">{data.notes.map((n) => <p key={n}>{n}</p>)}</div>
      )}
      {data.cards.map((card) => <Card key={card.deal_id} card={card} />)}
      {data.cards.length === 0 && <p className="rem-summary">この期間に予定のある取引はありません。</p>}
      <DealList title={`予定が分からない取引（${num(data.unknown_deals.length)} 件）`} rows={data.unknown_deals} showAction />
      <DealList title={`${day(data.to)} より後にだけ予定がある取引（${num(data.later_deals.length)} 件）`} rows={data.later_deals} />
      {data.unlinked_zoom.length > 0 && (
        <details className="rem-fold">
          <summary>取引に当てられなかった Zoom の予定（{num(data.unlinked_zoom.length)} 件。社内の会議も入っています）</summary>
          <ul>
            {data.unlinked_zoom.map((z, i) => (
              <li key={`${z.date}-${z.time ?? ""}-${String(i)}`}>
                {dayWeek(z.date)} {z.time ?? ""} 「{z.topic}」（{z.host_name}）— {z.reason}
              </li>
            ))}
          </ul>
        </details>
      )}
      <details className="rem-fold">
        <summary>読み方と、入っていないもの</summary>
        <ul>
          <li>MTG の予定は、担当の Zoom の予定、議事の「次回の予定」、メールからの推定の 3 つから取り、どれから取ったかを書いています。Zoom の予定は件名の会社名・案内メールの会議番号・過去の同じ会議番号で取引に当てています（夜の更新の結び付けと同じ決まり）。</li>
          <li>決まったことは、前の MTG の議事の「次回までの約束」と、その後の電話の要約の「次にやること」から出しています。メールは件名しか無いので、決まったことには入れず、件名だけを並べています。</li>
          <li>「◆ 記録あり」は、求人の変更・送ったメール・電話の記録が見つかったものです。中身が約束と合っているかは分からないので「済み」にはしていません。「○ 確かめてください」は記録から分からないものです。</li>
          <li>求人の変更は直近 7 日の分だけを見ています。応募の報告のメールは件名に応募者が出るので出していません。</li>
          <li>議事・電話の要約にある「〇〇さん・〇〇様・〇〇氏」の名前は「（名前）」に伏せています（応募者の名前が入ることがあるため）。</li>
          <li>「だれ」は、議事の記録か、電話の要約の文の主語（社員の名前・「自社」「顧客」「相手」）で決めています。決められないものは「分からない」です。</li>
          <li>11 月からは議事を作る処理が止まっているので、議事が無い取引が多くなっています。</li>
        </ul>
      </details>
    </>
  );
}

function Card({ card }: { card: ReminderDealCard }) {
  return (
    <section className="rem-card" aria-label={card.company}>
      <div className="rem-when">
        {card.upcoming.map((u) => (
          <span key={u.date}>
            <time dateTime={u.date}>{dayWeek(u.date)} {u.time ?? "時刻不明"}</time>{" "}
            <span className="rem-src">
              {u.sources.map((s) => (
                <span key={s.kind} title={s.how}>
                  ［<b>{SOURCE[s.kind]}</b>］
                </span>
              ))}
            </span>
          </span>
        ))}
      </div>
      <p className="rem-title">
        {card.company}
        <small>{card.deal_name}・担当 {card.owner_name}</small>
      </p>
      <p className="rem-links">
        <a href={card.page_url}>案件のページ</a>
        <Out href={card.hubspot_url}>HubSpot の取引</Out>
      </p>
      <details className="rem-fold" style={{ marginTop: 4 }}>
        <summary>予定の出どころ</summary>
        <ul>
          {card.upcoming.flatMap((u) =>
            u.sources.map((s) => (
              <li key={`${u.date}-${s.kind}`}>
                {day(u.date)}: {s.detail}。{s.how}
              </li>
            )),
          )}
        </ul>
      </details>
      <p className="rem-note">
        前の MTG: {card.last_mtg ? day(card.last_mtg) : "記録なし"}。
        {card.minutes_date ? `決まったことは ${day(card.minutes_date)} の MTG の議事から。` : card.minutes_note}
      </p>
      {card.items.length > 0 ? (
        <div className="ask-table-wrap rem-items">
          <table className="ask-table">
            <thead>
              <tr>
                <th>だれ</th>
                <th>やること</th>
                <th>期限</th>
                <th>終わったか</th>
                <th>根拠</th>
              </tr>
            </thead>
            <tbody>
              {card.items.map((item, i) => (
                <Row
                  key={`${item.said_on}-${String(i)}`}
                  item={item}
                  // 同じ電話の 2 文目からは、要約を繰り返さない。
                  repeat={i > 0 && item.link !== null && card.items[i - 1]?.link === item.link}
                />
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <p className="rem-note">議事にも電話の要約にも、決まったことの記録が見つかりませんでした。</p>
      )}
      {(card.mails.length > 0 || card.applicant_mails > 0) && (
        <ul className="rem-mails" aria-label="その後のメール">
          {card.mails.map((m) => (
            <li key={`${m.date}-${m.subject}`}>
              {day(m.date)} {m.direction === "sent" ? "送った" : "受けた"}（{m.kind}）「{m.subject}」
              {m.link && <> <Out href={m.link}>メール</Out></>}
            </li>
          ))}
          {card.applicant_mails > 0 && <li>ほかに応募の報告のメール {num(card.applicant_mails)} 通（件名は出していません）</li>}
        </ul>
      )}
    </section>
  );
}

function Row({ item, repeat }: { item: ReminderItem; repeat: boolean }) {
  const due = item.due
    ? day(item.due)
    : item.due_next_mtg
      ? "次回の MTG まで"
      : item.due_raw || "—";
  return (
    <tr>
      <td>
        {WHO[item.who]}
        {item.who_raw && item.who_raw !== "自社" && item.who_raw !== "顧客" && <small>記録: {item.who_raw}</small>}
      </td>
      <td>
        {item.text}
        <small>
          {day(item.said_on)} の{item.from === "minutes" ? " MTG の議事" : "電話の要約"}
        </small>
        {item.event && <span className="rem-tag">予定の確認（やることではありません）</span>}
        {item.stale && <span className="rem-tag">古いかも: {item.stale}</span>}
      </td>
      <td>
        {due}
        {item.due && item.due_raw && <small>記録: {item.due_raw}</small>}
        {item.overdue && <span className="rem-tag rem-tag-over">▲ 期限を過ぎています</span>}
      </td>
      <td>
        {item.state === "recorded" ? (
          <span className="rem-state-rec">◆ 記録あり<small>{item.evidence}。中身は確かめてください</small></span>
        ) : (
          <span className="rem-state-check">
            ○ 確かめてください
            {item.limit && <small>{item.limit}</small>}
          </span>
        )}
      </td>
      <td>
        {item.quote && <span className="rem-quote">発言「{item.quote}」</span>}
        {item.basis && !repeat && <span className="rem-quote">要約（AI の要約。原文ではありません）: {item.basis}</span>}
        {item.basis && repeat && <span className="rem-quote">同じ電話の要約（上の行）</span>}
        {!item.quote && !item.basis && item.from === "minutes" && <span className="rem-quote">議事に引用がありません。録画で確かめてください</span>}
        {item.link && <small><Out href={item.link}>{item.link_label}</Out></small>}
      </td>
    </tr>
  );
}

function DealList({ title, rows, showAction = false }: { title: string; rows: ReminderDealRef[]; showAction?: boolean }) {
  if (rows.length === 0) return null;
  return (
    <details className="rem-fold">
      <summary>{title}</summary>
      <ul>
        {rows.map((r) => (
          <li key={r.deal_id}>
            <a href={r.page_url}>{r.company}</a>（{r.deal_name}・担当 {r.owner_name}）
            {r.next_mtg && ` 次の予定 ${day(r.next_mtg)}`}
            {showAction && r.action_date && ` CSアクション予定日 ${day(r.action_date)}`}
          </li>
        ))}
      </ul>
    </details>
  );
}
