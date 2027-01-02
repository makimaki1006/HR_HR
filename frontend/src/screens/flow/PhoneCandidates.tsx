// 番号の候補（A04）。「リストの受け取り」の画面の下に出す。管理者だけ。
// 電話番号が無い会社に、HubSpot の中か会社のサイトにある番号を出どころつきで並べる。
// 使う番号は人が選び、選んだ分だけを CSV にする。HubSpot には書かない。
import { useEffect, useState } from "react";
import { apiGet, apiPost } from "../../api/client";
import type { PhoneCandidatesResponse } from "../../generated/PhoneCandidatesResponse";
import type { PhoneRow } from "../../generated/PhoneRow";
import { formatCount } from "./flowModel";
import { csvFileName, downloadCsv, errorText } from "./listIntakeModel";
import { BRANCH_LABEL, byHand, byHandCsv, chosenCsv, MATCH_LABEL } from "./phoneCandidatesModel";

const ENDPOINT = "/api/admin/flow/phone-candidates";

function CompanyRow({
  row,
  chosen,
  onChoose,
}: {
  row: PhoneRow;
  chosen: number | undefined;
  onChoose: (index: number | undefined) => void;
}) {
  const name = row.company_name === "" ? row.company_id : row.company_name;
  return (
    <tr>
      <td>
        <a href={row.company_url} target="_blank" rel="noreferrer">
          {name}
        </a>
        <br />
        <a href={row.deal_url} target="_blank" rel="noreferrer">
          取引: {row.deal_name}
        </a>
        {row.address !== "" && (
          <>
            <br />
            {row.address}
          </>
        )}
      </td>
      <td>
        {row.candidates.map((c, i) => (
          <p key={c.phone}>
            <label>
              <input
                type="checkbox"
                checked={chosen === i}
                onChange={(e) => {
                  onChoose(e.target.checked ? i : undefined);
                }}
              />{" "}
              <b>{c.phone}</b>
            </label>
            <br />
            会社名: {MATCH_LABEL[c.name]} ／ 所在地: {MATCH_LABEL[c.address]} ／ 拠点: {BRANCH_LABEL[c.branch]}
            <br />
            {c.from}{" "}
            <a href={c.url} target="_blank" rel="noreferrer" aria-label={`${name}の ${c.phone} の出どころ`}>
              開く
            </a>
          </p>
        ))}
        {row.note !== "" && <p className="li-note">{row.note}</p>}
      </td>
    </tr>
  );
}

