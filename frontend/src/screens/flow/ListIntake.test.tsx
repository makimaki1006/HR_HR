// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ListIntakeScreen } from "./ListIntake";
import type { ListIntakeCheckResponse } from "../../generated/ListIntakeCheckResponse";
import { buildFixtureResponse, buildUncheckedResponse } from "./listIntakeFixture";

interface Reply {
  status: number;
  body: string;
  contentType?: string;
}

interface Stub {
  /** 送った URL と、FormData の中身（ファイル名と、確かめ用の JSON）。 */
  requests: { url: string; fileName: string; hubspot: string | null; check: boolean }[];
}

/** apiUpload は XMLHttpRequest を使うので、応答だけ差し替える。 */
function installXhr(reply: (url: string) => Reply): Stub {
  const requests: Stub["requests"] = [];
  class FakeXhr {
    status = 0;
    responseText = "";
    responseURL = "";
    responseType = "";
    upload: { onprogress: ((ev: ProgressEvent) => void) | null } = { onprogress: null };
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    onabort: (() => void) | null = null;
    private url = "";
    private contentType = "";

    open(_method: string, url: string): void {
      this.url = url;
    }

    setRequestHeader(): void {
      /* 使わない */
    }

    getResponseHeader(): string {
      return this.contentType;
    }

    send(body: FormData): void {
      const file = body.get("file");
      const hubspot = body.get("hubspot");
      requests.push({
        url: this.url,
        fileName: file instanceof File ? file.name : "",
        hubspot: typeof hubspot === "string" ? hubspot : null,
        check: body.get("check") === "1",
      });
      const r = reply(this.url);
      this.status = r.status;
      this.responseText = r.body;
      this.contentType = r.contentType ?? "application/json";
      this.responseURL = this.url;
      queueMicrotask(() => {
        this.onload?.();
      });
    }

    abort(): void {
      this.onabort?.();
    }
  }
  vi.stubGlobal("XMLHttpRequest", FakeXhr);
  return { requests };
}

function json(reply: unknown, status = 200): Reply {
  return { status, body: JSON.stringify(reply) };
}

function pickFile(): void {
  const input = screen.getByLabelText("受け取ったリスト（CSV・タブ区切り）");
  const file = new File(["会社名\n"], "list.csv", { type: "text/csv" });
  fireEvent.change(input, { target: { files: [file] } });
}

function submit(): void {
  fireEvent.click(screen.getByRole("button", { name: "照らさずに読み込む" }));
}

function countsText(): string {
  return document.querySelector(".li-counts")?.textContent ?? "";
}

