//! AirWork の空欄に入れる候補を、元の求人の文から作る。根拠の文は、元の求人に書いてあるものだけを使う。
//! 書かれていないこと（保険の有無・出向など）は候補にしない。
use super::airwork::*;
use super::candidate::{postcode, Basis, Hint, Hints, Same, ADDRESS};
use super::{number, plain, Made, Source, GENDER};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// 案件名の言葉と、AirWork の職種（ID, 言葉, 弱いか）。上から順に見て、最初に当たったものを候補にする。
/// 弱いものは、職種の一覧に近いものが 2 つ以上ある・仕事の中身で変わる言葉。
const TITLES: &[(&str, &str, bool)] = &[
    ("0629b", "特種車両.*整備|フォークリフト.*整備", true),
    ("8ba5b", "フォークリフト.*営業", true),
    ("b8363", "クレーンゲーム|パチンコ店|アミューズメント", true),
    ("62939", "農業機械.*(?:整備|修理|点検)", true),
    ("e1ff7", "提案スタッフ", true),
    ("d6d23", "航空機.*整備", false),
    ("b5010", "(?:介護|福祉|デイ|施設).*送迎|送迎.*(?:介護|福祉|デイ|施設)", false),
    ("0629b", "(?:タクシー|ハイヤー|バス|トラック).*(?:整備|車検)", true),
    ("fb48e", "タクシー|ハイヤー", false),
    ("ef58f", "バス.*(?:ドライバー|運転[手士])", false),
    ("ffb1f", "役員.*(?:ドライバー|運転手)", false),
    ("0d65d", "ローリー", false),
    ("0d65d", "燃料.*(?:ドライバ|運転|配送)", true),
    ("5a276", "物流事務|物流.*事務|購買事務|配車事務", false),
    ("4e1cd", "配車|運行管理|運行.*管理", false),
    ("0fd64", "コールセンター.*(?:管理|リーダー|SV)", false),
    ("68be2", "インバウンド|コールセンター", false),
    ("eff29", "引越.*ドライバー", false),
    ("51dd8", "(?:ダンプ|ミキサー|コンクリート|生コン|リサイクル|回収|レッカー|回送|ごみ|ゴミ|廃棄物|トレーラー|コンテナ|送迎|収集).*(?:ドライバ|運転|配送)", true),
    ("928b9", "(?:長距離|中距離|幹線).*(?:ドライバ|運転|配送|輸送)", false),
    ("16865", "フォークリフト|リーチリフト|立ちフォーク|フォーク作業", false),
    ("0629b", "(?:自動車|車両|大型車).*(?:整備|メンテナンス)|整備士|車検", false),
    ("0629b", "整備スタッフ|タイヤ.*(?:組|交換)", true),
    ("eff29", "大型.*(?:ドライバ|運転|配送)", true),
    ("eff29", "(?:配送|配達|宅配|集配|集荷|ルート|トラック|輸送|運搬|トン|[0-9]t).*(?:ドライバ|運転手)|ドライバ.*(?:配送|配達|宅配|集配|集荷|輸送|運搬)|配送(?:員|スタッフ|職)|集荷", false),
    // 何を運ぶのかが分からない運転の仕事（ロードサービス・先導車など）は「その他」にして見てもらう。
    ("51dd8", "ドライバ|運転手", true),
    ("93924", "社内SE|情シス|情報シス", false),
    ("0d39d", "学童|児童クラブ", false),
    ("42110", "保育士", false),
    ("dc637", "看護助手", false),
    ("dea9a", "看護師", false),
    ("62677", "ケアマネ", false),
    ("b8448", "ヘルパー", false),
    ("73479", "介護", true),
    ("10c66", "薬剤師", false),
    ("61fe1", "栄養士", false),
    ("4e9a0", "(?:小学校|中学校|学校).*(?:給食|調理)", false),
    ("8d473", "調理|給食|厨房|キッチン", false),
    ("eb101", "(?:橋梁|土木).*CAD", false),
    ("859b4", "(?:板金|機械|金型|部品).*CAD", false),
    ("de7d6", "(?:内装|建築|店舗|住宅|商業施設|施工図).*(?:CAD|施工図)|CAD.*(?:内装|建築|店舗|住宅)", false),
    ("c7c0c", "土木.*積算", false),
    ("23659", "積算", true),
    ("78765", "土木.*(?:施工管理|現場監督|施工監理)", false),
    ("5d330", "プラント.*(?:施工管理|現場監督)", false),
    ("947d2", "電気.*(?:施工管理|現場監督)", false),
    ("0f9dc", "(?:空調|給排水|設備工事|管工事).*(?:施工管理|現場監督)", true),
    ("56aed", "(?:建築|建物|内装|住宅|戸建|店舗|ホテル|マンション|ビル).*(?:施工管理|現場監督|施工監理)|(?:施工管理|現場監督).*(?:建築|内装|住宅|戸建|店舗|商業施設)", false),
    ("56aed", "施工管理|現場監督|施工監理", true),
    ("93744", "内装設計|空間.*設計|内装.*設計", false),
    ("14122", "電気設備.*設計", false),
    ("5d7c9", "設備.*設計", true),
    ("329b0", "金型.*設計", false),
    ("37697", "機構設計|機械設計|機械.*設計", true),
    ("e9279", "回路設計|FPGA|基板設計", false),
    ("5ada2", "電気設計|電子.*設計", true),
    ("b0829", "建築.*設計", true),
    ("0a800", "組込|組み込みエンジニア", false),
    ("aead1", "(?:食品|飲料|菓子|スイーツ|食肉).*品質管理", false),
    ("37aff", "(?:食品|飲料|菓子|スイーツ|食肉).*品質保証", false),
    ("e32ea", "(?:医薬|製薬).*(?:品質管理|製品検査)", false),
    ("aead4", "化粧品.*品質管理", false),
    ("0c5c4", "自動車.*品質管理", false),
    ("b7084", "(?:金属|鉄|アルミ|鋼).*品質管理", false),
    ("75622", "(?:化学|プラスチック|樹脂|ゴム).*品質管理", false),
    ("4ca1c", "品質管理|製品検査|検査スタッフ", true),
    ("9f080", "品質保証", true),
    ("41b68", "営業事務", false),
    ("4e64b", "生産管理事務|製造管理事務", true),
    ("85c7f", "貿易事務|輸出事務|輸入事務|輸出入", false),
    ("757e1", "経理", false),
    ("6b745", "総務", false),
    ("1d7c0", "人事事務|労務事務", false),
    ("e7323", "生産管理", false),
    // 「製造管理」は、管理職のことも、機械の操作のこともある。
    ("e7323", "製造管理", true),
    ("75623", "(?:工場|現場).*事務", true),
    ("a271f", "受付", true),
    ("ed6ec", "(?:調剤|薬局).*事務", false),
    ("4e64b", "配送.*事務|建築.*事務|オフィスワーク", true),
    ("4e64b", "事務|データ入力", false),
    ("705a4", "(?:倉庫|在庫|入出荷|物流センター).*管理", false),
    ("8eded", "倉庫|ピッキング|入出荷|出荷|仕分|荷受|物流センター", false),
    ("dcacb", "警備|交通誘導", false),
    ("5aed9", "(?:食品|飲料|菓子|食材).*営業", false),
    ("b140f", "(?:鉄鋼|鋼材|金属|鉄線|鉄).*営業", false),
    ("af63e", "(?:建築|建材|建設|内装|シャッター).*営業", false),
    ("8ba5b", "(?:自動車|トラック|フォークリフト|カー).*営業", true),
    ("86052", "(?:機械|電気|電子|電機).*営業", false),
    ("c2452", "(?:化学|樹脂|プラスチック).*営業", false),
    ("fa76e", "不動産.*営業", true),
    ("e1ff7", "営業(?:職|スタッフ|担当|$|[/|（(。])|ルート営業|法人営業|提案営業", true),
    ("aba56", "マンション.*(?:管理員|管理人)", false),
    ("72034", "(?:ビル|施設|マンション|集合住宅|浄化槽|消防).*(?:点検|保全|メンテナンス|修繕|管理)", true),
    ("4bc7c", "フィールドエンジニア|サービスエンジニア", true),
    ("62939", "設備.*(?:保全|メンテナンス|点検|修理)|保全スタッフ|機械.*(?:点検|メンテナンス|保全)", false),
    ("b1855", "清掃.*メンテナンス", true),
    ("62939", "メンテナンス|点検", true),
    ("ec171", "(?:容器|紙パック|包装資材|パッケージ|段ボール|梱包材).*(?:製造|加工|オペレーター|工場)", true),
    ("ec037", "(?:食品|飲料|菓子|パン|惣菜|食肉|肉|水産|魚|野菜|うどん|麺|もずく|キムチ|スイーツ|ハム|ハンバーグ|弁当|天ぷら|乳製品|お茶|豆腐|冷凍).*(?:製造|加工|オペレーター|工場|ライン|盛付|袋詰)", false),
    ("f2099", "化粧品.*(?:製造|加工|オペレーター|工場|ライン)", false),
    ("36166", "(?:医薬品|製薬).*(?:製造|加工|オペレーター|工場|ライン)", false),
    ("0bd9b", "革.*(?:製造|職人)", true),
    ("577cc", "(?:縫製|繊維|アパレル|衣料).*(?:製造|加工|オペレーター|工場)|縫製", false),
    ("65dfd", "(?:化学|プラスチック|プラ製品|樹脂|ゴム|発泡|フィルム|ウレタン|塗料).*(?:製造|加工|成形|オペレーター|工場|ライン)", false),
    ("ad296", "(?:木材|建材|建築資材|コンクリート|サッシ|建具|住宅).*(?:製造|加工|オペレーター|工場|ライン)", false),
    ("c0366", "(?:金属|鉄鋼|製鉄|鋼材|アルミ|ステンレス|鋳造|鋳物|メッキ|鉄筋|銅).*(?:製造|加工|プレス|オペレーター|工場|ライン|溶接)", false),
    ("3ed24", "(?:自動車|車両|バイク|トラック|HONDA|ホンダ|トヨタ).*(?:製造|組立|加工|取付|ライン|オペレーター|溶接)", false),
    ("2e6ab", "半導体.*(?:製造|加工|オペレーター|装置)", false),
    ("6adfb", "(?:電子|電気|電機|基板|配線|家電).*(?:製造|組立|加工|オペレーター)", false),
    ("db602", "(?:機械|精密|工具|金型|部品).*(?:製造|組立|加工|オペレーター|組付)|(?:製造|組立|加工).*機械|マシンオペレーター|マシニング|旋盤", true),
    ("c0366", "溶接|板金|プレス", true),
    ("ec171", "製造|組立|加工|オペレーター|ライン作業|軽作業.*工場|工場.*(?:作業|スタッフ)", true),
    ("750ad", "鳶|とび|大工|左官|電気工事|配管(?:工|作業|スタッフ)|内装工|解体|重機|クレーン|土工|足場|舗装|防水|設置工事|高所作業|型枠|鉄筋工|造園", false),
    ("750ad", "塗装", true),
    ("8eded", "軽作業|梱包|検品", true),
    ("b1855", "清掃", false),
    ("e67ec", "携帯", false),
    ("89eaa", "接客", true),
    ("28ac8", "レジ|販売", true),
    ("d8b51", "ショップスタッフ", true),
    ("37cf6", "飼育|養豚|養鶏|農場", false),
    ("cf004", "農作業|農業", false),
    ("80266", "森林|林業", false),
];

