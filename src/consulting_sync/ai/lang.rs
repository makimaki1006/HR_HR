//! AI が書いた日本語の文章に、日本語以外が混ざっていないかを調べる (非公開リポジトリの `lang_guard.py` と同じ決まり)。
//!
//! トークの振り返りの `crm::talk_review::lang` とは表が違う (夜の更新の決まりに合わせる)。
//! - 2 文字以下の英字は見ない。許可リストの語は通す。
//! - 元の文章 (`source`) にある字・語は通す (原文の引用・固有名詞を弾かない)。

use serde_json::Value;

/// 英字のままでよい語 (小文字)
const ALLOWED_WORDS: &str = "indeed hubspot zoom airwork airworks google excel line sms crm kpi email mail web pdf csv url \
gmail youtube instagram twitter facebook teams outlook slack cloudsign notion canva wantedly doda \
engage recruit icloud iphone android tiktok yahoo amazon microsoft word note drive meet phone \
toeic jlpt rpa seo sns api spi cpa cpc ctr cvr roi";

/// 簡体字にしかない字
const SIMPLIFIED_ONLY: &str = "这个们为说对时过还吗让给开发见现观关从么样间问题应该别实种经办总须户买无协话语请认识谢订记讨论设计\
达进运动车软单业务员产价优势复习质评钱银长门阳际标线级约热术议导众战听觉读侧乡财场边师压县团园图\
块坏处备夹妇孙宁岁岛币应怀态恼惊愿执护报拟择损换摇敌显晓暂杀杂权极构欢汉汤灭灵爱牺猎玛环琐电畅疗\
监盖盘础积窃红纪纯纲细织终绍经结绕络绝统继绩维综缘编缓罗罢联聪肃脑脏艺节茎莲获蓝虑虽补规览训讯讲\
访许识诉词译试诗诚询详误诸课谁调谈谊谋谨贝负贡责败货购贯贵费贺资赏赖赛赞赠赶趋跃践踪躯轨轮轻载较\
辅辈辉输迁远连迟适选递逻遗邮邻郑释针钉钟钢钥钻铁铃铜链锁锅锋锐错键镇闪闭闲闷闹阅队阴阵阶陆陈险隐\
难雾页顶项顺预领频颗颜额顾风飞饭饮饰馆驱驶驾验骑骗鱼鲜鸟鸡麦齐齿龙龟职续话认气";

/// 語としては中国語にしか使わないもの
const CHINESE_WORDS: [&str; 24] = [
    "似乎",
    "本公司",
    "我们",
    "你们",
    "他们",
    "已经",
    "但是",
    "因为",
    "什么",
    "怎么",
    "然后",
    "而且",
    "并且",
    "如果说",
    "就是说",
    "本次",
    "尚未",
    "傳言",
    "短信",
    "差距",
    "成本",
    "吃力",
    "打分",
    "倾向",
];

const MIN_WORD: usize = 3;

fn hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{A960}'..='\u{A97F}' | '\u{AC00}'..='\u{D7FF}')
}

/// 文章に日本語以外が混ざっていれば、その語か字を返す
pub fn find_foreign(text: &str, source: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let src = source.to_lowercase();
    for ch in text.chars() {
        if (SIMPLIFIED_ONLY.contains(ch) || hangul(ch)) && !src.contains(ch) {
            return Some(ch.to_string());
        }
    }
    for w in CHINESE_WORDS {
        if text.contains(w) && !src.contains(w) {
            return Some(w.to_string());
        }
    }
    let allowed: Vec<&str> = ALLOWED_WORDS.split_whitespace().collect();
    let mut word = String::new();
    let flush = |word: &mut String| -> Option<String> {
        let found = if word.chars().count() >= MIN_WORD {
            let low = word.to_lowercase();
            if allowed.contains(&low.as_str()) || src.contains(&low) {
                None
            } else {
                Some(word.clone())
            }
        } else {
            None
        };
        word.clear();
        found
    };
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            word.push(ch);
        } else if let Some(w) = flush(&mut word) {
            return Some(w);
        }
    }
    flush(&mut word)
}

/// 値の中の文字列を全部調べ、最初に見つかった (キー, 混入) を返す。`_` で始まるキーは見ない
pub fn scan_obj(v: &Value, source: &str) -> Option<(String, String)> {
    fn walk(v: &Value, key: &str, source: &str) -> Option<(String, String)> {
        match v {
            Value::String(s) => find_foreign(s, source).map(|b| (key.to_string(), b)),
            Value::Object(m) => m
                .iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .find_map(|(k, x)| walk(x, k, source)),
            Value::Array(a) => a.iter().find_map(|x| walk(x, key, source)),
            _ => None,
        }
    }
    walk(v, "", source)
}

/// 混ざったときにプロンプトの最後に足す文
pub fn retry_note(bad: &str) -> String {
    format!(
        "\n\n【やり直し】前回の出力に日本語以外（英単語・中国語・韓国語）が混ざっていた（{bad}）。\
文章はすべて日本語だけで書く。固有名詞は文字起こしにある表記のままにし、\
文字起こしにない英単語・中国語を作らない。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 混ざった語と字を見つけ元の文章にあれば通す() {
        assert_eq!(find_foreign("再提出ffieldする", ""), Some("ffield".into()));
        assert_eq!(find_foreign("Indeed と HubSpot", ""), None);
        assert_eq!(find_foreign("顧客侧的窓口", ""), Some("侧".into()));
        assert_eq!(find_foreign("顧客侧的窓口", "侧"), None);
        assert_eq!(find_foreign("本公司の件", ""), Some("本公司".into()));
        assert_eq!(find_foreign("AI と HR", ""), None);
        assert_eq!(find_foreign("Abc", "abc の話"), None);
        let v = serde_json::json!({"_x": "zzzz", "a": [{"p": "日本語"}, {"p": "한국"}]});
        assert_eq!(scan_obj(&v, ""), Some(("p".into(), "한".into())));
    }
}
