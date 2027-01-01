import { describe, expect, it } from "vitest";
import { buildFixtureResponse, FIXTURE_ROWS } from "./fixture";
import {
  STAGES,
  arrangeTasks,
  assigneeState,
  bucketOf,
  compareTasks,
  foldTasks,
  groupCarried,
  groupTasks,
  hasMembers,
  isOverdue,
  junctionRank,
  listNote,
  stageOf,
  summarize,
  taskLinks,
  unassignedOnly,
  unconfirmedKinds,
  formatCount,
  splitEnding,
} from "./flowModel";
import type { FlowTask } from "../../generated/FlowTask";

const TODAY = "2026-12-30";

function task(over: Partial<FlowTask> & { junction: string }): FlowTask {
  const base: FlowTask = {
    key: `${over.junction}:${over.object_id ?? "1"}:${over.started_at ?? "2026-12-01T09:00:00+09:00"}`,
    junction: over.junction,
    junction_label: "見出し",
    step_from: "前の工程",
    action: "やること",
    assignee_email: "synthetic@example.test",
    assignee_name: "合成担当",
    assignee_missing: false,
    assignee_source: "confirmed",
    has_draft: false,
    object_type: "deal",
    object_id: "1",
    title: "合成案件",
    started_at: "2026-12-01T09:00:00+09:00",
    due_on: TODAY,
    overdue_days: 0,
    count: null,
    carried_count: null,
    can_mark_done: false,
    hubspot_url: "https://app.hubspot.com/contacts/0/record/0-3/1",
    app_url: "/app/job-copy?deal=1",
  };
  return { ...base, ...over };
}

describe("件数だけの行から開く並びの説明", () => {
  const recall = (key: string, app_url: string) => listNote(task({ junction: "J04c", key, app_url }));
  it("再架電日の並びを開く行には、件数が少し違うことがあると添える", () => {
    expect(recall("J04c:owner:301", "/app/crm?list=recall&owner=301")).toContain("数が少し違うことがあります");
    expect(recall("J04g:owner:all", "/app/crm?list=recall&owner=all&old=1")).toContain("数が少し違うことがあります");
  });
  it("担当の付け直しの行は並びを開かないので、添えない", () => {
    expect(recall("J04c:owner:none", "/app/flow?task=J04c%3Aowner%3Anone")).toBeNull();
  });
});

describe("1 人がさばける量にする並び", () => {
  it("前から残っているものは、満了まで 30 日以内を近い順に先へ分ける", () => {
    const carried = (object_id: string, ends_on?: string) => ({
      ...task({ junction: "J22", key: `J22:${object_id}`, object_id }),
      ...(ends_on === undefined ? {} : { ends_on }),
    });
    const { ending, rest } = splitEnding(
      [carried("1", "2027-02-04"), carried("2", "2027-02-03"), carried("3"), carried("4", "2026-12-20")],
      "2027-01-04",
    );
    expect(ending.map((t) => t.object_id)).toEqual(["4", "2"]);
    expect(rest.map((t) => t.object_id)).toEqual(["1", "3"]);
  });
  it("応募は新しい順に並べる", () => {
    const applicant = (object_id: string, started_at: string) =>
      task({ junction: "J21", key: `J21:${object_id}`, object_id, object_type: "applicant", started_at });
    const rows = [
      applicant("1", "2026-12-28T09:00:00+09:00"),
      applicant("2", "2027-01-04T09:00:00+09:00"),
      applicant("3", "2027-01-03T09:00:00+09:00"),
    ];
    expect(rows.sort((a, b) => compareTasks(a, b, TODAY)).map((t) => t.object_id)).toEqual(["2", "3", "1"]);
  });
  it("1 回の作業としてまとめた行は開ける", () => {
    expect(hasMembers(task({ junction: "J03", key: "J03:batch", count: null }))).toBe(true);
  });
});

describe("件数の書き方", () => {
  it("4 桁から桁の区切りを入れる", () => {
    expect([0, 999, 1234, 1234567].map(formatCount)).toEqual(["0", "999", "1,234", "1,234,567"]);
  });
});

