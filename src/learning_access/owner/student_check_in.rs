//! Student morning check-in from Learning: the attendance record of the school day in each enrolled section,
//! stamped with the school's clock (its zone, else its tenant region's; WIB for IIEC). A record that already exists (a homeroom roll-call or an earlier
//! check-in) is returned unchanged, so the homeroom teacher stays the authority over the day's attendance.
use super::*;
use chrono::{Datelike, Timelike};

/// shortcut: one school start for every class (shared/student-attendance/v1: 07:30 school time) and five minutes of
/// grace; read it from the class's first meeting of the day once every timetable is published.
const STARTS_AT: (u32, u32) = (7, 30);
const GRACE_MINUTES: u32 = 5;

/// shortcut: self check-in opens 05:00 and closes 15:59 school time on Monday to Friday for every class; read the
/// class's own day from its timetable once every timetable is published.
const OPEN_HOURS: std::ops::RangeInclusive<u32> = 5..=15;

/// A school weekday (Monday to Friday, as the timetable) within the check-in hours.
pub(super) fn open_at(weekday: chrono::Weekday, hour: u32) -> bool {
    weekday.number_from_monday() <= 5 && OPEN_HOURS.contains(&hour)
}

/// `present` up to the start plus grace, `late` after it.
pub(super) fn status_at(hour: u32, minute: u32) -> &'static str {
    if hour * 60 + minute <= STARTS_AT.0 * 60 + STARTS_AT.1 + GRACE_MINUTES {
        "present"
    } else {
        "late"
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckInScope {
    school_id: String,
    tenant_id: String,
}

/// No record on a published holiday of the school or of the class. The calendar keeps the kind only in the
/// entry's compact serde payload.
const NOT_A_HOLIDAY: &str = "WHERE NOT EXISTS { MATCH(h:EducationCalendarEntry {school_id:$school,tenant_id:$tenant,status:'published'}) \
     WHERE h.start_date<=$date AND h.end_date>=$date AND h.payload CONTAINS '\"kind\":\"holiday\"' \
     AND (h.audience='school' OR c.section_id IN coalesce(h.section_ids,[])) }";

/// Creates the day's record in each enrolled section that has no holiday today, or returns the existing one.
fn record_cypher() -> String {
    format!(
        "{STUDENT} WITH DISTINCT p,s,c {NOT_A_HOLIDAY} \
         MERGE(r:AttendanceRecord {{section_id:c.section_id,applicant_student_id:s.studentId,date:$date}}) \
         ON CREATE SET r.record_id='ATT-'+randomUUID(),r.status=$status,r.arrived_at=$arrived, \
         r.recorded_at=datetime(),r.recorded_by=p.id,r.source='student_check_in' \
         MERGE(s)-[:HAS_ATTENDANCE]->(r) \
         RETURN DISTINCT s.studentId AS student,c.section_id AS section,r.status AS status, \
         r.arrived_at AS arrived,coalesce(r.source,'roll_call') AS source ORDER BY section"
    )
}

async fn write(s: &AppState, h: &HeaderMap, q: &CheckInScope) -> Result<Value, Failure> {
    if !valid_id(&q.school_id) || !valid_id(&q.tenant_id) {
        return Err(failure(StatusCode::BAD_REQUEST));
    }
    let scope = Scope {
        school_id: q.school_id.clone(),
        tenant_id: q.tenant_id.clone(),
        class_id: None,
        student_id: None,
        access: None,
    };
    let a = actor(&s.config, h, &scope).await?;
    if a.role != "student" {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    let zone = crate::tenant_registry::region::ZoneOf::School { tenant: &q.tenant_id, school: &q.school_id }
        .read(&s.graph)
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    let now = crate::tenant_registry::region::local_now(zone);
    if !open_at(now.weekday(), now.hour()) {
        return Err(failure(StatusCode::CONFLICT));
    }
    let date = now.date().to_string();
    let arrived = format!("{:02}:{:02}", now.hour(), now.minute());
    let cypher = record_cypher();
    let mut rows = s
        .graph
        .execute(
            query(&cypher)
                .param("principal", a.id.clone())
                .param("school", q.school_id.clone())
                .param("tenant", q.tenant_id.clone())
                .param("date", date.clone())
                .param("status", status_at(now.hour(), now.minute()))
                .param("arrived", arrived),
        )
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    let mut first: Option<(String, String, Option<String>, String)> = None;
    let mut students = BTreeSet::new();
    while let Some(row) = rows
        .next()
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
    {
        let student: String = row
            .get("student")
            .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
        students.insert(student.clone());
        if first.is_none() {
            first = Some((
                student,
                row.get("status")
                    .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?,
                row.get::<String>("arrived").ok().filter(|v| !v.is_empty()),
                row.get("source")
                    .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?,
            ));
        }
    }
    // No active enrolment, or a binding that resolves to more than one Student, never writes for anyone.
    let (Some((student, status, arrived, source)), 1) = (first, students.len()) else {
        return Err(failure(StatusCode::FORBIDDEN));
    };
    Ok(json!({
        "contractVersion": 1,
        "databaseId": identity(&s.graph).await?,
        "actor": {"id": a.id, "role": a.role},
        "schoolId": q.school_id,
        "tenantId": q.tenant_id,
        "studentId": student,
        "date": date,
        "status": status,
        "arrivedAt": arrived,
        "source": source,
        "startsAt": format!("{:02}:{:02}", STARTS_AT.0, STARTS_AT.1),
    }))
}

pub(super) async fn handler(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<CheckInScope>,
) -> Result<Json<Value>, Failure> {
    tokio::time::timeout(std::time::Duration::from_secs(5), write(&s, &h, &q))
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
        .map(|data| Json(json!({ "data": data })))
}

#[cfg(test)]
mod tests {
    use super::{open_at, record_cypher, status_at};
    #[tokio::test]
    #[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
    async fn no_record_on_a_published_holiday_of_the_school_or_the_class() {
        use neo4rs::{query, Graph};
        let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
        let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password")
            .await
            .unwrap();
        g.run(query("MATCH (n) DETACH DELETE n")).await.unwrap();
        g.run(query("CREATE (:User {id:'u1',role:'student'}),(:LearningStudentBinding {user_id:'u1',status:'ACTIVE',school_id:'SCH',tenant_id:'T',student_id:'S1'}), \
            (s:Student {studentId:'S1'})-[:ENROLLED_AS]->(e:EnrolledStudent {status:'active',school_id:'SCH',tenant_id:'T'}), \
            (e)-[:ENROLLED_IN]->(:Section {section_id:'7A',school_id:'SCH',tenant_id:'T',status:'active'}), \
            (:EducationCalendarEntry {school_id:'SCH',tenant_id:'T',status:'published',start_date:'2026-12-24',end_date:'2026-12-26',audience:'sections',section_ids:['7A'],payload:'{\"kind\":\"holiday\"}'}), \
            (:EducationCalendarEntry {school_id:'SCH',tenant_id:'T',status:'published',start_date:'2026-12-01',end_date:'2026-12-31',audience:'school',section_ids:[],payload:'{\"kind\":\"exam_period\"}'}), \
            (:EducationCalendarEntry {school_id:'SCH',tenant_id:'T',status:'draft',start_date:'2026-12-28',end_date:'2026-12-28',audience:'school',section_ids:[],payload:'{\"kind\":\"holiday\"}'}), \
            (:EducationCalendarEntry {school_id:'SCH',tenant_id:'T',status:'published',start_date:'2027-01-01',end_date:'2027-01-01',audience:'school',section_ids:[],payload:'{\"kind\":\"holiday\"}'})")).await.unwrap();
        let rows = |date: &str| {
            let g = g.clone();
            let q = query(&record_cypher())
                .param("principal", "u1")
                .param("school", "SCH")
                .param("tenant", "T")
                .param("date", date)
                .param("status", "present")
                .param("arrived", "07:00");
            async move {
                let mut r = g.execute(q).await.unwrap();
                let mut n = 0;
                while r.next().await.unwrap().is_some() {
                    n += 1;
                }
                n
            }
        };
        // An exam period and a draft holiday are school days; the class holiday and the school holiday are not.
        assert_eq!(rows("2026-12-23").await, 1);
        assert_eq!(rows("2026-12-28").await, 1);
        assert_eq!(rows("2026-12-25").await, 0);
        assert_eq!(rows("2027-01-01").await, 0);
    }
    use chrono::Weekday;
    #[test]
    fn open_on_school_weekdays_from_five_until_four() {
        assert!(open_at(Weekday::Mon, 5));
        assert!(open_at(Weekday::Fri, 15));
        assert!(!open_at(Weekday::Wed, 4));
        assert!(!open_at(Weekday::Wed, 16));
        assert!(!open_at(Weekday::Sat, 7));
        assert!(!open_at(Weekday::Sun, 7));
    }
    #[test]
    fn on_time_until_five_minutes_after_the_start_then_late() {
        assert_eq!(status_at(6, 45), "present");
        assert_eq!(status_at(7, 35), "present");
        assert_eq!(status_at(7, 36), "late");
        assert_eq!(status_at(15, 19), "late");
    }
}
