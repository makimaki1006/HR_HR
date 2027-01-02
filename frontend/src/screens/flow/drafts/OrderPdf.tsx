// 返ってきた申込書の PDF を選んで、値を読む欄（J13・J15・J15d）。CloudSign を読めないときに使う。
// PDF はサーバーが読むだけで、しまわない。読んだ値を人が直して確かめ、「この値で照らす」を押したときだけ、
// HR_HR の記録（order_form）に値を残す（HubSpot には書かない）。読めない欄は空のまま出す。
import { useState } from "react";
import { ApiHttpError, apiUpload } from "../../../api/client";
import type { FlowOrderFormLine } from "../../../generated/FlowOrderFormLine";
import type { FlowOrderFormRead } from "../../../generated/FlowOrderFormRead";
import type { FlowOrderFormValues } from "../../../generated/FlowOrderFormValues";
import { formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, type DraftViewProps } from "../draftParts";
import { formatCount } from "../flowModel";

/** Rust の `records::ORDER_FORM` と同じ種類名。 */
const KIND = "order_form";
/** Rust の `MAX_PDF_BYTES` と同じ。 */
const MAX_BYTES = 10 * 1024 * 1024;

const EMPTY_LINE: FlowOrderFormLine = { plan: null, unit_price: null, months: null, start: null, end: null };
const EMPTY: FlowOrderFormValues = {
  company: null, corporate_name: null, lines: [EMPTY_LINE], subtotal: null, tax: null, total: null,
  from_pdf: false, left: 0, left_checked: false, others_checked: false, edited: [],
};

type Cells = Record<string, string>;
interface Field {
  key: string;
  label: string;
  type: "text" | "number" | "date";
}

const HEAD: Field[] = [
  { key: "company", label: "宛名", type: "text" },
  { key: "corporate_name", label: "法人名", type: "text" },
];
const LINE: { key: keyof FlowOrderFormLine; label: string; type: Field["type"] }[] = [
  { key: "plan", label: "プラン", type: "text" },
  { key: "unit_price", label: "単価（税別）", type: "number" },
  { key: "months", label: "月数", type: "number" },
  { key: "start", label: "開始日", type: "date" },
  { key: "end", label: "終了日", type: "date" },
];
const SUMS: Field[] = [
  { key: "subtotal", label: "小計（税別）", type: "number" },
  { key: "tax", label: "税額", type: "number" },
  { key: "total", label: "総計（税込）", type: "number" },
];

/** 明細の数だけ並べた、画面の欄の全部。 */
function fieldsOf(lines: number): Field[] {
  const rows = Array.from({ length: lines }, (_, i) =>
    LINE.map((f) => ({
      key: `${String(i)}.${f.key}`,
      label: lines > 1 ? `明細${String(i + 1)} ${f.label}` : f.label,
      type: f.type,
    })),
  ).flat();
  return [...HEAD, ...rows, ...SUMS];
}

const show = (v: string | number | null): string => (v === null ? "" : String(v));

function toCells(v: FlowOrderFormValues): Cells {
  const out: Cells = {
    company: show(v.company), corporate_name: show(v.corporate_name),
    subtotal: show(v.subtotal), tax: show(v.tax), total: show(v.total),
  };
  v.lines.forEach((l, i) => {
    for (const f of LINE) out[`${String(i)}.${f.key}`] = show(l[f.key]);
  });
  return out;
}

/** 欄の文字を値に戻す。数の欄に数でないものがあれば null。 */
function toValues(cells: Cells, lines: number, base: Pick<FlowOrderFormValues, "from_pdf" | "left" | "left_checked" | "others_checked" | "edited">): FlowOrderFormValues | null {
  const bad: string[] = [];
  const text = (key: string): string | null => {
    const t = (cells[key] ?? "").trim();
    return t === "" ? null : t;
  };
  const num = (key: string): number | null => {
    const t = text(key)?.replace(/[,，¥￥円]/g, "");
    if (t === undefined) return null;
    if (!/^-?\d+$/.test(t)) {
      bad.push(key);
      return null;
    }
    return Number(t);
  };
  const values: FlowOrderFormValues = {
    company: text("company"),
    corporate_name: text("corporate_name"),
    lines: Array.from({ length: lines }, (_, i) => {
      const at = (k: string) => `${String(i)}.${k}`;
      return {
        plan: text(at("plan")), unit_price: num(at("unit_price")), months: num(at("months")),
        start: text(at("start")), end: text(at("end")),
      };
    }),
    subtotal: num("subtotal"),
    tax: num("tax"),
    total: num("total"),
    ...base,
  };
  return bad.length > 0 ? null : values;
}