/// 案件名には業界の言葉（倉庫・食品など）だけで決まるものがある。仕事内容に、その職種の役割の言葉があるかを見る。
/// （職種の ID, 仕事内容にあるはずの言葉）。ここに無い職種は、案件名の言葉がそのまま役割の名前。
const ROLE_IN_JOB: &[(&str, &str)] = &[
    ("8eded", "ピッキング|仕分|入出?庫|出庫|入荷|入出荷|出荷|荷受|棚入|棚卸|梱包|荷物の(?:移動|保管)|積み?込|荷?積み|[下降]ろし|検品|在庫|荷役"),
    ("705a4", "在庫|入出?庫|出庫|入荷|入出荷|出荷|棚卸"),
    ("16865", "リフト"),
    ("eff29 928b9 51dd8", "配送|配達|宅配|輸送|運搬|運送|搬送|集荷|納品|届け|運ぶ"),
    ("0d65d", "ローリー|燃料|石油|ガソリン|軽油|灯油|重油|液体"),
    ("4e1cd", "配車|運行管理|点呼|運行"),
    ("5a276", "事務|伝票|入力|手配|発注|書類"),
    ("4e64b 41b68", "事務|伝票|入力|電話|書類|請求|来客|見積|受発?注"),
    ("0629b d6d23", "整備|点検|修理|車検|交換"),
    ("62939", "点検|保全|修理|メンテナンス|整備|修繕|保守|交換"),
    ("8d473 4e9a0", "調理|盛り?付|仕込|食材|料理|給食"),
    ("dcacb", "警備|誘導|巡回|監視"),
    ("b1855", "清掃|掃除|ベッドメイク"),
    ("68be2 0fd64", "電話|受電|問い?合わせ|コール|応対"),
    ("e7323", "生産管理|生産計画|工程|進捗|納期|スケジュール"),
    ("aead1 37aff e32ea aead4 0c5c4 b7084 75622", "品質|検査|測定|分析"),
    ("78765 5d330 947d2 56aed", "施工管理|現場管理|現場監督|工程|安全管理|管理業務"),
    ("750ad", "工事|施工|設置|解体|据え?付|取り?付|配管|舗装|防水|足場|組み?立|重機|クレーン|造園|剪定|芝生|樹木|植栽"),
    ("ec037 f2099 36166 577cc 65dfd ad296 c0366 3ed24 2e6ab 6adfb", "製造|加工|組み?立|成形|溶接|プレス|縫製|裁断|ライン|機械(?:の)?操作|オペレーター|盛り?付|袋詰|箱詰|カット|鋳造|研磨|切削|削り"),
];
/// 業界の名前が入る職種で、仕事内容にもあるはずの、扱う物の言葉。「食品メーカーへの物流の提案」のように、
/// 相手先や勤め先を言っているだけの所（「食品メーカー」など）は数えない。
const GOODS_IN_JOB: &[(&str, &str)] = &[
    ("5aed9", "食品|飲料|菓子|食材|食肉|[青水]果|野菜|米|酒|商品"),
    ("b140f", "鉄|鋼|金属|ステンレス|アルミ|線材"),
    ("af63e", "建築|建材|建設|内装|シャッター|資材|住宅|工事|リフォーム"),
    ("86052", "機械|機器|電気|電子|装置|設備|工具|部品"),
    ("c2452", "化学|樹脂|プラスチック|薬品|塗料|素材"),
    ("ec037 aead1 37aff", "食品|飲料|菓子|パン|惣菜|食肉|肉|水産|魚|野菜|麺|うどん|米|卵|弁当|総菜|缶詰|レトルト|冷凍|お茶|豆腐|スイーツ|ハム|食材|キムチ|もずく|調味料"),
    ("f2099 aead4", "化粧品|コスメ|クリーム|化粧"),
    ("36166 e32ea", "薬|製剤"),
    ("577cc", "縫製|生地|布|糸|繊維|衣|服|ミシン"),
    ("65dfd 75622", "化学|プラスチック|樹脂|ゴム|発泡|フィルム|ウレタン|塗料|薬品|原料"),
    ("ad296", "木材|建材|資材|コンクリート|サッシ|建具|住宅|木|窓|ドア"),
    ("c0366 b7084", "金属|鉄|鋼|アルミ|ステンレス|鋳|メッキ|めっき|銅|板金"),
    ("3ed24 0c5c4", "自動車|車|クルマ|バイク|トラック"),
    ("2e6ab", "半導体|ウエハ|ウェハ|チップ"),
    ("6adfb", "電子|電気|電機|基板|配線|家電|ハーネス"),
];

