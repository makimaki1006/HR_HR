//! FS 本人のカレンダーの許可。予定を入れるのは [`super::out`] だけ。
//!
//! 応募のカレンダー (ADR-037) の仕組みを、持ち主だけ替えて使う。表 (`applicant_calendar_grants`)・暗号・許可の範囲
//! (`calendar.events`)・Google からの戻り先は同じで、Google の設定は増えない。
//! 許可を押せるのは、練習の画面を開けるオーナー本人の分だけ。ほかの人を FS 役にすると「許可が無い」で止まる

use std::sync::{Arc, OnceLock};

use super::config::PracticeEnv;
use crate::audit::AuditDb;
use crate::crm::applicant_calendar::google::{ApplicantCalendar, CALLBACK};
use crate::crm::applicant_calendar::CalendarConfig;
use crate::crm::email::{EmailConfig, EmailService};

static SERVICE: OnceLock<Option<Arc<ApplicantCalendar>>> = OnceLock::new();

/// プロセスで 1 つ。練習のスイッチが切なら None。設定がそろわなければ None
pub(crate) fn service(env: &PracticeEnv, audit: Option<AuditDb>) -> Option<Arc<ApplicantCalendar>> {
    if !env.on {
        return None;
    }
    let boss = env.boss.as_deref()?.to_ascii_lowercase();
    SERVICE
        .get_or_init(|| {
            let cfg = CalendarConfig {
                enabled: false,
                calendar_id: "primary".into(),
                account: Some(boss),
                ..CalendarConfig::from_env()
            };
            let email = EmailConfig::from_env_with_redirect(cfg.redirect_url.clone(), CALLBACK)
                .map(|c| Arc::new(EmailService::new(c)));
            ApplicantCalendar::from_config(cfg, email, audit)
        })
        .clone()
}

/// Google から戻ってきた手続きが、この許可のものなら返す
pub(crate) fn service_of(state: &str, audit: Option<AuditDb>) -> Option<Arc<ApplicantCalendar>> {
    let svc = service(&PracticeEnv::from_env(), audit)?;
    svc.service().has_transaction(state).then_some(svc)
}
