use crate::school_portal::model::identifier;
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Meeting {
    pub id: String,
    pub school_id: String,
    pub tenant_id: String,
    pub class_id: String,
    pub teacher_id: String,
    pub course_id: String,
    pub subject: String,
    pub title: String,
    pub starts_at: u64,
    pub ends_at: u64,
    pub academic_year: String,
    pub room_id: String,
    /// Optional material link: the published course chapter (and lesson) taught in this meeting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lesson_id: Option<String>,
}
impl Meeting {
    pub fn valid(&self) -> bool {
        [
            &self.id,
            &self.school_id,
            &self.tenant_id,
            &self.class_id,
            &self.teacher_id,
            &self.course_id,
            &self.subject,
            &self.room_id,
        ]
        .iter()
        .all(|s| identifier(s))
            && self.chapter_id.as_deref().is_none_or(identifier)
            && self.lesson_id.as_deref().is_none_or(identifier)
            && (self.lesson_id.is_none() || self.chapter_id.is_some())
            && !self.academic_year.trim().is_empty()
            && self.academic_year.len() <= 32
            && !self.academic_year.chars().any(char::is_control)
            && !self.academic_year.contains('|')
            && !self.title.trim().is_empty()
            && self.title.len() <= 200
            && self.starts_at > 0
            && self.starts_at < self.ends_at
            && self.ends_at <= 4_102_444_800_000
            && self.ends_at - self.starts_at <= 12 * 3_600_000
    }
    /// The first and last school dates the meeting touches, in the school's zone.
    pub fn dates(&self, zone: crate::tenant_registry::region::Zone) -> Option<(NaiveDate, NaiveDate)> {
        let local = |ms: u64| {
            chrono::DateTime::from_timestamp_millis(i64::try_from(ms).ok()?).map(|t| t.with_timezone(&zone).date_naive())
        };
        Some((local(self.starts_at)?, local(self.ends_at.checked_sub(1)?)?))
    }
    pub fn time_issues(&self, now: u64, zone: crate::tenant_registry::region::Zone) -> Vec<&'static str> {
        let mut issues = vec![];
        if self.starts_at <= now {
            issues.push("PAST_MEETING");
        }
        match self.dates(zone) {
            Some((start, end)) => {
                if start != end {
                    issues.push("CROSSES_SCHOOL_DAY");
                }
                if start.weekday().number_from_monday() > 5
                    || end.weekday().number_from_monday() > 5
                {
                    issues.push("NON_SCHOOL_DAY");
                }
            }
            None => issues.push("INVALID_TIME"),
        }
        issues
    }
    /// A class started on the spot (an open house, a replacement class) may fall on a weekend
    /// or a school holiday, or run past midnight, and the Teacher who starts it has decided to be in this class now:
    /// their own other meeting and the room inherited from the timetable do not block it (a live
    /// class is online). The class itself still cannot have two meetings at once. In exchange the
    /// meeting has to start within minutes and stay short, so the waiver cannot be used to plan
    /// lessons outside the school calendar.
    pub fn ad_hoc_issues(&self, issues: Vec<&'static str>, now: u64) -> Vec<&'static str> {
        let mut issues: Vec<_> = issues
            .into_iter()
            .filter(|code| {
                !matches!(
                    *code,
                    "NON_SCHOOL_DAY"
                        | "SCHOOL_HOLIDAY"
                        | "CROSSES_SCHOOL_DAY"
                        | "TEACHER_CONFLICT"
                        | "ROOM_CONFLICT"
                )
            })
            .collect();
        if self.starts_at > now.saturating_add(15 * 60_000)
            || self.ends_at.saturating_sub(self.starts_at) > 3 * 3_600_000
        {
            issues.push("AD_HOC_WINDOW");
        }
        issues.sort_unstable();
        issues.dedup();
        issues
    }
    pub fn key(&self) -> String {
        format!(
            "{}:{}{}:{}{}:{}{}:{}",
            self.school_id.len(),
            self.school_id,
            self.tenant_id.len(),
            self.tenant_id,
            self.class_id.len(),
            self.class_id,
            self.id.len(),
            self.id
        )
    }
    pub fn school_key(&self) -> String {
        format!("{}|{}", self.tenant_id, self.school_id)
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    SaveDraft,
    Validate,
    Publish,
    Archive,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    pub meeting: Meeting,
    pub expected_version: u32,
    pub expected_published_version: u32,
    pub action: Action,
    pub operation_id: String,
    /// The meeting is a class started now; see `Meeting::ad_hoc_issues`. Omitted when false so
    /// the stored request of an ordinary change, which operation replays compare, is unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ad_hoc: bool,
}
impl Change {
    pub fn valid(&self) -> bool {
        self.meeting.valid()
            && self.expected_version < i32::MAX as u32
            && self.expected_published_version < i32::MAX as u32
            && uuid::Uuid::parse_str(&self.operation_id)
                .is_ok_and(|id| id.hyphenated().to_string() == self.operation_id)
            && (self.action == Action::SaveDraft || self.expected_version > 0)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scope {
    pub school_id: String,
    pub tenant_id: String,
    pub class_id: String,
}
impl Scope {
    pub fn valid(&self) -> bool {
        [&self.school_id, &self.tenant_id, &self.class_id]
            .iter()
            .all(|s| identifier(s))
    }
}
#[cfg(test)]
mod tests;