describe("工程の順", () => {
  it("工程は仕様の並び（リスト → 架電 → … → 再契約）で、そのほかが最後", () => {
    expect(STAGES.map((stage) => stage.label)).toEqual([
      "リスト",
      "架電",
      "アポ",
      "商談",
      "受注",
      "引き継ぎ",
      "初回",
      "掲載",
      "応募",
      "運用",
      "継続",
      "キャンセル",
      "再契約",
      "そのほか",
    ]);
    expect(STAGES[STAGES.length - 1]?.id).toBe("other");
  });

  it("J01〜J26 と J15b はすべて工程が決まる（そのほかに落ちない）", () => {
    const numbers = [
      ...Array.from({ length: 26 }, (_, index) => `J${String(index + 1).padStart(2, "0")}`),
      "J15b",
    ];
    for (const junction of numbers) {
      expect(stageOf(junction), junction).not.toBe("other");
    }
    // 具体値
    expect(stageOf("J01")).toBe("list");
    expect(stageOf("J04")).toBe("call");
    expect(stageOf("J06")).toBe("apo");
    expect(stageOf("J09")).toBe("meeting");
    expect(stageOf("J15")).toBe("order");
    expect(stageOf("J15b")).toBe("order");
    expect(stageOf("J18")).toBe("handover");
    expect(stageOf("J19")).toBe("first");
    expect(stageOf("J20")).toBe("listing");
    expect(["J16b", "J16c", "J16d", "J16f"].map(stageOf)).toEqual(["order", "order", "order", "order"]);
    expect(stageOf("J20c")).toBe("operation");
    expect(stageOf("J21")).toBe("applicant");
    expect(stageOf("J21b")).toBe("applicant");
    expect(stageOf("J22")).toBe("operation");
    expect(stageOf("J22d")).toBe("operation");
    expect(stageOf("J24")).toBe("renewal");
    expect(stageOf("J25")).toBe("recontract");
  });

  it("知らない番号は「そのほか」に出る（落とさない）", () => {
    for (const junction of ["J27", "J99", "J0", "J1", "j06", "J06 ", " J06", "", "J15z", "X01"]) {
      expect(stageOf(junction), junction).toBe("other");
    }
  });

  it("同じ工程の中は J15 → J15b → J16 の順に並ぶ", () => {
    expect(junctionRank("J15")).toBeLessThan(junctionRank("J15b"));
    expect(junctionRank("J15b")).toBeLessThan(junctionRank("J16"));
    expect(junctionRank("J01")).toBeLessThan(junctionRank("J02"));
    // 読めない番号は最後
    expect(junctionRank("JX1")).toBe(Number.MAX_SAFE_INTEGER);
    expect(junctionRank("")).toBe(Number.MAX_SAFE_INTEGER);
  });
});

describe("期限の区切り", () => {
  it("期限を過ぎた・今日・あとで全件を分ける", () => {
    const tasks = [
      task({ junction: "J04", due_on: "2026-12-27", overdue_days: 2 }),
      task({ junction: "J06", due_on: TODAY, overdue_days: 0 }),
      task({ junction: "J07", due_on: "2026-12-31", overdue_days: 0 }),
    ];
    expect(tasks.map((t) => bucketOf(t, TODAY))).toEqual(["overdue", "today", "later"]);
    expect(summarize(tasks, TODAY)).toEqual({ overdue: 1, today: 1, later: 1 });
  });

  it("営業日で 0 日でも、期限の日が今日より前なら「期限を過ぎた」", () => {
    const weekend = task({ junction: "J04", due_on: "2026-12-29", overdue_days: 0 });
    expect(isOverdue(weekend, TODAY)).toBe(true);
    expect(bucketOf(weekend, TODAY)).toBe("overdue");
    const today = task({ junction: "J04", due_on: TODAY, overdue_days: 0 });
    expect(isOverdue(today, TODAY)).toBe(false);
  });

  it("期限が読めない行は overdue_days だけで決める", () => {
    const unreadable = task({ junction: "J04", due_on: "", overdue_days: 0 });
    expect(isOverdue(unreadable, TODAY)).toBe(false);
    expect(bucketOf(unreadable, TODAY)).toBe("later");
  });
});