const NO_CHECK: ListIntakeCheckResponse = {
  status: "none",
  started_at: null,
  finished_at: null,
  read: 0,
  expected: 0,
  message: null,
  result: null,
};

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("リストの受け取りと配る案の画面", () => {
  it("ファイルを選ばずに押したら、ファイルを選ぶよう言う", () => {
    installXhr(() => json(buildFixtureResponse()));
    render(<ListIntakeScreen />);
    submit();
    expect(screen.getByRole("alert").textContent).toContain("リストのファイルを選んでください");
  });

  it("読み込んだら、3 区分と番号なしと重なりと配る案を出す", async () => {
    const stub = installXhr(() => json(buildFixtureResponse()));
    render(<ListIntakeScreen />);
    pickFile();
    submit();

    await screen.findByText("行の一覧");
    expect(stub.requests).toHaveLength(1);
    const first = stub.requests[0];
    expect(first?.url).toBe("/api/admin/flow/list-intake");
    expect(first?.fileName).toBe("list.csv");
    // 確かめ用の JSON を渡していないときは付けない
    expect(first?.hubspot).toBeNull();

    // 件数（読めた行 4・新しい 1・HubSpot にある 1・判断が要る 2・番号なし 1・重なり 1）
    const counts = countsText();
    expect(counts).toContain("読めた行: 4");
    expect(counts).toContain("新しい: 1");
    expect(counts).toContain("HubSpot にある: 1");
    expect(counts).toContain("判断が要る: 2");
    expect(counts).toContain("番号なし: 1");
    expect(counts).toContain("同じリストの中の重なり: 1");
    expect(counts).toContain("読まなかった行（社名が空）: 0");

    // 配る案: 新しい 1 件が FS 1 件・BPO 0 件
    expect(
      screen.getByText("新しい会社 1 件のうち、FS 1 件・BPO 0 件です。"),
    ).toBeTruthy();
    // 確かめ用の記録で照らしたときは、本物ではないと知らせる
    expect(document.querySelector(".li-warning")?.textContent).toContain(
      "確かめ用に渡された記録（1 件）",
    );
    // 番号なしと担当なしの注意
    const problems = document.querySelector(".li-problems")?.textContent ?? "";
    expect(problems).toContain("電話番号が無い会社が 1 件");
    expect(problems).toContain("担当が設定されていません");

    // 行と理由が出る（サンプル測量は 1 行目と 3 行目の 2 件）
    expect(screen.getAllByText("サンプル測量")).toHaveLength(2);
    expect(screen.getByText("番号なし工業")).toBeTruthy();
    expect(
      screen.getByText("同じリストの 1 行目と社名が同じ（正規化後が一致）"),
    ).toBeTruthy();
    // HubSpot の記録へのリンク
    const link = screen.getByRole("link", { name: /会社: サンプル工業/ });
    expect(link.getAttribute("href")).toBe(
      "https://app.hubspot.com/contacts/1234/record/0-2/1001/",
    );

    // 新しい行があっても、確かめ用の記録では取り込み用の CSV を保存できない
    const save = screen.getByRole("button", { name: "取り込み用の CSV を保存する" });
    expect(save.hasAttribute("disabled")).toBe(true);
    expect(document.querySelector(".li-result")?.textContent).toContain(
      "本物の HubSpot と照らし終わるまで、取り込み用の CSV は作りません",
    );
  });

  it("確かめ用の JSON を入れたら、それを送って照らした記録の件数が出る", async () => {
    const stub = installXhr(() => json(buildFixtureResponse()));
    render(<ListIntakeScreen />);
    pickFile();
    fireEvent.click(screen.getByText("確かめ用：HubSpot の会社・取引の記録（任意）"));
    fireEvent.change(
      screen.getByLabelText("確かめ用の HubSpot の記録（JSON）"),
      {
        target: {
          value:
            '[{"kind":"company","id":"1","name":"サンプル工業","phone":"06-0000-0002"}]',
        },
      },
    );
    submit();

    await screen.findByText("行の一覧");
    expect(stub.requests[0]?.hubspot).toContain("サンプル工業");
  });

  it("HubSpot と照らしていないときは、新しい 0 件で CSV を保存できない", async () => {
    installXhr(() => json(buildUncheckedResponse()));
    render(<ListIntakeScreen />);
    pickFile();
    submit();

    await screen.findByText("行の一覧");
    expect(document.querySelector(".li-warning")?.textContent).toContain(
      "HubSpot の会社・取引と照らしていません",
    );
    expect(countsText()).toContain("新しい: 0");
    const save = screen.getByRole("button", { name: "取り込み用の CSV を保存する" });
    expect(save.hasAttribute("disabled")).toBe(true);
    expect(document.querySelector(".li-result")?.textContent).toContain("Shift-JIS");
  });

  it("区分の絞り込みで、選んだ区分の行だけになる", async () => {
    installXhr(() => json(buildFixtureResponse()));
    render(<ListIntakeScreen />);
    pickFile();
    submit();
    await screen.findByText("行の一覧");
    const rowCount = (): number => document.querySelectorAll(".li-table tbody tr").length;
    expect(rowCount()).toBe(4);

    fireEvent.click(screen.getByRole("button", { name: "判断が要る" }));
    await waitFor(() => {
      expect(rowCount()).toBe(2);
    });
    expect(screen.getByText("番号なし工業")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "新しい" }));
    await waitFor(() => {
      expect(rowCount()).toBe(1);
    });
    expect(screen.queryByText("番号なし工業")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "全部" }));
    await waitFor(() => {
      expect(rowCount()).toBe(4);
    });
  });

  it("上限を超えたら、サーバの文をそのまま出す", async () => {
    installXhr(() =>
      json(
        {
          error_kind: "too_large",
          message:
            "ファイルが大きすぎます（9000000 バイト。上限は 8388608 バイト）。読まずに止めました。ファイルを分けてください。",
        },
        413,
      ),
    );
    render(<ListIntakeScreen />);
    pickFile();
    submit();

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("読まずに止めました");
    expect(screen.queryByText("行の一覧")).toBeNull();
  });

  it("管理者でない人には、管理者だけの画面だと伝える", async () => {
    installXhr(() => ({
      status: 403,
      body: "管理者権限が必要です",
      contentType: "text/plain",
    }));
    render(<ListIntakeScreen />);
    pickFile();
    submit();

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("この画面は管理者だけが見られます");
  });

  /** 照らしている仕事の様子を、GET のたびに順に返す（最後の値を返し続ける）。 */
  function installCheck(states: Partial<ListIntakeCheckResponse>[]): void {
    let i = 0;
    vi.stubGlobal("fetch", () => {
      const state = { ...NO_CHECK, ...states[Math.min(i, states.length - 1)] };
      i += 1;
      return Promise.resolve(
        new Response(JSON.stringify(state), { headers: { "content-type": "application/json" } }),
      );
    });
  }

  it("HubSpot と照らすと、進み具合を出し、終わったら取り込み用の CSV を保存できる", async () => {
    const done = {
      ...buildFixtureResponse(),
      hubspot_source: "hubspot" as const,
      existing_count: 300000,
      csv: "会社名\nサンプル測量\n",
      import_count: 1,
    };
    installCheck([
      NO_CHECK,
      { status: "reading", read: 1500, expected: 300000 },
      { status: "ready", finished_at: "2026/12/30 10:20", result: done },
    ]);
    const stub = installXhr(() => json({ ...NO_CHECK, status: "reading" }, 202));
    render(<ListIntakeScreen pollMs={20} />);
    pickFile();
    fireEvent.click(screen.getByRole("button", { name: "HubSpot と照らす" }));

    expect((await screen.findByRole("status")).textContent).toContain("HubSpot");
    expect(stub.requests[0]?.check).toBe(true);
    // 照らしている間は、重ねて始められない
    expect(screen.getByRole("button", { name: "HubSpot と照らす" }).hasAttribute("disabled")).toBe(
      true,
    );
    await screen.findByText("行の一覧");
    expect(document.querySelector(".li-result")?.textContent).toContain(
      "300,000 件と照らしました（2026/12/30 10:20 まで）",
    );
    expect(
      screen.getByRole("button", { name: "取り込み用の CSV を保存する" }).hasAttribute("disabled"),
    ).toBe(false);
    expect(screen.getByRole("button", { name: "番号なしの一覧を保存する" })).toBeTruthy();
  });

  it("照らしている途中で仕事が消えたら、照らし終わっていないと出し、CSV を出さない", async () => {
    installCheck([{ status: "reading", read: 1, expected: 9 }, NO_CHECK]);
    render(<ListIntakeScreen pollMs={20} />);
    expect((await screen.findByRole("alert")).textContent).toContain("照らし終わっていません");
    expect(screen.queryByRole("button", { name: "取り込み用の CSV を保存する" })).toBeNull();
  });

  it("照らせなかったときは、理由を出して結果を出さない", async () => {
    installCheck([{ status: "failed", message: "HubSpot の会社・取引を読み切れませんでした。" }]);
    render(<ListIntakeScreen />);
    expect((await screen.findByRole("alert")).textContent).toContain("読み切れませんでした");
    expect(screen.queryByText("行の一覧")).toBeNull();
  });
});
