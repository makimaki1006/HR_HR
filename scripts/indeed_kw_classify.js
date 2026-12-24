/**
 * 検索語を「探している人の属性」に分ける。indeed_build_insights.js から使う。
 *
 * Indeed が返すのは語とクリック数だけで、属性の情報は無い。ここでの分け方は
 * こちらの判断なので、全ての出し口が同じ判断に乗るよう 1 か所に置く。
 *
 * ■ 8 つの属性は互いに排他ではない
 *   1 つの語が「シニア」と「未経験」の両方に数えられることがある。
 *   割合を足しても 100% にはならない（src/indeed/keywords.rs の説明と同じ）。
 *
 * ■ この版について（2026-12-24）
 *   元のファイルはリポジトリに入っておらず、2026-10 分を作った PC にだけあった。
 *   2026-10 時点の分析層（data/indeed_insights.db.gz の insight_kw_attr_trend）を
 *   正解として、同じ生データから 8 属性 × 1,726 件（職種 × 月）がすべて
 *   ビット単位で一致するきまりを作り直した。
 *   照合した範囲に出てこなかった語は、元のファイルと分け方が違う可能性がある。
 *
 * ■ 比べ方
 *   語をそのまま部分一致で見る。全角・半角はそろえない
 *   （「５０代」は「50代」と同じに扱わない。元の分け方がそうなっていた）。
 */
'use strict';

const RULES = {
  // 働き方の条件（雇用形態・日数・時間帯・給与・待遇）
  condition: /正社員|パート|アルバイト|派遣|契約社員|土日|日祝|短期|単発|在宅|日払|週払|夜勤|日勤|リモート|寮|高収入|高時給|業務委託|時短|早朝|副業|送迎|週[1-4]|社宅|シフト|休み|ダブルワーク|残業/,
  senior: /シニア|シルバー|中高年|[5-9]0代|[5-9][0-9]歳|高齢|定年/,
  homemaker: /主婦|主夫|ママ|扶養|子育て|育児/,
  student: /高校生|大学生|学生|フリーター/,
  foreign: /外国人|外国籍|中国語|ベトナム|インドネシア|特定技能|ビザ/,
  inexperienced: /未経験|初心者|経験不問/,
  language: /英語|英会話|語学/,
  qualified: /一級|二級|免許|資格あり/,
};

const ATTRS = Object.keys(RULES);

/** 語がどの属性に当たるか（当たる属性の名前の配列）。 */
function classify(term) {
  const s = String(term || '');
  return ATTRS.filter((a) => RULES[a].test(s));
}

/**
 * クリックで重み付けした属性ごとの割合（%）。
 *
 * @param {{term: string, clicks: number}[]} terms
 * @returns {null | {total: number} & Record<string, number>}
 *   クリックの合計が 0 なら null（割合を出せない）。
 */
function shares(terms) {
  let total = 0;
  const sum = Object.fromEntries(ATTRS.map((a) => [a, 0]));
  for (const { term, clicks } of terms || []) {
    const c = Number(clicks) || 0;
    total += c;
    if (!c) continue;
    for (const a of classify(term)) sum[a] += c;
  }
  if (!total) return null;
  const out = { total };
  for (const a of ATTRS) out[a] = (sum[a] / total) * 100;
  return out;
}

module.exports = { RULES, ATTRS, classify, shares };