function parseSaved(value: string): FlowOrderFormValues | null {
  try {
    const v = JSON.parse(value) as Partial<FlowOrderFormValues> | null;
    return v !== null && Array.isArray(v.lines) ? { ...EMPTY, ...v } : null;
  } catch {
    return null;
  }
}

/** 記録の一覧に出す短い文。 */
export function orderFormText(value: string): string {
  const v = parseSaved(value);
  if (v === null) return value;
  const line = v.lines[0];
  const yen = v.subtotal === null ? "小計は空" : `小計 ${formatCount(v.subtotal)} 円`;
  return [v.company ?? v.corporate_name ?? "社名は空", line?.plan ?? "プランは空", yen, `開始 ${line?.start ?? "空"}`].join("・");
}

interface Editing {
  /** 読んだまま（人が直した欄を見分ける）。手で入れるときは空。 */
  read: Cells;
  cells: Cells;
  lines: number;
  values: FlowOrderFormValues;
  problems: string[];
  unread: string[];
}

function editing(values: FlowOrderFormValues, problems: string[], unread: string[]): Editing {
  const v = values.lines.length === 0 ? { ...values, lines: [EMPTY_LINE] } : values;
  const cells = toCells(v);
  return { read: cells, cells, lines: v.lines.length, values: v, problems, unread };
}

