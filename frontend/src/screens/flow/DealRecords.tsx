// 案件の記録。「やること」の行が消えた後でも、取引 1 件の HR_HR 側の記録を開いて直す所（/app/flow?records=取引ID）。
// 直した人と前の値・作った会議も並べる。見られるのは担当と管理者だけ（API が断る）。HubSpot には書かない。
import { useCallback, useEffect, useState } from "react";
import { apiGet, apiPut, ApiHttpError, type ApiError, type ApiResult } from "../../api/client";
import type { FlowDealRecords } from "../../generated/FlowDealRecords";
import type { FlowRecordKind } from "../../generated/FlowRecordKind";
import type { FlowTask } from "../../generated/FlowTask";
import { formatDateTimeJst } from "../job-copy/format";
import { OutLink } from "../job-copy/Pressable";
import { safeHref } from "./draftParts";
import { formatCount } from "./flowModel";
import { dealRecordsUrl, parseDealId } from "./dealRecordsUrl";
import { orderFormText } from "./drafts/OrderPdf";
import CancelApproval from "./drafts/CancelApproval";
import { BookingForm, cancelValueText, DecisionForm, ReasonForm, RefundedForm, RequestForm, type ReasonKind } from "./drafts/cancelForms";
import "./drafts.css";

function errorText(error: ApiError, fallback: string): string {
  if (error instanceof ApiHttpError) {
    const body = error.body as { message?: unknown } | null | undefined;
    if (typeof body?.message === "string") return body.message;
  }
  return fallback;
}

/** 記録の値を人が読む形にする。 */
function valueText(kind: FlowRecordKind | undefined, value: string): string {
  if (value === "") return "（なし）";
  if (kind?.input === "payment") return value === "paid" ? "確かめた" : "まだ入っていない";
  if (kind?.input === "order_form") return orderFormText(value);
  if (kind?.input === "date_time") return value.replace("T", " ");
  const cancel = cancelValueText(kind?.input ?? "", value);
  if (cancel !== null) return cancel;
  if (kind?.input === "approval") {
    try {
      const v = JSON.parse(value) as Record<string, unknown>;
      const s = (key: string) => (typeof v[key] === "string" ? v[key] : "");
      return `${s("approver")}・${s("approved_on")}・${s("reason")}`;
    } catch {
      return value;
    }
  }
  return value;
}

type Save = (kind: string, value: string, subId?: string) => Promise<boolean>;

/** 日付・日時の記録 1 つ。 */
function DateField({
  label,
  name,
  input,
  value,
  busy,
  save,
}: {
  label: string;
  name: string;
  input: "date" | "date_time";
  value: string;
  busy: boolean;
  save: (value: string) => Promise<boolean>;
}) {
  const [draft, setDraft] = useState(value);
  return (
    <p>
      <label>
        {label}{" "}
        <input
          type={input === "date" ? "date" : "datetime-local"}
          aria-label={name}
          value={draft}
          disabled={busy}
          onChange={(event) => {
            setDraft(event.target.value);
          }}
        />
      </label>{" "}
      <button
        type="button"
        className="jc-button"
        aria-label={`${name}を保存する`}
        disabled={busy || draft === "" || draft === value}
        onClick={() => void save(draft)}
      >
        保存する
      </button>{" "}
      {value !== "" && (
        <button
          type="button"
          className="jc-button"
          aria-label={`${name}を取り消す`}
          disabled={busy}
          onClick={() => void save("")}
        >
          記録を取り消す
        </button>
      )}
    </p>
  );
}