fn from(value: &str, place: &str, text: &str, weak: bool, ask: &str) -> Option<Made> {
    // 根拠の文が無いものは候補にしない。
    if value.is_empty() || text.trim().is_empty() {
        return None;
    }
    Some(Made::candidate(
        value,
        Basis {
            origin: format!("元の求人の{place}"),
            text: short(text),
            weak,
            ask: ask.into(),
        },
    ))
}
/// 求人の条件が書かれている文の行。
fn lines(s: &Source) -> Vec<String> {
    s.units()
        .into_iter()
        .flat_map(|(_, text)| {
            text.lines()
                .map(|l| l.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|l| !l.is_empty())
        .collect()
}
/// 根拠の文を画面に出す長さにする。
fn short(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 160 {
        text.chars().take(160).chain(['…']).collect()
    } else {
        text
    }
}

pub(super) fn guess(s: &Source, key: &str) -> Option<Made> {
    match key {
        "occupation_id_1" => occupation(s),
        "working_location_id_jp" => {
            let name = s
                .company()
                .filter(|m| m.reason.is_none() && !m.value.is_empty())?
                .value;
            from(
                &name,
                "会社名",
                &name,
                true,
                "勤務地が会社とは別の場所（営業所・お客様の工場など）なら、その名前に直してください。",
            )
        }
        "remote_flg" => remote(s),
        "smoking_section_type" => smoking_place_guess(s),
        "age_limit" | "age_limit_reason" => age(s, key),
        "gender_restrictions" => gender(s),
        "working_style" => style(s),
        "working_hours_display_method"
        | "working_hours_hour"
        | "working_hours_minute"
        | "working_hours_input_type" => hours(s, key),
        "fixed_overtime_type" | "is_pay_overtime" => overtime(s, key),
        "social_insurance_health" => insured(s, "健康保険"),
        "social_insurance_wp" => insured(s, "厚生年金"),
        "social_insurance_ei" => insured(s, "雇用保険"),
        "social_insurance_wc" => insured(s, "労災"),
        "is_probationary_period" | "probationary_time" => trial(s, key),
        _ => None,
    }
}
/// 「制限なし」。元の求人に応募を絞る文が無いことを、そのまま写す設定。
fn no_limit(what: &str) -> Made {
    Made::candidate(
        "01",
        Basis {
            origin: format!("元の求人に、{what}で応募を絞る文は見つかりません"),
            ..Basis::default()
        },
    )
}
static GENDER_WORDS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?:男性|女性|男子|女子)(?:歓迎|優遇|優先|向け|専用|の方)|主婦|主夫|ママ")
        .expect("regex")
});