export function OrderPdfPanel({ task, response, busy, saveRecord }: Pick<DraftViewProps, "task" | "response" | "busy" | "saveRecord">) {
  const [edit, setEdit] = useState<Editing | null>(null);
  const [message, setMessage] = useState("");
  const [reading, setReading] = useState(false);
  const saved = response.records.find((r) => r.kind === KIND && r.sub_id === "");

  async function read(file: File) {
    setMessage("");
    setEdit(null);
    if (file.size > MAX_BYTES) {
      setMessage("PDF が大きすぎます（10MB まで）。");
      return;
    }
    setReading(true);
    const res = await apiUpload<FlowOrderFormRead>(`/api/flow/order-form/${encodeURIComponent(task.object_id)}/read`, file);
    setReading(false);
    if (res.ok) {
      setEdit(editing(res.data.values, res.data.problems, res.data.unread));
      return;
    }
    const body = res.error instanceof ApiHttpError ? (res.error.body as { message?: unknown } | null | undefined) : null;
    setMessage(typeof body?.message === "string" ? body.message : "PDF を読めませんでした。もう一度選んでください。");
  }

  async function save(e: Editing) {
    const edited = fieldsOf(e.lines)
      .filter((f) => (e.cells[f.key] ?? "") !== (e.read[f.key] ?? ""))
      .map((f) => f.label);
    const { from_pdf, left, left_checked, others_checked } = e.values;
    const all = [...new Set([...e.values.edited, ...edited])];
    const values = toValues(e.cells, e.lines, { from_pdf, left, left_checked, others_checked, edited: all });
    if (values === null) {
      setMessage("金額と月数は、数字で入れてください。");
      return;
    }
    if (await saveRecord(KIND, JSON.stringify(values))) {
      setEdit(null);
      setMessage("この値で照らしました。上の表を見てください。");
    }
  }

  const set = (patch: Partial<Editing>) => {
    setEdit((now) => (now === null ? null : { ...now, ...patch }));
  };
  const check = (patch: Partial<FlowOrderFormValues>) => {
    if (edit !== null) set({ values: { ...edit.values, ...patch } });
  };
  const disabled = busy || reading;
  return (
    <section className="flow-draft" aria-label="申込書の PDF を選ぶ">
      <h4>申込書の PDF を選ぶ</h4>
      <p>
        締結されて返ってきた申込書の PDF を選ぶと、値を読んで取引と照らします。PDF は HR_HR に残しません。確かめた値だけを
        HR_HR の記録に残します（HubSpot には書きません）。CloudSign から読めるときは、そちらを使います。
      </p>
      {saved !== undefined && (
        <p>
          いまの値{parseSaved(saved.value)?.from_pdf === false && "（人が手で入れた値）"}: {orderFormText(saved.value)}（{saved.by}・{formatDateTimeJst(saved.at)}）
        </p>
      )}
      <p className="flow-pdf-actions">
        <label>
          PDF のファイル{" "}
          <input
            type="file"
            accept="application/pdf,.pdf"
            disabled={disabled}
            onChange={(event) => {
              const file = event.target.files?.[0];
              event.target.value = "";
              if (file !== undefined) void read(file);
            }}
          />
        </label>
        {edit === null && (
          <button
            type="button"
            className="jc-button"
            disabled={disabled}
            onClick={() => {
              setMessage("");
              setEdit(editing((saved && parseSaved(saved.value)) ?? EMPTY, [], []));
            }}
          >
            {saved === undefined ? "PDF を使わず手で入れる" : "いまの値を直す"}
          </button>
        )}
        {saved !== undefined && edit === null && (
          <button
            type="button"
            className="jc-button"
            disabled={disabled}
            onClick={() => {
              void saveRecord(KIND, "").then((done) => {
                if (done) setMessage("申込書の値を取り消しました。");
              });
            }}
          >
            申込書の値を取り消す
          </button>
        )}
      </p>
      {reading && <p role="status">PDF を読んでいます…</p>}
      {message !== "" && <p role="status">{message}</p>}
      {edit !== null && (
        <form
          className="flow-pdf-form"
          onSubmit={(event) => {
            event.preventDefault();
            void save(edit);
          }}
        >
          <p>
            {edit.values.from_pdf
              ? "PDF と見比べて、違う欄と空の欄を直してください。"
              : "PDF を読まずに手で入れます。全部の項目が合っても「人が確かめる」と出ます。"}
            分からない欄は空のままにします。
          </p>
          <div className="flow-pdf-grid">
            {fieldsOf(edit.lines).map((f) => {
              const value = edit.cells[f.key] ?? "";
              return (
                <label key={f.key}>
                  <span>
                    {f.label}
                    {value === "" && " ▲ 空"}
                    {edit.values.from_pdf &&
                      (value !== (edit.read[f.key] ?? "") || edit.values.edited.includes(f.label)) &&
                      " ● 人が直した"}
                  </span>
                  <input
                    type={f.type === "date" ? "date" : "text"}
                    inputMode={f.type === "number" ? "numeric" : undefined}
                    maxLength={100}
                    value={value}
                    disabled={disabled}
                    onChange={(event) => {
                      set({ cells: { ...edit.cells, [f.key]: event.target.value } });
                    }}
                  />
                </label>
              );
            })}
          </div>
          {edit.problems.length + edit.unread.length > 0 && (
            <details open={edit.unread.length + edit.problems.length <= 12}>
              <summary>PDF のうち、値として読んでいない文字（{formatCount(edit.values.left)} か所）</summary>
              <ul>
                {edit.problems.map((p) => <li key={`p${p}`}>{p}</li>)}
                {edit.unread.map((u) => <li key={`u${u}`}>{u}</li>)}
              </ul>
            </details>
          )}
          {edit.values.left > 0 && (
            <label className="flow-pdf-check">
              <input
                type="checkbox"
                checked={edit.values.left_checked}
                disabled={disabled}
                onChange={(event) => {
                  check({ left_checked: event.target.checked });
                }}
              />
              読んでいない {formatCount(edit.values.left)} か所を PDF で見て、金額・期間・プランを変える文が無いと確かめた
            </label>
          )}
          <label className="flow-pdf-check">
            <input
              type="checkbox"
              checked={edit.values.others_checked}
              disabled={disabled}
              onChange={(event) => {
                check({ others_checked: event.target.checked });
              }}
            />
            同じ会社のほかの締結済みの書類（覚書など）で、金額や期間が変わっていないと確かめた
          </label>
          <p>印が付いていない間は、全部の項目が合っても「人が確かめる」と出ます。</p>
          <p className="flow-pdf-actions">
            <button type="submit" className="jc-button" disabled={disabled}>
              この値で照らす
            </button>
            <button
              type="button"
              className="jc-button"
              disabled={disabled}
              onClick={() => {
                setEdit(null);
              }}
            >
              やめる
            </button>
          </p>
        </form>
      )}
    </section>
  );
}

/** 計上の 1 次チェック（J15・J15d）: 照合の下に、PDF を選ぶ欄。 */
export default function FirstCheck(props: DraftViewProps) {
  return (
    <>
      {props.group.drafts.map((draft) => (
        <DraftCard key={draft.id} draft={draft} {...props} />
      ))}
      {props.response.viewer_is_owner && <OrderPdfPanel {...props} />}
    </>
  );
}