describe("担当の決まり方", () => {
  it("confirmed と取引の項目で決めた担当は印を出さない", () => {
    expect(
      assigneeState(task({ junction: "J04", assignee_source: "confirmed" })),
    ).toBe("confirmed");
    // 取引の項目で決めた担当は印を出さない
    expect(
      assigneeState(task({ junction: "J04", assignee_source: "deal_field" })),
    ).toBe("confirmed");
  });

  it("candidate は候補、fallback と assignee_missing は決まっていない", () => {
    expect(
      assigneeState(task({ junction: "J04", assignee_source: "candidate" })),
    ).toBe("candidate");
    expect(
      assigneeState(task({ junction: "J04", assignee_source: "fallback" })),
    ).toBe("fallback");
    expect(assigneeState(task({ junction: "J04", assignee_missing: true }))).toBe(
      "fallback",
    );
    expect(
      assigneeState(
        task({ junction: "J04", assignee_source: "confirmed", assignee_missing: true }),
      ),
    ).toBe("fallback");
  });

  it("担当が決まっていない行は assignee_source が fallback の行も含む", () => {
    const rows = [
      task({ junction: "J04", assignee_source: "fallback", object_id: "1" }),
      task({ junction: "J04", assignee_source: "candidate", object_id: "2" }),
      task({ junction: "J04", object_id: "3" }),
    ];
    expect(unassignedOnly(rows).map((row) => row.object_id)).toEqual(["1"]);
  });

  it("見本に候補・決まっていないの行がそれぞれある", () => {
    const fixture = buildFixtureResponse(TODAY);
    expect(fixture.tasks.filter((t) => assigneeState(t) === "candidate")).toHaveLength(1);
    expect(fixture.tasks.filter((t) => assigneeState(t) === "fallback")).toHaveLength(1);
  });
});

describe("見本（架空の 10 行）", () => {
  const fixture = buildFixtureResponse(TODAY);

  it("10 行で、期限を過ぎた 3 件・今日 3 件・あと 4 件", () => {
    expect(fixture.tasks).toHaveLength(FIXTURE_ROWS);
    expect(summarize(fixture.tasks, TODAY)).toEqual({ overdue: 3, today: 3, later: 4 });
    expect(fixture.enabled).toBe(true);
    expect(fixture.stale).toBe(false);
    expect(fixture.problems).toEqual([]);
  });

  it("工程の順に並び、1 件も落とさない", () => {
    const groups = groupTasks(fixture.tasks, TODAY);
    expect(groups.map((group) => group.label)).toEqual([
      "架電",
      "アポ",
      "受注",
      "引き継ぎ",
      "初回",
      "応募",
      "継続",
      "再契約",
      "そのほか",
    ]);
    const total = groups.reduce((sum, group) => sum + group.tasks.length, 0);
    expect(total).toBe(fixture.tasks.length);
    // 表に無い番号（J99）は最後の「そのほか」に出る
    const other = groups[groups.length - 1];
    expect(other?.stage).toBe("other");
    expect(other?.tasks.map((t) => t.junction)).toEqual(["J99"]);
  });

  it("どの工程でも、期限を過ぎた行が先頭に来る", () => {
    const groups = groupTasks(fixture.tasks, TODAY);
    for (const group of groups) {
      const buckets = group.tasks.map((t) => bucketOf(t, TODAY));
      const firstNonOverdue = buckets.findIndex((bucket) => bucket !== "overdue");
      if (firstNonOverdue >= 0) {
        expect(buckets.slice(firstNonOverdue).includes("overdue")).toBe(false);
      }
      const firstLater = buckets.indexOf("later");
      if (firstLater >= 0) {
        expect(buckets.slice(firstLater).every((bucket) => bucket === "later")).toBe(true);
      }
    }
    // 具体値: アポは J06（期限を過ぎた）→ J07（今日）
    const apo = groups.find((group) => group.stage === "apo");
    expect(apo?.tasks.map((t) => t.junction)).toEqual(["J06", "J07"]);
    expect(apo?.overdue).toBe(1);
    expect(apo?.today).toBe(1);
  });

  it("同じ期限の日なら、つなぎ目の番号順に並ぶ", () => {
    const sameDay = [
      task({ junction: "J16", due_on: "2027-01-05", key: "J16:1" }),
      task({ junction: "J15b", due_on: "2027-01-05", key: "J15b:1" }),
      task({ junction: "J15", due_on: "2027-01-05", key: "J15:1" }),
    ];
    const sorted = [...sameDay].sort((a, b) => compareTasks(a, b, TODAY));
    expect(sorted.map((t) => t.junction)).toEqual(["J15", "J15b", "J16"]);
    const groups = groupTasks(sameDay, TODAY);
    expect(groups).toHaveLength(1);
    expect(groups[0]?.tasks.map((t) => t.junction)).toEqual(["J15", "J15b", "J16"]);
  });

  it("「済み」が押せるのは can_mark_done の行だけ（見本は 2 行）", () => {
    const can = fixture.tasks.filter((t) => t.can_mark_done);
    expect(can.map((t) => t.junction)).toEqual(["J18", "J25"]);
  });

  it("担当が決まっていない行だけを抜き出せる", () => {
    const missing = unassignedOnly(fixture.tasks);
    expect(missing).toHaveLength(1);
    expect(missing[0]?.junction).toBe("J25");
    expect(missing[0]?.assignee_missing).toBe(true);
  });

  it("見本は全部架空（応募の行に名前は無い）", () => {
    const applicant = fixture.tasks.find((t) => t.object_type === "applicant");
    expect(applicant?.title).toBe("応募 900006");
    for (const t of fixture.tasks) {
      expect(t.hubspot_url).toContain("/contacts/0/");
      expect(t.assignee_email ?? "").toMatch(/@example\.test$/);
      if (t.object_type === "deal") expect(t.title).toContain("合成");
      else expect(t.title).toMatch(/^応募 \d+$/);
    }
  });
});

