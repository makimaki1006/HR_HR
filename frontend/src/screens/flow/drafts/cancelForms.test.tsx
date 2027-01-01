// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { FlowRecordValue } from "../../../generated/FlowRecordValue";
import { BookingForm, cancelValueText, DecisionForm, DOC_SKIPPED, KEPT, OK_HEAD, ReasonForm, RequestForm } from "./cancelForms";

const request = { reason: "架空の理由", refund: true, amount: 50000, asked_on: "2026-12-10", wish: "" };
const record = (kind: string, value: unknown): FlowRecordValue => ({
  deal_id: "1", kind, sub_id: "", value: JSON.stringify(value), by: "cs@example.test", at: "2026-12-10T01:00:00Z",
});

afterEach(() => {
  cleanup();
});

it("返金ありなら額が入るまで送れず、全角の額も数字にして送る", () => {
  const save = vi.fn().mockResolvedValue(true);
  render(<RequestForm records={[]} busy={false} save={save} />);
  const button = screen.getByRole<HTMLButtonElement>("button", { name: "相談を入れる" });
  fireEvent.change(screen.getByLabelText("理由"), { target: { value: " 架空の理由 " } });
  expect(button.disabled).toBe(true);
  fireEvent.click(screen.getByLabelText("あり"));
  expect(button.disabled).toBe(true);
  // 申し出の日は、今日を初めから入れておかない
  expect(screen.getByLabelText<HTMLInputElement>("お客様の申し出の日").value).toBe("");
  fireEvent.change(screen.getByLabelText("返金の額（円）"), { target: { value: "５０,０００円" } });
  fireEvent.change(screen.getByLabelText("お客様の申し出の日"), { target: { value: "2026-12-10" } });
  fireEvent.click(button);
  expect(save).toHaveBeenLastCalledWith("cancel_request", JSON.stringify(request));
});

it("承認は、見ている相談の申し出の日と額を控えて送る", () => {
  const save = vi.fn().mockResolvedValue(true);
  render(<DecisionForm records={[record("cancel_request", request)]} busy={false} save={save} kind={OK_HEAD} />);
  expect(screen.getByText(/返金あり 50,000 円/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "事業部長として承認する" }));
  expect(JSON.parse(String(save.mock.calls[0]?.[1]))).toEqual({
    decision: "approve", note: "", asked_on: "2026-12-10", refund: true, amount: 50000,
  });
  expect(cancelValueText("cancel_decision", '{"decision":"decline","note":"続ける"}')).toBe("見送り・続ける");
});

it("合意書は出さない、は理由を入れて送り、取り消せる", () => {
  const save = vi.fn().mockResolvedValue(true);
  const { rerender } = render(<ReasonForm records={[]} busy={false} save={save} kind={DOC_SKIPPED} />);
  const button = screen.getByRole<HTMLButtonElement>("button", { name: "合意書は出さない" });
  expect(button.disabled).toBe(true);
  fireEvent.change(screen.getByLabelText("合意書を出さない理由"), { target: { value: " 始まる前のため " } });
  fireEvent.click(button);
  expect(save).toHaveBeenLastCalledWith("cancel_doc_skipped", "始まる前のため");
  const saved = { ...record("cancel_doc_skipped", ""), value: "始まる前のため" };
  rerender(<ReasonForm records={[saved]} busy={false} save={save} kind={DOC_SKIPPED} />);
  expect(screen.getByText(/cs@example.test/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "「合意書は出さない」を取り消す" }));
  expect(save).toHaveBeenLastCalledWith("cancel_doc_skipped", "");
});

it("この契約の計上は番号か URL で入れ、分からないものがあれば送れない", () => {
  const save = vi.fn().mockResolvedValue(true);
  render(<BookingForm records={[]} busy={false} save={save} />);
  const field = screen.getByLabelText(/この契約のキャンセルの計上/);
  const button = screen.getByRole<HTMLButtonElement>("button", { name: "この契約の分として入れる" });
  fireEvent.change(field, { target: { value: "51 これ" } });
  expect(button.disabled).toBe(true);
  fireEvent.change(field, { target: { value: "51、https://app.hubspot.com/contacts/1/record/0-3/52" } });
  fireEvent.click(button);
  expect(save).toHaveBeenLastCalledWith("cancel_booking", "51,52");
});

it("閉じない、は理由を入れて送る", () => {
  const save = vi.fn().mockResolvedValue(true);
  render(<ReasonForm records={[]} busy={false} save={save} kind={KEPT} />);
  fireEvent.change(screen.getByLabelText(/閉じない理由/), { target: { value: "契約し直した" } });
  fireEvent.click(screen.getByRole("button", { name: "閉じない（続きの契約がある）" }));
  expect(save).toHaveBeenLastCalledWith("cancel_kept", "契約し直した");
});
