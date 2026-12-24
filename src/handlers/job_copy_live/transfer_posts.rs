//! 転載案を媒体に入れた記録（ADR-042）。だれが・いつ・どの媒体に・非公開で入れたか・媒体の側の番号。
//! 既存の監査 Turso の `job_copy_transfer_posts` に 1 行ずつ足すだけで、書き換えも消しもしない。
//! 2 人が同時に書いても、案を保存・作り直ししても、前の記録は残る。取り消しも 1 行足して残す。
//! 案の中身・確認の要約値・転載作業へ渡す形には含めない（確認済みの案はそのまま使える）。
use super::*;

/// 媒体に入れた記録 1 つ。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct TransferPost {
    pub id: String,
    pub medium: String,
    /// true = 入れた、false = 入れ始めた。
    pub posted: bool,
    /// 入れたときに非公開だったか。入れ始めの記録は null。
    pub private: Option<bool>,
    /// 媒体の側の番号か URL。画面に出ない媒体では空。
    pub media_ref: String,
    pub by: String,
    pub at: String,
    pub voided: Option<TransferPostVoid>,
}
/// 記録の取り消し。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct TransferPostVoid {
    pub by: String,
    pub at: String,
}
#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Started,
    Posted,
    Voided,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PostBody {
    /// 画面が決める番号（UUID）。応答が届かず押し直しても、同じ記録を 2 つ作らない。
    pub id: String,
    pub kind: Kind,
    /// 入れたときだけ。非公開で入ったか。
    #[serde(default)]
    pub private: Option<bool>,
    #[serde(default)]
    pub media_ref: String,
    /// 取り消す記録の id。取り消しのときだけ。
    #[serde(default)]
    pub voids: String,
    /// 入れ始めるときに、画面で見た記録の id。
    #[serde(default)]
    pub seen: Vec<String>,
}
#[derive(Default, Deserialize)]
pub(super) struct SeenQuery {
    /// 人が見たと印を付けた記録の id（カンマ区切り）。
    #[serde(default)]
    pub seen: String,
}

/// この求人の記録（全部の媒体、古い順）。
pub(super) async fn load(state: &AppState, id: &str) -> Result<Vec<TransferPost>, ReadError> {
    let found = rows(
        state,
        "SELECT id,medium,kind,visibility,media_ref,voids,by_email,at FROM job_copy_transfer_posts \
         WHERE source_listing_id=?1 ORDER BY at,id"
            .into(),
        vec![id.into()],
    )
    .await?;
    let mut posts = Vec::new();
    let mut voids: HashMap<String, TransferPostVoid> = HashMap::new();
    for row in &found {
        let text = |key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(unavailable)
        };
        let (kind, by, at) = (text("kind")?, text("by_email")?, text("at")?);
        if kind == "voided" {
            voids
                .entry(text("voids")?)
                .or_insert(TransferPostVoid { by, at });
            continue;
        }
        posts.push(TransferPost {
            id: text("id")?,
            medium: text("medium")?,
            posted: kind == "posted",
            private: match text("visibility")?.as_str() {
                "private" => Some(true),
                "public" => Some(false),
                _ => None,
            },
            media_ref: text("media_ref")?,
            by,
            at,
            voided: None,
        });
    }
    for post in &mut posts {
        post.voided = voids.remove(&post.id);
    }
    Ok(posts)
}

/// 二重に入れないために、この人が見ておく記録。取り消していない「入れた」と、ほかの人の「入れ始め」。
fn concerns(post: &TransferPost, medium: &str, actor: &str) -> bool {
    post.medium == medium && post.voided.is_none() && (post.posted || post.by != actor)
}
fn already(posts: Vec<TransferPost>) -> Response {
    (
        StatusCode::CONFLICT,
        json_no_store(json!({"code": "transfer_already_posted", "posts": posts})),
    )
        .into_response()
}
/// まだ見ていない記録があれば、それを添えて断る。
pub(super) async fn notice(
    state: &AppState,
    id: &str,
    medium: &str,
    actor: &str,
    query: &SeenQuery,
) -> Result<Option<Response>, ReadError> {
    let seen: BTreeSet<&str> = query.seen.split(',').collect();
    let posts = load(state, id).await?;
    let unseen = posts
        .iter()
        .any(|p| concerns(p, medium, actor) && !seen.contains(p.id.as_str()));
    Ok(unseen.then(|| already(posts)))
}

