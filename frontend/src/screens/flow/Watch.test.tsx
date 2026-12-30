// @vitest-environment happy-dom
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { sortRows, WatchTable } from "./Watch";
import type { WatchResponse } from "../../generated/WatchResponse";

const data: WatchResponse = {
  checked_at: "2026-12-25T08:15:00+09:00",
  github_read_at: "2026-12-25T08:15:00+09:00",
  hidden_owner_only: 1,
  actions_minutes: { month: "2026-12", minutes: 1500, alert_at: 1400, partial: false },
  rows: [
    { source: "HR_HR", name: "架空の処理", state: "ok", last_at: null, stopped_days: null, note: "" },
    {
      source: "GitHub Actions",
      name: "example-org/automation 前確の見張り",
      state: "stopped",
      last_at: "2026-12-22T07:00:00+09:00",
      stopped_days: 3,
      note: "12/24 07:00 に動くはずでしたが、動いていません",
    },
    { source: "GAS", name: "心拍", state: "not_configured", last_at: null, stopped_days: null, note: "設定なし" },
    {
      source: "GitHub Actions",
      name: "手で止めたもの",
      state: "expected_off",
      last_at: null,
      stopped_days: null,
      note: "止めてあります（2026-12-01 架空の理由）",
    },
  ],
};

describe("土台の止まりの見張り", () => {
  it("止まっているものを先に並べ、印と文字で分ける", () => {
    expect(sortRows(data.rows).map((r) => r.state)).toEqual([
      "stopped",
      "not_configured",
      "expected_off",
      "ok",
    ]);
    render(<WatchTable data={data} />);
    expect(screen.getByText("▲ 止まっている")).toBeTruthy();
    expect(screen.getByText("3 日")).toBeTruthy();
    expect(screen.getByText("－ 設定が無くて見張れていない")).toBeTruthy();
    // Mac の毎朝の回はオーナーにだけ出す
    expect(screen.getByText("Mac の毎朝の回の結果は、オーナーにだけ出します。")).toBeTruthy();
    // 止めてあるものは別の表に、日付と理由つきで出す
    const [main, off] = screen.getAllByRole("table");
    expect(main?.textContent).not.toContain("手で止めたもの");
    expect(off?.textContent).toContain("2026-12-01 架空の理由");
    // 線を超えた実行時間
    expect(screen.getByText(/実行時間: 1500 分/)).toBeTruthy();
  });
});