fn occupation(s: &Source) -> Option<Made> {
    static RULES: LazyLock<Vec<(regex::Regex, &str, bool)>> = LazyLock::new(|| {
        TITLES
            .iter()
            .map(|(id, words, weak)| (regex::Regex::new(words).expect("regex"), *id, *weak))
            .collect()
    });
    let title: String = s.get("案件名").nfkc().collect();
    // 「製造業の社内SE」の「製造業の」のように、勤め先の業種を言っている所は仕事の名前ではない。
    // 「新幹線」「鉄道」は、幹線輸送・鉄鋼の仕事と読み違えるので除く。
    let work = ["製造業の", "倉庫業の", "新幹線", "鉄道"]
        .iter()
        .fold(title, |t, w| t.replace(w, ""));
    let (words, id, weak) = RULES.iter().find(|(words, ..)| words.is_match(&work))?;
    // ほかの職種の決まりにも当たる、または当たった言葉のほかに役割の言葉があれば、弱い候補にする。
    const ROLES: &[&str] = &[
        "営業",
        "整備",
        "事務",
        "工場長",
        "設計",
        "管理",
        "清掃",
        "検品",
        "販売",
        "接客",
        "板金",
        "溶接",
        "架装",
        "塗装",
        "修理",
        "点検",
        "製造",
        "加工",
        "組立",
        "設備",
        "運転",
        "ドライバ",
        "フォーク",
        "荷役",
        "CAD",
        "切削",
        "金型",
        "製作",
        "洗浄",
        "運営",
        "土木",
        "パッケージ",
        "社内IT",
        "幹部",
        "所長",
        "主任",
        "責任者",
        "リーダー",
        "マネージャー",
        "マネジメント",
        "開発職",
        "開発スタッフ",
        "商品開発",
        "研究",
        "技術職",
        "企画",
        "採用事務",
        "採用担当",
        "広報",
        "ルートセールス",
        "法人セールス",
        "セールススタッフ",
        "現場サポート",
        "メンテナンス",
        "保全",
        "保守",
        "エンジニア",
        "デザイ",
        "講師",
        "教育",
        "労務",
        // 「食品メーカーへの営業」のように、相手先の業種を言っている案件名。
        "メーカーへの",
        "向けの",
    ];
    // 「電気設備設計／機械設備設計」のように並べて書いた仕事が、違う職種になるか。
    let first = |part: &str| {
        RULES
            .iter()
            .find(|(w, ..)| w.is_match(part))
            .map(|(_, id, _)| *id)
    };
    let two_jobs = work
        .split(['/', '・', '、', ',', '&', '+', '|', '･'])
        .filter_map(first)
        .any(|other| other != *id);
    // 案件名と合っていても、仕事内容に違う仕事が書いてあれば、弱い候補にする（「倉庫内作業」で部品の溶接など）。
    static OTHER_WORK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"製造(?:業務|作業)?(?:全般)?を(?:お任せ|担当|お願い|サポート)|製造(?:業務|サポートスタッフ)|(?:を|の)製造する工場で|製造会社の構内",
            r"|組み?立て?|溶接|金型|運行管理|秘書|労務|ヘルプデスク|購買|発注処理|図面作成|物流(?:サービス|コスト)|袋詰め|スタッフの管理|チルド食品を",
            r"|オペレーター業務|経理担当として|機械を(?:用い|使っ|使用し)た.{0,6}加工",
        ))
        .expect("regex")
    });
    // 製造・加工の職種では、組立・溶接・袋詰めなどは仕事の一部。
    let making = ["製造", "加工", "整備", "調理", "フォーク"]
        .iter()
        .any(|w| words.as_str().contains(w));
    let job: String = s.get("仕事内容").nfkc().collect();
    let other_work = OTHER_WORK.find_iter(&job).any(|m| {
        let m = m.as_str();
        let part = ["組", "溶接", "袋詰め", "製造", "機械を", "オペレーター"]
            .iter()
            .any(|w| m.starts_with(w))
            || m.contains("製造する");
        !(making && part) && !work.contains(m) && !words.as_str().contains(m)
    });
    // 「配送」でも、廃棄物の回収・ダンプ・現金輸送・長距離が中心の求人は、別の職種が合うことがある。
    static OTHER_HAUL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"廃棄物|スクラップ|ダンプ|現金輸送|観光バス|ローリー|から全国|への長距離|長距離(?:メイン|中心|の配送)|[・~〜]長距離(?:配送)?[(をの]",
        )
        .expect("regex")
    });
    let other_work = other_work || *id == "eff29" && OTHER_HAUL.is_match(&job);
    // 相手先・勤め先を言っている所を除いた仕事内容に、その職種の役割と扱う物の言葉があるか。
    static EMPLOYER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"[\p{Han}\p{Katakana}ー]+(?:メーカー|会社|業界|商社)").expect("regex")
    });
    static IN_JOB: LazyLock<Vec<(&str, regex::Regex)>> = LazyLock::new(|| {
        ROLE_IN_JOB
            .iter()
            .chain(GOODS_IN_JOB)
            .map(|(ids, words)| (*ids, regex::Regex::new(words).expect("regex")))
            .collect()
    });
    let own_job = EMPLOYER.replace_all(&job, "");
    let unseen = IN_JOB
        .iter()
        .filter(|(ids, _)| ids.contains(*id))
        .any(|(_, w)| !w.is_match(&own_job));
    let weak = *weak
        || two_jobs
        || unseen
        // 物流の営業は、案件名の「食品」などが売る物でなく、運ぶ物・相手先のことが多い。
        || work.contains("物流") && words.as_str().contains("営業")
        || other_work
        || RULES
            .iter()
            // バス・タクシーなどの運転手は、運転手全般の決まりにも当たるだけなので弱くしない。
            .filter(|(w, ..)| {
                !(w.as_str().contains("ドライバ") && words.as_str().contains("ドライバ"))
            })
            .any(|(w, other, soft)| !soft && other != id && w.is_match(&work))
        || ROLES
            .iter()
            .any(|w| work.contains(w) && !words.as_str().contains(w));
    from(
        id,
        "案件名",
        s.get("案件名"),
        weak,
        if unseen {
            "案件名の言葉だけで選んだ職種です。仕事内容に同じ仕事の言葉が見つかりません。仕事の中身と合うかを確かめてください。"
        } else if weak {
            "近い職種がほかにもあります。仕事の中身と合うかを確かめてください。"
        } else {
            ""
        },
    )
}

fn remote(s: &Source) -> Option<Made> {
    if s.place().is_empty() {
        return None;
    }
    let lines: Vec<String> = lines(s)
        .into_iter()
        .filter(|l| {
            ["リモート", "在宅", "テレワーク"]
                .iter()
                .any(|w| l.contains(w))
        })
        .map(|l| l.trim().to_owned())
        .collect();
    let full = lines.iter().any(|l| {
        ["フルリモート", "完全在宅", "完全リモート", "フル在宅"]
            .iter()
            .any(|w| l.contains(w))
    });
    (!full).then_some(())?;
    from(
        "0",
        "文",
        &lines.join("／"),
        true,
        "勤務地の住所があるので「勤務地の指定をする」にしています。出社しない仕事なら選び直してください。",
    )
}

