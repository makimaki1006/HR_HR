// 「やること」（/app/flow）から開いた画面に出す、戻る道。
// リンクに ?back=flow を付けて渡し、行った先はその印があるときだけ「やることへ戻る」を出す
// （ナビから開いたときには出さない）。戻ると、開く前の絞り込みと行の場所に戻る。

const KEY = "back";
const VALUE = "flow";

/** この画面の中の URL に「やることから開いた」印を付ける。外の URL・「やること」自身には付けない。 */
export function withBack(url: string): string {
  if (!url.startsWith("/app/") || /^\/app\/flow(?:[?#]|$)/.test(url) || cameFromFlow(url)) return url;
  const [path = "", hash] = url.split("#");
  const next = `${path}${path.includes("?") ? "&" : "?"}${KEY}=${VALUE}`;
  return hash === undefined ? next : `${next}#${hash}`;
}

/** 「やること」から開いた画面か（URL の検索部分で見る）。 */
export function cameFromFlow(search: string): boolean {
  const at = search.indexOf("?");
  return new URLSearchParams(at < 0 ? search : search.slice(at)).get(KEY) === VALUE;
}

/** 戻り先。開く前の絞り込みに戻す印つき。 */
export const FLOW_BACK_URL = "/app/flow?keep=1";

export function BackToFlow({ className }: { className?: string }) {
  if (!cameFromFlow(window.location.search)) return null;
  return (
    <a className={className} href={FLOW_BACK_URL}>
      ← やることへ戻る
    </a>
  );
}