describe("groupCarried", () => {
  it("前から残っているものを決まりごと・担当ごとに 1 行にまとめ、まとめた行の件数を足す", () => {
    const [base] = buildFixtureResponse("2027-01-06").tasks;
    if (!base) throw new Error("見本の行が無い");
    const row = (over: Partial<FlowTask>): FlowTask => ({ ...base, ...over });
    const x = { assignee_email: "x@example.test", assignee_name: "合成X" };
    const y = { assignee_email: "y@example.test", assignee_name: "合成Y" };
    const groups = groupCarried([
      row({ ...x, key: "a", junction: "J23", junction_label: "継続の情報", count: null }),
      row({ ...x, key: "b", junction: "J23", junction_label: "継続の情報", count: null }),
      row({ ...x, key: "c", junction: "J04", junction_label: "架電", count: 7 }),
      row({ ...y, key: "d", junction: "J23", junction_label: "継続の情報", count: null }),
    ]);
    expect(groups.map((g) => [g.junction, g.assignee, g.count, g.tasks.length])).toEqual([
      ["J04", "合成X", 7, 1],
      ["J23", "合成X", 2, 2],
      ["J23", "合成Y", 1, 1],
    ]);
    expect(groupCarried([])).toEqual([]);
  });

  it("済みの MTG とまだの MTG は、同じ決まり・同じ担当でも別の行にし、見出しはそれぞれの名前にする (D181)", () => {
    const [base] = buildFixtureResponse("2027-01-06").tasks;
    if (!base) throw new Error("見本の行が無い");
    const row = (over: Partial<FlowTask>): FlowTask => ({
      ...base,
      assignee_email: "x@example.test",
      assignee_name: "合成X",
      junction: "J22",
      count: null,
      ...over,
    });
    const held = "定期 MTG（結果を入れる）";
    const rows = [
      row({ key: "a", junction_label: held }),
      row({ key: "b", junction_label: "定期 MTG" }),
      row({ key: "c", junction_label: "定期 MTG" }),
    ];
    for (const byPerson of [true, false]) {
      const groups = groupCarried(rows, byPerson);
      expect(groups.map((g) => [g.label, g.count])).toEqual(
        expect.arrayContaining([
          [held, 1],
          ["定期 MTG", 2],
        ]),
      );
      expect(groups).toHaveLength(2);
      expect(new Set(groups.map((g) => g.key)).size).toBe(2);
    }
  });
});