/// 喫煙所。喫煙所のある場所が文から読めるときだけ。「屋内禁煙」だけでは、屋外の喫煙所の有無が分からない。
fn smoking_place_guess(s: &Source) -> Option<Made> {
    let text = s.smoking_text();
    // 「禁煙・分煙」は、どちらかを示さない書き方。
    let words = plain(&text)
        .replace("禁煙分煙", "")
        .replace("禁煙/分煙", "");
    let has = |w: &[&str]| w.iter().any(|w| words.contains(w));
    if has(&[
        "喫煙所なし",
        "喫煙所はなし",
        "喫煙所無",
        "喫煙所はありません",
        "喫煙所はございません",
    ]) {
        return from(
            "01",
            "受動喫煙対策",
            &text,
            true,
            "敷地の中のどこでも吸えないかを確かめてください。",
        );
    }
    let outdoor =
        has(&["屋外", "屋上", "建物外", "外に喫煙", "ベランダ"]) && has(&["喫煙", "分煙"]);
    let indoor = has(&[
        "喫煙専用室",
        "喫煙室",
        "屋内に喫煙",
        "屋内喫煙",
        "喫煙ブース",
        "分煙",
    ]);
    // 「屋内原則禁煙」は区分の名前で、喫煙室の有無は分からない。これだけでは候補にしない。
    let principle = has(&["屋内原則禁煙"]);
    let site = has(&[
        "敷地内禁煙",
        "敷地内全面禁煙",
        "敷地内完全禁煙",
        "敷地内は禁煙",
    ]);
    if outdoor && !has(&["屋外禁煙", "屋外も禁煙"]) {
        let ask = if indoor || principle {
            "屋内にも喫煙所があれば「屋内」に直してください。"
        } else {
            "喫煙所が屋外だけかを確かめてください。"
        };
        return from("02", "受動喫煙対策", &text, true, ask);
    }
    let spot = has(&["喫煙所", "喫煙場所", "喫煙スペース", "喫煙可"]);
    if site {
        // 「敷地内禁煙」なのに喫煙所や「屋内原則禁煙」とも書いてあれば、食い違うので人が決める。
        return (!indoor && !spot && !principle)
            .then(|| {
                from(
                    "01",
                    "受動喫煙対策",
                    &text,
                    true,
                    "敷地の中に喫煙所が無いかを確かめてください。",
                )
            })
            .flatten();
    }
    if indoor {
        return from(
            "03",
            "受動喫煙対策",
            &text,
            true,
            "喫煙できる場所が屋内かを確かめてください。",
        );
    }
    None
}

/// 年齢で応募を絞ると読める行。給与例の「30歳」・手当の「18歳未満の子」・定年の年齢だけの行は入れない。
pub(super) fn age_lines(s: &Source) -> Vec<String> {
    static AGE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[0-9〇]+\s*[歳才代]|年齢制限").expect("regex"));
    const ASIDE: &[&str] = &[
        "年収",
        "月収",
        "給与例",
        "モデル",
        "入社",
        "手当",
        "扶養",
        "お子",
        "子ども",
        "子供",
        "平均年齢",
        "活躍",
        "在籍",
        "社宅",
        "社員寮",
        "独身寮",
        "人間ドック",
        "健康診断",
        "円",
        "割",
    ];
    let has = |l: &str, words: &[&str]| words.iter().any(|w| l.contains(w));
    let mut seen = std::collections::BTreeSet::new();
    lines(s)
        .iter()
        .map(String::as_str)
        .filter(|line| {
            let l: String = line.nfkc().collect();
            let because = has(&l, &["ため", "号", "基準法", "法令", "規定", "例外"]);
            AGE.is_match(&l)
                && has(
                    &l,
                    &[
                        "以下",
                        "以上",
                        "未満",
                        "まで",
                        "限定",
                        "くらい",
                        "ぐらい",
                        "~",
                        "〜",
                    ],
                )
                && (because || !has(&l, ASIDE))
                && (!has(&l, &["定年", "再雇用", "継続雇用", "勤務延長", "嘱託"])
                    || because && l.contains("以下"))
        })
        .filter(|l| seen.insert(plain(l)))
        .map(|l| l.chars().take(120).collect())
        .collect()
}
/// 年齢の制限。絞る文が無ければ「なし」。法令で認められる理由が書いてあるときだけ「あり」と、その文。
fn age(s: &Source, key: &str) -> Option<Made> {
    const REASONS: &[&str] = &[
        "定年",
        "深夜",
        "労働基準法",
        "労基法",
        "例外事由",
        "キャリア形成",
        "危険",
        "警備業法",
        "法令",
        "省令",
    ];
    match age_lines(s).as_slice() {
        [] => {
            if key != "age_limit" {
                return None;
            }
            // 応募資格に年齢の行があれば、絞る文でないかを読んでもらう。
            let near: Vec<&str> = s
                .get("応募資格")
                .lines()
                .map(str::trim)
                .filter(|l| {
                    ["歳", "才以", "定年", "年齢"].iter().any(|w| l.contains(w))
                        && !l.contains("不問")
                })
                .collect();
            if near.is_empty() {
                Some(no_limit("年齢"))
            } else {
                from("01", "応募資格", &near.join("／"), true, "応募を年齢で絞る文でなければ、このままでかまいません。")
            }
        }
        [one] if REASONS.iter().any(|w| one.contains(w)) => from(
            if key == "age_limit" { "02" } else { one },
            "文",
            one,
            true,
            "年齢で絞れるのは、法令の例外に当たるときだけです。理由が合っているかを確かめてください。",
        ),
        _ => None,
    }
}
/// 性別に触れている、応募を絞るか呼びかける行。
pub(super) fn gender_line(s: &Source) -> Option<String> {
    gender_lines(s).0
}
/// 性別で絞ると読める行と、「主婦（夫）」のように男女の両方を並べた行。
fn gender_lines(s: &Source) -> (Option<String>, Option<String>) {
    static BOTH: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"主婦\s*[(（]\s*主?夫\s*[)）]|主婦\s*[・/／、]\s*主?夫|主夫\s*[・/／、]\s*主婦",
        )
        .expect("regex")
    });
    // 設備の説明（「女性専用の更衣室」など）は、応募を絞る文ではない。
    static ROOMS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?:男性|女性)専用の?(?:休憩|更衣|ロッカー|トイレ|シャワー|浴|お風呂|仮眠|設備)",
        )
        .expect("regex")
    });
    let all = lines(s);
    let cut = |l: &String| l.chars().take(80).collect::<String>();
    let limits = all.iter().find(|l| {
        let l = BOTH.replace_all(l, "");
        let l = ROOMS.replace_all(&l, "");
        GENDER.is_match(&l) || GENDER_WORDS.is_match(&l)
    });
    (
        limits.map(cut),
        all.iter().find(|l| BOTH.is_match(l)).map(cut),
    )
}
fn gender(s: &Source) -> Option<Made> {
    match gender_lines(s) {
        (Some(_), _) => None,
        (None, None) => Some(no_limit("性別")),
        (None, Some(both)) => from(
            "01",
            "文",
            // メリットは長い列挙なので、当たった言葉だけを見せる。
            both.split(',').find(|w| w.contains('夫')).unwrap_or(&both),
            true,
            "男女の両方を並べた書き方です。性別で絞っていなければ、このままでかまいません。",
        ),
    }
}

