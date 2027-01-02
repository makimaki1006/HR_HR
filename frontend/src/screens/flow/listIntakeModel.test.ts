// リストの受け取りと配る案の、画面の部品の試験（値はすべて架空）。
import { describe, expect, it } from "vitest";
import { ApiHttpError, AuthRequiredError } from "../../api/client";
import { buildFixtureResponse, buildUncheckedResponse } from "./listIntakeFixture";
import {
  BUCKET_FILTERS,
  BUCKET_LABEL,
  MAX_ROWS_SHOWN,
  TEAM_LABEL,
  bucketFilterLabel,
  checkProgress,
  csvFileName,
  downloadCsv,
  errorText,
  filterRows,
  hasImportRows,
  jobLabel,
  visibleRows,
} from "./listIntakeModel";

describe("区分の言い回し", () => {
  it("3 区分と配る先の表示名が決まっている", () => {
    expect(BUCKET_LABEL).toEqual({
      new: "新しい",
      existing: "HubSpot にある",
      needs_review: "判断が要る",
    });
    expect(TEAM_LABEL).toEqual({ fs: "FS", bpo: "BPO" });
    expect(BUCKET_FILTERS).toEqual(["all", "new", "existing", "needs_review", "no_phone"]);
    expect(bucketFilterLabel("all")).toBe("全部");
    expect(bucketFilterLabel("needs_review")).toBe("判断が要る");
  });
});

describe("行の絞り込み", () => {
  const rows = buildFixtureResponse().rows;

  it("区分で絞り込める（全部のときはそのまま）", () => {
    expect(filterRows(rows, "all")).toHaveLength(4);
    expect(filterRows(rows, "new").map((r) => r.row_no)).toEqual([1]);
    expect(filterRows(rows, "existing").map((r) => r.row_no)).toEqual([2]);
    expect(filterRows(rows, "needs_review").map((r) => r.row_no)).toEqual([3, 4]);
    expect(filterRows(rows, "no_phone").map((r) => r.row_no)).toEqual([4]);
  });

  it("画面に並べるのは上限までで、残りの件数を出す", () => {
    const base = rows[0];
    if (base === undefined) throw new Error("見本の行が無い");
    const many = Array.from({ length: MAX_ROWS_SHOWN + 5 }, (_, i) => ({
      ...base,
      row_no: i + 1,
    }));
    const shown = visibleRows(many, "all");
    expect(shown.rows).toHaveLength(MAX_ROWS_SHOWN);
    expect(shown.hidden).toBe(5);
    expect(visibleRows(rows, "all").hidden).toBe(0);
  });
});

describe("取り込み用の CSV", () => {
  it("サーバが CSV を作り、新しい行があるときだけ保存できる", () => {
    expect(hasImportRows({ ...buildFixtureResponse(), csv: "会社名\n", import_count: 1 })).toBe(true);
    // 確かめ用の記録で照らしただけのときは、CSV が空
    expect(hasImportRows(buildFixtureResponse())).toBe(false);
    expect(hasImportRows(buildUncheckedResponse())).toBe(false);
  });

  it("ファイル名に時刻が入って、中の値は入らない", () => {
    const name = csvFileName(new Date(2026, 11, 30, 9, 5));
    expect(name).toBe("list-intake-20261230-0905.csv");
  });

  it("画面が無い環境では保存できないと返す（落ちない）", () => {
    // この試験は node で走る（document が無い）。押しても例外にしない。
    expect(downloadCsv("a,b\n", "x.csv")).toBe(false);
  });
});

describe("表示の部品", () => {
  it("求人の有無は読めなかった値を埋めない", () => {
    expect(jobLabel(true)).toBe("あり");
    expect(jobLabel(false)).toBe("なし");
    expect(jobLabel(null)).toBe("—");
  });
});

describe("読み込めなかったときの文", () => {
  it("サーバが返した文をそのまま出す", () => {
    const error = new ApiHttpError(413, {
      error_kind: "too_large",
      message: "ファイルが大きすぎます。読まずに止めました。",
    });
    expect(errorText(error)).toBe("ファイルが大きすぎます。読まずに止めました。");
  });

  it("管理者でない人には管理者だけの画面だと伝える", () => {
    expect(errorText(new ApiHttpError(403))).toBe("この画面は管理者だけが見られます。");
  });

  it("ログインが切れたら、開き直すよう言う", () => {
    expect(errorText(new AuthRequiredError("login required"))).toContain("ログインが切れています");
  });

  it("413 で文が無ければ、上限の文を出す", () => {
    expect(errorText(new ApiHttpError(413))).toContain("読まずに止めました");
  });

  it("それ以外はやり直すよう言う", () => {
    expect(errorText(new Error("boom"))).toContain("読み込めませんでした");
  });
});

it("進み具合は、見込みの件数が分かってから割合を出す", () => {
  expect(checkProgress(0, 0)).toContain("読み始めています");
  expect(checkProgress(1500, 300000)).toContain("1,500 / 約 300,000 件、0%");
  expect(checkProgress(300100, 300000)).toContain("99%");
});