/// 電話番号の前に付く言葉。
const PHONE_WORDS: [&str; 7] = [
    "tel",
    "telephone",
    "phone",
    "denwa",
    "keitai",
    "mobile",
    "fax",
];
/// 電話番号のよくある形が入っているか。媒体の番号と見分けられない形（区切りも頭の 0 も無い固定電話など）は通る。
fn looks_like_phone(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    // `tel` などのすぐ後に数字が続く形。`hotel12` のような言葉の終わりは除く。
    let named = PHONE_WORDS.iter().any(|word| {
        lower.match_indices(word).any(|(i, _)| {
            let head = !lower[..i].ends_with(|c: char| c.is_ascii_alphabetic());
            let rest =
                lower[i + word.len()..].trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
            head && rest.starts_with(|c: char| c.is_ascii_digit())
        })
    });
    let is_separator = |c: char| matches!(c, '-' | '_' | '.');
    // URL の英字は、`%2B` のように番号の一部でないことがあるので見分けに使わない。
    let is_url = lower.starts_with("https://");
    let mut at = 0;
    named
        || lower
            .split(|c: char| !c.is_ascii_digit() && !is_separator(c))
            .any(|run| {
                let before = &lower[..at];
                at += run.len() + 1;
                let groups: Vec<&str> = run.split(is_separator).filter(|g| !g.is_empty()).collect();
                let digits = groups.concat();
                let n = digits.len();
                // 英字のすぐ後ろに区切りなしで続く数字は、媒体の番号とみなす（アイデムは英字 2 文字 + 数字 10 桁）。
                if !is_url
                    && run == digits
                    && before.ends_with(|c: char| c.is_ascii_alphabetic())
                    && !PHONE_WORDS.iter().any(|word| before.ends_with(word))
                {
                    return false;
                }
                (digits.starts_with('0') && (10..=11).contains(&n))
                    || (digits.starts_with("81") && (11..=12).contains(&n))
                    // 頭の 0 が無い携帯など（90-1234-5678）。
                    || (n == 10
                        && ["50", "60", "70", "80", "90"].iter().any(|p| digits.starts_with(p)))
                    // 頭の 0 が無い固定電話（3-1234-5678）。区切りがあるときだけ分かる。
                    || ((9..=10).contains(&n) && groups.len() == 3 && groups[2].len() == 4)
            })
}
/// 媒体の側の番号か、https の URL。電話番号とメールアドレスは、よくある形だけを断る（名前は見分けられない）。
pub(super) fn valid_ref(value: &str) -> bool {
    // 半角だけを受け取る。下の見分けは、1 文字 = 1 バイトを前提にしている。
    if !value.is_ascii() || looks_like_phone(value) {
        return false;
    }
    if let Some(rest) = value.strip_prefix("https://") {
        return value.len() <= 300
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_graphic() && b != b'@')
            && !rest.contains("%40");
    }
    value.len() <= 64
        && value.bytes().any(|b| b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// 記録を 1 つ足し、この求人の記録を全部返す。
/// 「入れ始め」は、まだ見ていない記録が無いときだけ足す（足すのと確かめるのを 1 文で行い、同時の 2 人目を断る）。
/// 「入れた」は、もう起きたことなので、ほかの記録があっても必ず残す。
pub(super) async fn add(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path((id, medium)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<PostBody>,
) -> Result<Response, ReadError> {
    let actor = tester_user(&state, &access, &session).await?.to_lowercase();
    valid_id(&id)?;
    known_medium(&medium)?;
    csrf(&headers)?;
    let invalid = || err(StatusCode::BAD_REQUEST, "transfer_post_invalid");
    let post_id = uuid::Uuid::parse_str(&body.id)
        .map_err(|_| invalid())?
        .to_string();
    let media_ref = body.media_ref.trim();
    let posted = body.kind == Kind::Posted;
    if posted != body.private.is_some()
        || (!posted && !media_ref.is_empty())
        || (!media_ref.is_empty() && !valid_ref(media_ref))
        || (body.kind == Kind::Voided) == body.voids.is_empty()
        || body.seen.len() > 200
    {
        return Err(invalid());
    }
    let visibility = match body.private {
        Some(true) => "private",
        Some(false) => "public",
        None => "",
    };
    let at = now();
    let mut params: Vec<String> = [
        post_id.as_str(),
        id.as_str(),
        medium.as_str(),
        visibility,
        media_ref,
        body.voids.as_str(),
        actor.as_str(),
        at.as_str(),
    ]
    .map(str::to_owned)
    .into();
    let (kind, only_if) = match body.kind {
        Kind::Posted => ("posted", "1"),
        Kind::Voided => (
            "voided",
            "EXISTS(SELECT 1 FROM job_copy_transfer_posts t WHERE t.id=?6 AND t.source_listing_id=?2 AND t.medium=?3 AND t.kind<>'voided')",
        ),
        Kind::Started => {
            // 確認済みで、期限も切れていない案だけを入れ始められる。
            confirmed(super::load(&state, &id, &medium).await?)?;
            params.push(json!(body.seen).to_string());
            (
                "started",
                "NOT EXISTS(SELECT 1 FROM job_copy_transfer_posts t WHERE t.source_listing_id=?2 AND t.medium=?3 AND t.kind<>'voided' \
                 AND t.id NOT IN (SELECT value FROM json_each(?9)) \
                 AND NOT EXISTS(SELECT 1 FROM job_copy_transfer_posts v WHERE v.kind='voided' AND v.voids=t.id))",
            )
        }
    };
    rows(
        &state,
        format!(
            "INSERT INTO job_copy_transfer_posts(id,source_listing_id,medium,kind,visibility,media_ref,voids,by_email,at) \
             SELECT ?1,?2,?3,'{kind}',?4,?5,?6,?7,?8 WHERE {only_if} ON CONFLICT(id) DO NOTHING RETURNING id"
        ),
        params,
    )
    .await?;
    // 書けたかは、読み直して確かめる（押し直しで前の記録が残っているときも、書けたとみなす）。
    let posts = load(&state, &id).await?;
    let mine = |p: &&TransferPost| p.id == post_id && p.medium == medium;
    match body.kind {
        Kind::Voided => {
            let done = posts
                .iter()
                .any(|p| p.id == body.voids && p.medium == medium && p.voided.is_some());
            if !done {
                return Err(err(StatusCode::NOT_FOUND, "transfer_post_missing"));
            }
        }
        Kind::Started if !posts.iter().any(|p| mine(&p)) => return Ok(already(posts)),
        _ if !posts.iter().any(|p| mine(&p)) => return Err(unavailable()),
        _ => {}
    }
    Ok(json_no_store(posts))
}
