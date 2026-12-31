// @vitest-environment happy-dom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { CrmModeSwitch } from "../screens/crm/CrmModeSwitch";
import { queueQuery } from "../screens/crm/savedViewsModel";
import { BackToFlow, withBack } from "./backToFlow";

afterEach(() => {
  cleanup();
  window.history.replaceState(null, "", "/");
});

describe("やることへ戻る", () => {
  it("この画面の中の URL にだけ、1 回だけ印を付ける", () => {
    expect(withBack("/app/mtg-reminder")).toBe("/app/mtg-reminder?back=flow");
    expect(withBack("/app/crm?deal=1#x")).toBe("/app/crm?deal=1&back=flow#x");
    expect(withBack(withBack("/app/crm?deal=1"))).toBe("/app/crm?deal=1&back=flow");
    expect(withBack("/app/flow?task=J01")).toBe("/app/flow?task=J01");
    expect(withBack("https://example.test/a")).toBe("https://example.test/a");
  });

  it("「やること」から開いたときだけ出す", () => {
    window.history.replaceState(null, "", "/app/crm?deal=1&back=flow");
    const opened = render(<><BackToFlow /><CrmModeSwitch /></>);
    const links = screen.getAllByRole("link", { name: "← やることへ戻る" });
    expect(links.map((link) => link.getAttribute("href"))).toEqual(["/app/flow?keep=1", "/app/flow?keep=1"]);
    opened.unmount();
    window.history.replaceState(null, "", "/app/crm?deal=1");
    render(<><BackToFlow /><CrmModeSwitch /></>);
    expect(screen.queryByRole("link", { name: /やることへ戻る/ })).toBeNull();
  });

  it("保存するビューの条件には、戻る印を入れない", () => {
    expect(queueQuery("?owner=101&back=flow&stage=a")).toBe("owner=101&stage=a");
  });
});