function KindSection({
  kind,
  data,
  busy,
  caution,
  save,
}: {
  kind: FlowRecordKind;
  data: FlowDealRecords;
  busy: boolean;
  /** この欄に入れた値への注意。無ければ空 */
  caution: string;
  save: Save;
}) {
  const records = data.records.filter((r) => r.kind === kind.kind);
  const history = data.history.filter((c) => c.kind === kind.kind);
  // 入金の印は計上の取引だけ、申込書の値は返ってきた後だけ。無い案件には欄を出さない
  if ((kind.input === "payment" || kind.input === "order_form") && records.length + history.length === 0) return null;
  // キャンセルの相談の無い案件に、その先の欄を並べない
  if (
    kind.kind.startsWith("cancel_") &&
    kind.kind !== "cancel_request" &&
    kind.kind !== "cancel_approval" &&
    records.length + history.length === 0 &&
    !data.records.some((r) => r.kind === "cancel_request")
  ) {
    return null;
  }
  const listing = (id: string) => data.listing_names[id] ?? `求人 ${id}`;
  // 取り消した求人も、入れ直せるように残す
  const subs = kind.per_listing
    ? [...new Set([...records, ...history].map((r) => r.sub_id))].sort()
    : [""];
  return (
    <section className="flow-draft" aria-label={`${kind.label}の記録`}>
      <h4>{kind.label}</h4>
      {subs.length === 0 && <p>まだ記録がありません。求人ごとに、掲載前の「やること」から入れます。</p>}
      {subs.map((sub) => {
        const now = records.find((r) => r.sub_id === sub);
        return (
          <div key={sub}>
            {sub !== "" && <p>{listing(sub)}</p>}
            <p>
              いまの記録: {valueText(kind, now?.value ?? "")}
              {now !== undefined && `（${now.by}・${formatDateTimeJst(now.at)}）`}
            </p>
            {kind.input === "payment" ? (
              <p>印を入れる・取り消すのは、経理の「入金の確かめと未入金」の行からです。</p>
            ) : kind.input === "order_form" ? (
              <p>直す・取り消すのは、「申込書が返ってきた」か「計上の 1 次チェック」の行からです。</p>
            ) : kind.input === "approval" ? (
              <CancelApproval
                task={{ key: "", object_id: data.deal_id } as FlowTask}
                group={{ drafter: "", label: "", error: null, drafts: [], hidden_drafts: 0, actions: [] }}
                response={{
                  key: "",
                  built_at: "",
                  groups: [],
                  records,
                  problems: [],
                  viewer_is_owner: true,
                  viewer_can_settle: false,
                }}
                busy={busy}
                act={() => Promise.resolve()}
                settle={() => Promise.resolve()}
                saveRecord={save}
              />
            ) : kind.input === "cancel_request" ? (
              <RequestForm key={now?.at ?? ""} records={data.records} busy={busy} save={save} />
            ) : kind.input === "cancel_decision" ? (
              <DecisionForm key={now?.at ?? ""} records={data.records} busy={busy} save={save} kind={kind.kind} />
            ) : kind.input === "reason" ? (
              <ReasonForm key={now?.at ?? ""} records={data.records} busy={busy} save={save} kind={kind.kind as ReasonKind} />
            ) : kind.input === "cancel_booking" ? (
              <BookingForm key={now?.at ?? ""} records={data.records} busy={busy} save={save} />
            ) : kind.input === "cancel_refunded" ? (
              <RefundedForm key={now?.at ?? ""} records={data.records} busy={busy} save={save} />
            ) : (
              <DateField
                // 保存した後・読み直した後は、今の値から始める
                key={now?.at ?? ""}
                label={kind.input === "date" ? "日" : "日時"}
                name={sub === "" ? kind.label : `${listing(sub)} の${kind.label}`}
                input={kind.input}
                value={now?.value ?? ""}
                busy={busy}
                save={(value) => save(kind.kind, value, sub)}
              />
            )}
          </div>
        );
      })}
      {caution !== "" && (
        <p className="flow-warnings" role="alert">
          ▲ {caution}
        </p>
      )}
      {kind.kind === "first_mtg_at" && (
        <p>日時を変えると、記録済みの予定日も同じ日に直します。顧客への案内と会議は変わりません。</p>
      )}
      {history.length > 0 && (
        <details>
          <summary>直した跡 {formatCount(history.length)} 件</summary>
          <table>
            <thead>
              <tr>
                <th scope="col">時刻</th>
                <th scope="col">直した人</th>
                {kind.per_listing && <th scope="col">求人</th>}
                <th scope="col">前の値</th>
                <th scope="col">後の値</th>
              </tr>
            </thead>
            <tbody>
              {history.map((c, i) => (
                <tr key={`${c.at}-${String(i)}`}>
                  <td>{formatDateTimeJst(c.at)}</td>
                  <td>{c.by}</td>
                  {kind.per_listing && <td>{listing(c.sub_id)}</td>}
                  <td>{valueText(kind, c.before)}</td>
                  <td>{c.after === "" ? "（取り消し）" : valueText(kind, c.after)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </details>
      )}
    </section>
  );
}

function Meetings({ data }: { data: FlowDealRecords }) {
  if (data.meetings.length === 0) return null;
  return (
    <section className="flow-draft" aria-label="作った会議">
      <h4>初回 MTG の会議</h4>
      <table>
        <thead>
          <tr>
            <th scope="col">会議の日時</th>
            <th scope="col">状態</th>
            <th scope="col">会議の URL</th>
            <th scope="col">作った人</th>
          </tr>
        </thead>
        <tbody>
          {data.meetings.map((m) => {
            const href = safeHref(m.result);
            return (
              <tr key={`${m.start}-${m.at}`}>
                <td>
                  {m.start.replace("T", " ")}
                  {m.current ? "（いまの日時）" : "（いまの日時と違う）"}
                </td>
                <td>{m.state === "done" ? "作成済み" : "作れたか分からない"}</td>
                <td>{href === null ? m.result : <OutLink href={href} label="会議を開く" name={`${m.start} の会議を開く`} />}</td>
                <td>
                  {m.by}・{formatDateTimeJst(m.at)}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </section>
  );
}

/** 取引の番号か HubSpot の URL を入れて開く欄。 */
function OpenDeal() {
  const [text, setText] = useState("");
  const id = parseDealId(text);
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (id !== null) window.location.assign(dealRecordsUrl(id));
      }}
    >
      <label>
        取引の番号か HubSpot の取引の URL{" "}
        <input
          type="text"
          value={text}
          onChange={(event) => {
            setText(event.target.value);
          }}
        />
      </label>{" "}
      <button type="submit" className="jc-button" disabled={id === null}>
        開く
      </button>
    </form>
  );
}

function Deal({ dealId }: { dealId: string }) {
  const [data, setData] = useState<FlowDealRecords | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  // 入れた値への注意は、画面の上でなく、入れた欄のそばに出す
  const [caution, setCaution] = useState({ kind: "", text: "" });
  const [busy, setBusy] = useState(false);
  const base = `/api/flow/records/${encodeURIComponent(dealId)}`;

  const fetchRecords = useCallback(
    (signal?: AbortSignal) => apiGet<FlowDealRecords>(base, signal ? { signal } : {}),
    [base],
  );
  const apply = useCallback((res: ApiResult<FlowDealRecords>) => {
    if (res.ok) {
      setData(res.data);
      setError("");
    } else {
      // 古い値を今の値として残さない
      setData(null);
      setError(errorText(res.error, "記録を読めませんでした。少し待ってから開き直してください。"));
    }
  }, []);
  useEffect(() => {
    const abort = new AbortController();
    void fetchRecords(abort.signal).then((res) => {
      if (!abort.signal.aborted) apply(res);
    });
    return () => {
      abort.abort();
    };
  }, [fetchRecords, apply]);

  const save: Save = async (kind, value, subId = "") => {
    setBusy(true);
    setNotice("");
    setCaution({ kind: "", text: "" });
    const res = await apiPut<{ notice?: string | null }>(`${base}/${encodeURIComponent(kind)}`, {
      value,
      sub_id: subId,
      // 見ていた値。ほかの人が先に変えていたら、書かずに知らせる
      base: data?.records.find((r) => r.kind === kind && r.sub_id === subId)?.value ?? "",
    });
    setNotice(
      res.ok
        ? value === ""
          ? "記録を取り消しました。"
          : "記録を直しました。"
        : errorText(res.error, "記録を残せたか確かめられませんでした。下の値を確かめてください。"),
    );
    if (res.ok) setCaution({ kind, text: res.data.notice ?? "" });
    apply(await fetchRecords());
    setBusy(false);
    return res.ok;
  };

  return (
    <div className="flow-draft-panel">
      {error !== "" && <p role="alert">{error}</p>}
      {notice !== "" && <p role="status">{notice}</p>}
      {data === null && error === "" && <p role="status">記録を読んでいます…</p>}
      {data !== null && (
        <>
          <h3>{data.deal_name === "" ? `取引 ${data.deal_id}` : data.deal_name}</h3>
          <p>
            <OutLink href={data.hubspot_url} label="HubSpot で開く" name="この取引を HubSpot で開く" />
          </p>
          {data.problems.length > 0 && (
            <ul className="flow-warnings" role="alert">
              {data.problems.map((p) => (
                <li key={p}>▲ {p}</li>
              ))}
            </ul>
          )}
          {data.kinds.map((kind) => (
            <KindSection
              key={kind.kind}
              kind={kind}
              data={data}
              busy={busy}
              caution={caution.kind === kind.kind ? caution.text : ""}
              save={save}
            />
          ))}
          <Meetings data={data} />
        </>
      )}
    </div>
  );
}

/** 案件の記録の画面。dealId が無ければ、開く欄だけを出す。 */
export function DealRecords({ dealId }: { dealId: string | null }) {
  return (
    <div className="jc-app flow-app flow-records">
      <div className="jc-page-heading flow-heading">
        <h1>案件の記録</h1>
        <p className="flow-lead">
          初回 MTG の日時・掲載前の確認などの記録を開いて直します。HR_HR の記録だけで、HubSpot には書きません。
        </p>
        <a href="/app/flow">やることへ戻る</a>
      </div>
      <div className="flow-body">
        <OpenDeal />
        {dealId !== null && <Deal key={dealId} dealId={dealId} />}
      </div>
    </div>
  );
}