/// 「8:00〜17:00」の時間帯（始まり, 終わり。分。日をまたぐときは 24 時間を足す）と、書いてある行。
fn bands(text: &str) -> Vec<(i64, i64, String)> {
    static BAND: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(\d{1,2})[:時](\d{2})?分?\s*(?:から|[~\-ー―–])\s*(翌)?(?:朝|日)?\s*(\d{1,2})[:時](\d{2})?分?",
        )
        .expect("regex")
    });
    let mut out: Vec<(i64, i64, String)> = Vec::new();
    for line in text.lines() {
        let l: String = line.nfkc().collect::<String>().replace(['〜', '～'], "~");
        for c in BAND.captures_iter(&l) {
            let n = |i: usize| c.get(i).map_or(Some(0), |m| m.as_str().parse::<i64>().ok());
            let (Some(h), Some(m), Some(eh), Some(em)) = (n(1), n(2), n(4), n(5)) else {
                continue;
            };
            let (a, mut b) = (h * 60 + m, eh * 60 + em);
            if b <= a || c.get(3).is_some() && b < 24 * 60 && b <= a {
                b += 24 * 60;
            }
            if !out.iter().any(|(x, y, _)| (*x, *y) == (a, b)) {
                out.push((a, b, line.trim().to_owned()));
            }
        }
    }
    out
}
/// 時間帯が人・日・仕事で変わる、または 1 日の一部だと読める言葉。
const VARIES: &[&str] = &[
    "シフト",
    "交替",
    "交代",
    "フレックス",
    "コアタイム",
    "変形",
    "裁量",
    "うち",
    "の間",
    "選べ",
    "応相談",
    "相談",
    "いずれか",
    "異な",
    "よる",
    "より",
    "よって",
    "例",
    "以上",
    "日勤",
    "夜勤",
    "早番",
    "遅番",
    "土曜",
    "変動",
    "または",
    "みなし",
    "短時間",
    "直行",
    "目安",
    "頃",
    "ごろ",
];

fn style(s: &Source) -> Option<Made> {
    let time = s.get("勤務時間");
    let merit = s.get("メリット");
    let holidays = s.holidays();
    let all = plain(&format!("{time}\n{merit}\n{holidays}"));
    // 「シフト休」「週休2日（シフト制）」は休みの決め方で、勤務形態ではない。
    static REST_DAY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"シフト休|週休|公休|休日|休暇|休み|日休").expect("regex")
    });
    let rest_day = |l: &str| REST_DAY.is_match(l) && !l.contains("勤務") && bands(l).is_empty();
    let line_of = |word: &str| {
        let holidays = if word == "シフト" { "" } else { &holidays };
        [time, merit, holidays]
            .into_iter()
            .flat_map(|t| t.split(['\n', ',']))
            .find(|l| plain(l).contains(word) && !(word == "シフト" && rest_day(l)))
            .map(|l| l.trim().to_owned())
    };
    let kinds: Vec<(&str, &str)> = [("固定時間", "01"), ("シフト", "02"), ("変形労働", "03")]
        .into_iter()
        .filter(|(w, _)| line_of(w).is_some())
        .collect();
    let other = ["フレックス", "裁量", "みなし労働", "交替", "交代"]
        .iter()
        .any(|w| all.contains(w));
    // 変形労働時間制は労働時間の決め方、シフト制は割り振り方なので、両方あれば変形労働時間制の求人とみる。
    let kinds = match kinds.last() {
        Some(last @ (_, "03")) => vec![*last],
        _ => kinds,
    };
    match kinds.as_slice() {
        [(word, code)] if !other => {
            let line = line_of(word)?;
            let bands = bands(time);
            // 「固定時間制」と書いてあっても時間帯が 2 つ以上なら、確かめてもらう。
            let ask = if *code == "01" && bands.len() > 1 {
                "勤務時間が 2 通り以上あります。人によって変わるなら「シフト制」に直してください。"
            } else if *code == "03" && (all.contains("シフト") || all.contains("固定時間")) {
                "ほかの勤務形態の言葉もあります。変形労働時間制の求人かを確かめてください。"
            } else {
                "勤務時間の説明と合うかを確かめてください。"
            };
            from(code, "勤務時間・メリット", &line, true, ask)
        }
        [] if !other => match bands(time).as_slice() {
            [(_, _, line)] if !VARIES.iter().any(|w| time.contains(w)) => from(
                "01",
                "勤務時間",
                line,
                true,
                "勤務形態は書かれていません。時間帯が 1 つだけなので「固定時間制」にしています。変形労働時間制やシフト制でないかを確かめてください。",
            ),
            _ => None,
        },
        _ => None,
    }
}