describe("foldTasks", () => {
  const TODAY_ = "2027-01-04";
  const apo = (index: number, meeting: string | undefined, email = "x@example.test"): FlowTask => {
    const [base] = buildFixtureResponse(TODAY_).tasks;
    if (!base) throw new Error("見本の行が無い");
    return {
      ...base,
      key: `J06b:${String(index)}`,
      junction: "J06b",
      assignee_email: email,
      count: null,
      due_on: TODAY_,
      overdue_days: 0,
      ...(meeting === undefined ? {} : { meeting_on: meeting }),
    };
  };
  const meetings = ["2027-01-20", undefined, "2027-01-06", "2027-01-13", "2027-01-05"];

  it("前から残っている分は 2 件から 1 行にたたみ、新しい分とは混ぜない", () => {
    const old = (index: number): FlowTask => ({
      ...apo(index, undefined),
      junction_label: "見出し（前から残っている分）",
      due_on: "2026-12-10",
      overdue_days: 9,
    });
    const kinds = (tasks: FlowTask[]) => foldTasks(tasks, TODAY_).map((line) => line.kind);
    expect(kinds([old(1)])).toEqual(["task"]);
    expect(kinds([apo(0, undefined), old(1), old(2)])).toEqual(["task", "fold"]);
    // 期限は残るので、たたんだ行にも期限切れの件数が出る
    const [line] = foldTasks([old(1), old(2)], TODAY_);
    expect(line?.kind === "fold" && line.fold.overdue).toBe(2);
  });

  it("同じ人・同じ番号が 5 件までは 1 件ずつ、6 件からたたみ、商談の近い順に並べる", () => {
    const five = meetings.map((m, i) => apo(i, m));
    expect(foldTasks(five, TODAY_).map((line) => line.kind)).toEqual(Array(5).fill("task"));

    const other = apo(90, "2027-01-07", "y@example.test");
    const lines = foldTasks([...five, other, apo(5, "2027-01-08")], TODAY_);
    expect(lines.map((line) => line.kind)).toEqual(["fold", "task"]);
    const [first] = lines;
    if (first?.kind !== "fold") throw new Error("たたんだ行が無い");
    expect(first.fold.tasks.map((t) => t.meeting_on)).toEqual([
      "2027-01-05",
      "2027-01-06",
      "2027-01-08",
      "2027-01-13",
      "2027-01-20",
      undefined,
    ]);
    expect(first.fold.nextMeeting).toBe("2027-01-05");
    expect([first.fold.overdue, first.fold.today]).toEqual([0, 6]);
  });

  it("MTG が済んでいる行とまだの行は、同じ人・同じ番号でも別にたたむ（D181）", () => {
    const held = (index: number): FlowTask => ({
      ...apo(index, undefined),
      junction_label: `${apo(index, undefined).junction_label}（結果を入れる）`,
    });
    const notYet = Array.from({ length: 7 }, (_, i) => apo(i, undefined));
    const lines = foldTasks([held(50), ...notYet], TODAY_);
    expect(lines.map((line) => line.kind)).toEqual(["task", "fold"]);
    const [first, second] = lines;
    if (first?.kind !== "task" || second?.kind !== "fold") throw new Error("形が違う");
    expect(first.task.key).toBe("J06b:50");
    expect(second.fold.tasks).toHaveLength(7);
    expect(second.fold.tasks.every((t) => !t.junction_label.includes("済み"))).toBe(true);
  });

  it("過ぎた商談は「一番近い商談」にしない", () => {
    const past = Array.from({ length: 6 }, (_, i) => apo(i, i === 5 ? "2027-01-08" : "2026-12-28"));
    const [line] = foldTasks(past, TODAY_);
    expect(line?.kind === "fold" && line.fold.nextMeeting).toBe("2027-01-08");
  });
});

describe("arrangeTasks", () => {
  it("期限切れと今日の分を一番上に 1 つにまとめ、残りは工程の順。1 件も落とさない", () => {
    const { tasks } = buildFixtureResponse(TODAY);
    const groups = arrangeTasks(tasks, TODAY);
    expect(groups.map((g) => g.label)).toEqual([
      "期限切れと今日の分",
      "引き継ぎ",
      "継続",
      "再契約",
      "そのほか",
    ]);
    const [now, ...later] = groups;
    expect(now?.tasks.map((t) => bucketOf(t, TODAY))).toEqual([
      ...Array<string>(3).fill("overdue"),
      ...Array<string>(3).fill("today"),
    ]);
    expect(later.every((g) => g.overdue === 0 && g.today === 0)).toBe(true);
    expect(groups.reduce((sum, g) => sum + g.tasks.length, 0)).toBe(tasks.length);
  });
});

