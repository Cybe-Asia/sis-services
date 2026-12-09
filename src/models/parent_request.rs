use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Appointment,
    Leave,
}
impl RequestKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Appointment => "appointment",
            Self::Leave => "leave",
        }
    }
}
pub const PENDING_REVIEW: &str = "pending_review";
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParentRequestInput {
    pub idempotency_key: String,
    pub student_id: String,
    pub kind: RequestKind,
    pub date: String,
    pub time: Option<String>,
    pub teacher_email: Option<String>,
    pub reason: Option<String>,
    pub note: String,
    /// Leave only: the last day away, at most 14 days after `date`. Absent means one day.
    #[serde(default)]
    pub date_to: Option<String>,
    /// Leave only: a doctor's note or other document the parent sent through messaging (its attachment id).
    #[serde(default)]
    pub attachment_id: Option<String>,
}
impl ParentRequestInput {
    /// `today` is the child's school day (WIB for IIEC, Toronto time for Braemar).
    pub fn valid(&self, today: NaiveDate) -> bool {
        let Ok(date) = NaiveDate::parse_from_str(&self.date, "%Y-%m-%d") else {
            return false;
        };
        if uuid::Uuid::parse_str(&self.idempotency_key).is_err()
            || self.student_id.is_empty()
            || self.student_id.len() > 128
            || self.note.len() > 2000
            || date < today
            || date > today + chrono::Duration::days(365)
        {
            return false;
        }
        match self.kind {
            RequestKind::Leave => {
                let to = self
                    .date_to
                    .as_deref()
                    .map(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d"));
                self.teacher_email.is_none()
                    && self.time.is_none()
                    && to.is_none_or(|to| to.is_ok_and(|to| to >= date && to <= date + chrono::Duration::days(13)))
                    && self
                        .attachment_id
                        .as_deref()
                        .is_none_or(|a| uuid::Uuid::parse_str(a).is_ok())
                    && self
                        .reason
                        .as_deref()
                        .is_some_and(|r| ["sick", "other"].contains(&r))
            }
            RequestKind::Appointment => {
                self.date_to.is_none()
                    && self.attachment_id.is_none()
                    && self.reason.is_none()
                    && !self.note.trim().is_empty()
                    && self
                        .teacher_email
                        .as_ref()
                        .is_some_and(|e| e.len() <= 254 && !e.is_empty())
                    && self
                        .time
                        .as_ref()
                        .is_some_and(|t| chrono::NaiveTime::parse_from_str(t, "%H:%M").is_ok())
            }
        }
    }
}
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParentRequest {
    pub id: String,
    /// The id a homeroom teacher reviews it by.
    pub public_id: String,
    pub student_id: String,
    pub kind: String,
    pub date: String,
    pub time: Option<String>,
    pub teacher_email: Option<String>,
    pub reason: Option<String>,
    pub note: String,
    pub status: String,
    pub created_at: String,
    pub review_note: Option<String>,
    pub date_to: Option<String>,
    pub attachment_id: Option<String>,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_future_bounded_reports() {
        let today = NaiveDate::from_ymd_opt(2030, 1, 11).unwrap();
        let mut input = ParentRequestInput {
            idempotency_key: uuid::Uuid::new_v4().to_string(),
            student_id: "owned".into(),
            kind: RequestKind::Leave,
            date: today.to_string(),
            time: None,
            teacher_email: None,
            reason: Some("sick".into()),
            note: "".into(),
            date_to: None,
            attachment_id: None,
        };
        assert!(input.valid(today));
        input.date = "2000-01-01".into();
        assert!(!input.valid(today));
        // 20:00 EST on the 11th is 08:00 WIB on the 12th: leave for the 11th is still today in Toronto.
        let at = 1_894_410_000_000;
        let toronto = crate::tenant_registry::region::local_at(crate::tenant_registry::region::zone("America/Toronto"), at);
        let jakarta = crate::tenant_registry::region::local_at(crate::tenant_registry::region::JAKARTA, at);
        input.date = today.to_string();
        assert!(input.valid(toronto.date()));
        assert!(!input.valid(jakarta.date()));
        input.teacher_email = Some("foreign@example.test".into());
        assert!(!input.valid(today));
    }
}