/// 1 日の勤務とみられる長さ（5 時間以上）の時間帯だけ。
fn bands_of_day(line: &str) -> Vec<(i64, i64, String)> {
    let mut all = bands(line);
    all.retain(|(a, b, _)| b - a >= 5 * 60);
    all
}
/// 時間帯から休憩を引いた実働（分）と、根拠の行。時間帯が 2 つ以上でも、実働が同じなら 1 つに決まる。
fn worked(s: &Source) -> Option<(i64, String, bool)> {
    static REST: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"休憩(?:時間)?[:は()]*\s*(?:合計|計|各)?\s*(?:(\d{1,2})時間)?(半)?(?:(\d{1,3})分)?",
        )
        .expect("regex")
    });
    let time = s.get("勤務時間");
    let bands = bands(time);
    let mut rests = Vec::new();
    let mut quote: Vec<String> = Vec::new();
    for line in time.lines() {
        let l: String = line.nfkc().filter(|c| !c.is_whitespace()).collect();
        for c in REST.captures_iter(&l) {
            let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<i64>().ok());
            if n(1).is_none() && n(3).is_none() {
                continue;
            }
            rests.push(
                n(1).unwrap_or(0) * 60
                    + n(3).unwrap_or(0)
                    + if c.get(2).is_some() { 30 } else { 0 },
            );
            quote.push(line.trim().to_owned());
        }
    }
    rests.dedup();
    let [rest] = rests.as_slice() else {
        return None;
    };
    // 時間が人や日で変わる・一部だけの時間は決めない。
    let flexible = [
        "フレックス",
        "コアタイム",
        "裁量",
        "うち",
        "の間",
        "選べ",
        "以上",
        "短時間",
        "実働",
        "変形",
        "小休憩",
    ]
    .iter()
    .any(|w| time.contains(w));
    let mut lengths: Vec<i64> = bands.iter().map(|(a, b, _)| b - a - rest).collect();
    lengths.sort_unstable();
    lengths.dedup();
    let [length] = lengths.as_slice() else {
        return None;
    };
    if flexible || !(60..=12 * 60).contains(length) {
        return None;
    }
    // 仕事内容などに、違う時間帯の勤務時間が書いてあれば、その行も見せて確かめてもらう。
    let others: Vec<String> = s
        .units()
        .iter()
        .flat_map(|(_, text)| text.lines())
        .filter(|l| l.contains("勤務時間") || l.contains("休憩"))
        .flat_map(bands_of_day)
        .filter(|(a, b, _)| !bands.iter().any(|(x, y, _)| (x, y) == (a, b)))
        .map(|(_, _, l)| l)
        .collect();
    let mut lines: Vec<String> = bands
        .iter()
        .map(|(_, _, l)| l.clone())
        .chain(quote)
        .chain(others.iter().cloned())
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    lines.retain(|l| seen.insert(l.clone()));
    // 平均稼働時間（1 は書かなかった求人に付く数字）と違えば、確かめてもらう。
    let average = number(s.get("平均稼働時間")).filter(|n| *n > 1);
    let weak = bands.len() > 1
        || !others.is_empty()
        || average.is_some_and(|n| n * 60 != *length)
        || VARIES.iter().any(|w| time.contains(w));
    Some((*length, lines.join("／"), weak))
}
fn hours(s: &Source, key: &str) -> Option<Made> {
    let (length, lines, weak) = worked(s)?;
    let (h, m) = (length / 60, length % 60);
    match key {
        "working_hours_display_method" => {
            let minutes = if m > 0 {
                format!("{m}分")
            } else {
                String::new()
            };
            from(
                "02",
                "勤務時間",
                &lines,
                weak,
                &format!("時間帯から休憩を引いて、実働 {h}時間{minutes}にしています。"),
            )
        }
        "working_hours_hour" => Some(Made::new(h.to_string())),
        "working_hours_minute" => (m > 0).then(|| Made::new(m.to_string())),
        _ => Some(Made::new("02")),
    }
}

fn overtime(s: &Source, key: &str) -> Option<Made> {
    let paid = |c: &str| number(s.get(c)).is_some_and(|n| n > 0);
    let has = paid("固定残業代") && paid("想定残業時間");
    let note = s.get("給与補足");
    if key == "is_pay_overtime" {
        let line = note.lines().map(str::trim).find(|l| {
            ["超過分", "超えた", "超える", "超過した", "超過時"]
                .iter()
                .any(|w| l.contains(w))
                && l.contains("支給")
                && !["しない", "しません", "なし"].iter().any(|w| l.contains(w))
        })?;
        return has
            .then(|| from("1", "給与補足", line, false, ""))
            .flatten();
    }
    if has {
        // 額は「給与形態と同じ単位」で入れる欄なので、月給の求人だけ。
        return (s.get("給与形態") == "月給")
            .then(|| {
                from(
                    "02",
                    "固定残業代",
                    &s.overtime_text(""),
                    true,
                    "1 か月分の額かと、給与の額に含まれているかを確かめてください。",
                )
            })
            .flatten();
    }
    // 「固定残業代なし」と書いてあるのに、ほかの注記があって決めていないとき。
    static NONE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?:固定残業(?:代|手当)?|みなし残業(?:代)?)(?:は|:|制度)?\s*(?:なし|無し|ありません|ございません)")
            .expect("regex")
    });
    let written = lines(s);
    let mut about = written
        .iter()
        .map(|l| l.nfkc().collect::<String>())
        .filter(|l| {
            ["固定残業", "みなし残業", "定額残業"]
                .iter()
                .any(|w| l.contains(w))
        })
        .filter(|l| !l.ends_with(['0', '】']))
        .peekable();
    let first = about.peek()?.clone();
    about
        .all(|l| NONE.is_match(&l))
        .then(|| {
            from(
                "01",
                "文",
                &first,
                true,
                "ほかの給与の注記と合うかを確かめてください。",
            )
        })
        .flatten()
}

fn insured(s: &Source, name: &'static str) -> Option<Made> {
    let (all, said) = insurance_said(s, name)?;
    from(
        "1",
        "保険の説明",
        &said,
        true,
        if all {
            "条件の付いた注記か、書き方の違う所があります。この求人の人が全員入るかを確かめてください。"
        } else {
            "この求人の人が入るかを確かめてください。"
        },
    )
}

fn trial(s: &Source, key: &str) -> Option<Made> {
    static SPAN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\d+\s*(?:(?:か|ヶ|カ|ヵ|ケ)月|日|週)?(?:間)?\s*(?:[~\-]\s*\d+\s*)?(?:(?:か|ヶ|カ|ヵ|ケ)月|日|週)(?:間)?",
        )
        .expect("regex")
    });
    let note = trial_note(s);
    let text: String = note.nfkc().collect::<String>().replace('〜', "~");
    let named = ["試用", "研修"].iter().any(|w| text.contains(w));
    if !named
        || ["なし", "無し"]
            .iter()
            .any(|w| text.contains(&format!("期間{w}")))
    {
        return None;
    }
    if key == "is_probationary_period" {
        // 「なし」の列と食い違う求人は人が決める。
        return (!["なし", "無", "無し"].contains(&s.get("試用・研修の有無")))
            .then(|| {
                from(
                    "02",
                    "試用・研修の説明",
                    &note,
                    true,
                    "全員に試用・研修があるかを確かめてください。",
                )
            })
            .flatten();
    }
    // 「最大12ヶ月」などは上限で、期間そのものではない。
    if ["最大", "最長", "以内"].iter().any(|w| text.contains(w)) {
        return None;
    }
    let mut spans: Vec<&str> = SPAN.find_iter(&text).map(|m| m.as_str().trim()).collect();
    spans.dedup();
    let [one] = spans.as_slice() else {
        return None;
    };
    from(
        one,
        "試用・研修の説明",
        &note,
        true,
        "期間が合っているかを確かめてください。",
    )
}