describe("行の開き先", () => {
  it("件数だけの行は、担当ごとの行と預かりの行だけ", () => {
    const count = (key: string) => hasMembers(task({ junction: "J04", key, count: 3 }));
    expect([count("J04:owner:101"), count("J03:holding:101:before")]).toEqual([true, true]);
    expect(count("J03c:x")).toBe(false);
    expect(hasMembers(task({ junction: "J04", key: "J04:owner:101", count: null }))).toBe(false);
  });

  const links = (over: Partial<FlowTask>, isAdmin = false) =>
    taskLinks(task({ junction: "J07", ...over }), isAdmin).map((l) => [l.label, l.href]);

  it("同じ画面へは同じ言葉で、戻るための印を付けて開く", () => {
    expect(links({ app_url: "/app/crm?deal=12" })).toEqual([["CRM で開く", "/app/crm?deal=12&back=flow"]]);
    expect(links({ app_url: "/app/crm?pipelines=1&owner=101" })).toEqual([
      ["CRM の架電一覧で開く", "/app/crm?pipelines=1&owner=101&back=flow"],
    ]);
    expect(links({ junction: "J25", app_url: "/app/crm?list=winback" })).toEqual([
      ["再契約の先の一覧を開く", "/app/crm?list=winback&back=flow"],
    ]);
    expect(links({ app_url: "/app/crm?crmMode=applicants&applicant=9" })[0]?.[0]).toBe("CRM の応募で開く");
    expect(links({ app_url: "/app/job-copy?deal=12" })).toEqual([
      ["案件管理で開く", "/app/job-copy?deal=12&back=flow"],
    ]);
  });

  it("「やること」でこの行を開く URL は、この画面の中では出さない", () => {
    expect(links({ junction: "J01", app_url: "/app/flow?task=J01%3Acal%3A2027-01-04" })).toEqual([]);
    expect(links({ app_url: null })).toEqual([]);
  });

  it("配る前のリストは、管理者だけリストの受け取りへ行ける", () => {
    const row = { junction: "J03", app_url: "/app/crm?owner=101" };
    expect(links(row, true)[0]).toEqual(["リストの受け取りを開く", "/app/list-intake?back=flow"]);
    expect(links(row).map(([label]) => label)).toEqual(["CRM の架電一覧で開く"]);
  });

  it("応募の報告の行からは、案件と報告の一覧の両方へ行ける", () => {
    expect(links({ junction: "J21b", app_url: "/app/job-copy?deal=1" }).map(([label]) => label)).toEqual([
      "案件管理で開く",
      "応募の報告の一覧を開く",
    ]);
  });
});

describe("まだ確かめられていないものの種類", () => {
  const kinds = (problems: string[], unread_rules = 0) => unconfirmedKinds({ problems, unread_rules });
  it("見出しごとに 1 つと数え、読めたうえでの注意は数えない", () => {
    expect(kinds([])).toBe(0);
    expect(
      kinds([
        "「甲」: まだ確かめていません（この決まりのやることは出していません）",
        "「甲」: 件数が多く、読み取りの上限で途中までしか数えていません",
        "「乙」: 45 日を過ぎた応募の件数はまだ確かめられていません（やることには出していません）",
        "「丙」: 90 日より前から止まっている取引が全社で 5 件あります（やることには出していません。12/31 07:00時点、目安）",
        "「丙」: 「再契約の先」の一覧と同じ決まりで、架電禁止・担当者ブロック・着信拒否の会社 3 件と、契約が続いている会社 1 件を出していません",
        "「丁」: 前から残っている 7 日を過ぎた応募が 5 件あります（やることには出していません。12/31 07:00時点）",
        "「済み」の印をまだ読めていません（前に済みにした行が出ていることがあります）",
      ]),
    ).toBe(2);
  });
  it("知らない書き方の注意と、注意書きに出ない読めていない決まりも数える", () => {
    expect(kinds(["架空の知らない注意"])).toBe(1);
    expect(kinds([], 3)).toBe(3);
  });
});