export function PhoneCandidates({ pollMs = 5000 }: { pollMs?: number }) {
  const [view, setView] = useState<PhoneCandidatesResponse | null>(null);
  const [chosen, setChosen] = useState<ReadonlyMap<string, number>>(new Map());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const reading = view?.status === "reading";

  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<PhoneCandidatesResponse>(ENDPOINT, { signal: ctl.signal }).then((r) => {
      // 開いたときの読み取りが、押したあとに返っても、押した結果を上書きさせない
      if (!ctl.signal.aborted && r.ok) setView((now) => now ?? r.data);
    });
    return () => {
      ctl.abort();
    };
  }, []);

  useEffect(() => {
    if (!reading) return;
    const ctl = new AbortController();
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void apiGet<PhoneCandidatesResponse>(ENDPOINT, { signal: ctl.signal }).then((r) => {
        if (ctl.signal.aborted || !r.ok) return;
        if (r.data.status === "none") setError("途中で止まりました。もう一度探してください。");
        setView(r.data);
      });
    }, pollMs);
    return () => {
      window.clearInterval(timer);
      ctl.abort();
    };
  }, [reading, pollMs]);

  async function start(more: boolean): Promise<void> {
    setBusy(true);
    setError("");
    const r = await apiPost<PhoneCandidatesResponse>(ENDPOINT, { more });
    setBusy(false);
    if (!r.ok) {
      setError(errorText(r.error));
      return;
    }
    if (!more) setChosen(new Map());
    setView(r.data);
  }

  function save(csv: string, name: string): void {
    setError(downloadCsv(csv, csvFileName(new Date(), name)) ? "" : "この画面では保存できませんでした。");
  }

  if (view === null) return null;
  const off = view.switch.mode !== "button";
  const of = (state: PhoneRow["state"]): PhoneRow[] => view.rows.filter((r) => r.state === state);
  const found = of("found");
  const waiting = of("waiting").length;
  const hand = byHand(view.rows).length;

  return (
    <section className="li-screen" aria-label="電話番号が無い会社の、番号の候補">
      <h2>電話番号が無い会社の、番号の候補（試し）</h2>
      <p className="li-note">
        この {view.days} 日に作られた「未済」の取引のうち、取引にも会社にも電話番号が無いものを見ます。HubSpot
        の中（ほかの取引・コンタクト・同じ法人番号の会社）から探し、無い会社は、HubSpot に登録されている会社のサイトを
        3 ページまで読みます。1 回に読むのは 30 社までで、10 分ほどかかります。HubSpot には書きません。
      </p>
      {off ? (
        <p className="li-warning">いまは設定で止まっています（{view.switch.name}）。</p>
      ) : (
        <p>
          <button type="button" disabled={busy || reading} onClick={() => void start(false)}>
            候補を探す
          </button>{" "}
          {waiting > 0 && !reading && (
            <button type="button" className="li-sub" disabled={busy} onClick={() => void start(true)}>
              続きのサイトを読む（残り {formatCount(waiting)} 社）
            </button>
          )}
        </p>
      )}
      {error !== "" && (
        <p className="li-error" role="alert">
          {error}
        </p>
      )}
      {reading && (
        <p className="li-warning" role="status">
          {view.sites_total === 0
            ? "HubSpot を読んでいます。"
            : `会社のサイトを読んでいます（${formatCount(view.sites_done)} / ${formatCount(view.sites_total)} 社）。画面を閉じても続きます。`}
        </p>
      )}
      {view.message !== null && (
        <p className="li-error" role="alert">
          {view.message}
        </p>
      )}
      {view.rows.length > 0 && (
        <>
          <p>
            番号の無い会社 {formatCount(view.rows.length)} 社のうち、候補あり {formatCount(found.length)}{" "}
            社・サイトをまだ読んでいない {formatCount(waiting)} 社・人が調べる {formatCount(hand)} 社です。
          </p>
          <p className="li-note">
            使う番号を、出どころを開いて確かめてから選びます。1 社に 1 つです。「別の拠点の番号」を入れると、会社の番号が違う拠点のものになります。結果は 2 時間で消えます。
          </p>
          <p>
            <button
              type="button"
              disabled={chosen.size === 0}
              onClick={() => {
                save(chosenCsv(view.rows, chosen), "phone-import");
              }}
            >
              選んだ {formatCount(chosen.size)} 社の番号を、取り込み用の CSV にする
            </button>{" "}
            {hand > 0 && (
              <button
                type="button"
                className="li-sub"
                onClick={() => {
                  save(byHandCsv(view.rows), "phone-by-hand");
                }}
              >
                人が調べる会社の一覧を保存する
              </button>
            )}
          </p>
          <details className="li-check">
            <summary>HubSpot への取り込み方</summary>
            <p>
              HubSpot の「インポート」で会社を選び、「会社_レコードID」をレコード ID に、「会社_電話番号」を「電話番号」に合わせます。「参考_」の列は取り込みません。人が調べる一覧も、電話番号を書けば同じ形で取り込めます。
            </p>
          </details>
          <div className="li-table-wrap">
            <table className="li-table">
              <thead>
                <tr>
                  <th>会社</th>
                  <th>番号の候補</th>
                </tr>
              </thead>
              <tbody>
                {[...found, ...view.rows.filter((r) => r.state !== "found")].map((r) => (
                  <CompanyRow
                    key={r.company_id}
                    row={r}
                    chosen={chosen.get(r.company_id)}
                    onChoose={(i) => {
                      const next = new Map(chosen);
                      if (i === undefined) next.delete(r.company_id);
                      else next.set(r.company_id, i);
                      setChosen(next);
                    }}
                  />
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </section>
  );
}