/// 前の案から引き継ぐ条件。勤務地で変わるものは住所、雇用形態で変わるものは雇用形態が同じときだけ。
/// 応募の知らせ先・出向は、同じアカウントでも事業所で違うことがある。
pub(super) fn same(key: &str) -> Same {
    Same::Columns(match key {
        "contact_email" | "entry_form_type" => return Same::Office(&[]),
        "job_assignment_system" => return Same::Office(&["雇用形態"]),
        "commuting_allowance_type" | "others_allowance_type" => &["雇用形態", "給与形態"],
        "social_insurance_health"
        | "social_insurance_wp"
        | "social_insurance_ei"
        | "social_insurance_wc"
        | "is_probationary_period"
        | "contract_renewal_period" => &["雇用形態"],
        "probationary_time" | "probationary_salary" => &["雇用形態", "試用・研修の詳細情報"],
        "smoking_section_type" => &[ADDRESS],
        "working_location_id_jp" | "working_location_postcode" | "remote_flg" => &[ADDRESS],
        "working_style" | "working_hours_display_method" => &["雇用形態", "勤務時間", "メリット"],
        "fixed_overtime_type" | "is_pay_overtime" => &["雇用形態", "給与形態", "給与補足"],
        "occupation_id_1" => &["案件名"],
        "age_limit" => &["応募資格"],
        _ => return Same::Never,
    })
}
/// 選んだ値と一緒に引き継ぐ項目。
pub(super) fn follow(key: &str, value: &str) -> Vec<&'static str> {
    if key == "working_hours_display_method" {
        return vec![
            "working_hours_hour",
            "working_hours_minute",
            "working_hours_input_type",
            "total_working_hours_time",
            "total_working_hours_unit",
            "total_working_hours_hour",
            "total_working_hours_minute",
            "lowest_working_days",
            "average_working_days_display_method",
        ];
    }
    WHEN.iter()
        .filter(|(k, codes, _)| *k == key && codes.contains(&value))
        .flat_map(|(_, _, more)| more.iter().copied())
        // 元の求人から写す項目は、前の案の値を使わない。
        .filter(|k| {
            ![
                "salary_supplement",
                "maximum_salary",
                "working_location_id_jp",
                "working_location_postcode",
                "working_location_building_name",
                "contract_renewal_period",
                "probationary_time",
                "probationary_salary",
                "is_pay_overtime",
            ]
            .contains(k)
        })
        .collect()
}

/// 住所の町域の郵便番号。
pub(super) fn postcode_hint(s: &Source) -> Option<Hint> {
    let (value, town) = postcode(&s.prefecture, &s.city, &s.address)?;
    Some(Hint {
        value,
        basis: Basis {
            origin: "日本郵便の郵便番号の一覧（住所の町域）".into(),
            text: format!("{}{}{town}", s.prefecture, s.city),
            ..Basis::default()
        },
        decided: false,
    })
}
/// 同じ顧客のいま掲載中の AirWork の求人（本文）から読める、顧客ごとの決めごと。
/// どの求人でも同じときだけ候補にする。本文の「交通費」「その他手当」は、AirWork の一律の手当の欄の値。
pub(super) fn posted(source: &Source, bodies: &[String]) -> Hints {
    let mut out = Hints::new();
    if bodies.is_empty() {
        return out;
    }
    let read = |label: &str| -> Option<String> {
        let mut values: Vec<&str> = bodies
            .iter()
            .filter_map(|b| b.lines().find_map(|l| l.strip_prefix(label)))
            .map(str::trim)
            .collect();
        let read = values.len();
        values.dedup();
        match values.as_slice() {
            [one] if read == bodies.len() && !one.is_empty() => Some((*one).to_owned()),
            _ => None,
        }
    };
    let mut put = |key: &str, value: &str, text: String, weak: bool, ask: &str| {
        out.insert(
            key.into(),
            Hint {
                value: value.into(),
                basis: Basis {
                    origin: format!(
                        "この顧客の掲載中の AirWork の求人 {}件はどれも",
                        bodies.len()
                    ),
                    text,
                    weak,
                    ask: ask.into(),
                },
                decided: false,
            },
        );
    };
    let body = source.body();
    // 元の求人に「一律」の手当があれば、ほかの求人に合わせない。
    if !body.contains("一律") {
        for (key, label) in [
            ("commuting_allowance_type", "交通費："),
            ("others_allowance_type", "その他手当："),
        ] {
            if read(label).as_deref() == Some("なし") {
                put(key, "01", format!("{label}なし"), false, "");
            }
        }
    }
    if !["固定残業", "みなし残業", "定額残業"]
        .iter()
        .any(|w| body.contains(w))
        && read("固定残業代：").as_deref() == Some("なし")
    {
        put(
            "fixed_overtime_type",
            "01",
            "固定残業代：なし".into(),
            true,
            "この求人にも固定残業代が無いかを確かめてください。元の求人には書かれていません。",
        );
    }
    if !["保険", "社保"].iter().any(|w| body.contains(w)) {
        if let Some(line) = read("社会保険：") {
            for (key, name) in [
                ("social_insurance_health", "健康保険 有"),
                ("social_insurance_wp", "厚生年金保険 有"),
                ("social_insurance_ei", "雇用保険 有"),
                ("social_insurance_wc", "労災保険 有"),
            ] {
                if line.contains(name) {
                    put(
                        key,
                        "1",
                        format!("社会保険：{line}"),
                        true,
                        "この求人の人も入るかを確かめてください。元の求人には書かれていません。",
                    );
                }
            }
        }
    }
    out
}
#[cfg(test)]
pub(super) fn title_codes() -> Vec<&'static str> {
    TITLES.iter().map(|(id, ..)| *id).collect()
}
