//! The permanent enrolment a Student gets in a class: ids, student number, `EnrolledStudent` shape, the class link,
//! the enrolment-history year and the `SISEnrollmentAudit` row. The admission handover and bulk import both enrol
//! through this, so neither can drift from the other.
use neo4rs::Query;

/// Cypher for inside a write where `s` (Student) and `sec` (the class) are bound; binds `e` (the enrolment) and
/// `audit`, so the caller can add its own fields with `SET`. Needs `$subject` and `$actor` (the staff credential)
/// and the parameters of [`parameters`]. `history` names the enrolment-history source, `kind` the audit kind.
pub(crate) fn create(history: &str, kind: &str) -> String {
    debug_assert!(kind.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
    format!(
        "CREATE(e:EnrolledStudent {{student_id:$permanent,student_number:$number,applicant_student_id:s.studentId, \
           school_id:sec.school_id,tenant_id:sec.tenant_id,year_group:$year,status:'active',enrolment_date:toString(date()), \
           entry_year:$entry,graduation_year:$graduation,created_at:datetime(),updated_at:datetime(),version:1}}) \
         CREATE(s)-[:ENROLLED_AS]->(e) \
         CREATE(e)-[:ENROLLED_IN {{assigned_at:datetime()}}]->(sec) \
         {} \
         CREATE(audit:SISEnrollmentAudit {{id:$audit,kind:'{kind}',actor_user_id:$subject,staff_member_id:$actor, \
           student_id:s.studentId,enrolled_student_id:$permanent,school_id:sec.school_id,tenant_id:sec.tenant_id, \
           section_id:sec.section_id,version:1,created_at:datetime()}})",
        crate::enrolment_history::record(history)
    )
}

/// New ids for one enrolment in `school` (`STU-<uuid>`, a school-year number, an audit id) and the entry and
/// graduation years of that year group. Answers the query and the permanent id.
pub(crate) fn parameters(q: Query, school: &str, year_group: &str, academic_year: &str) -> (Query, String) {
    let permanent = format!("STU-{}", uuid::Uuid::new_v4());
    let number = format!(
        "{}{}-{}",
        school.trim_start_matches("SCH-"),
        chrono::Utc::now().format("%Y"),
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    // A year group or academic year it cannot read leaves both empty (null).
    let years = super::school_years::school_years(school, year_group, academic_year);
    let q = q
        .param("permanent", permanent.clone())
        .param("number", number)
        .param("year", year_group)
        .param("entry", years.map(|y| y.0))
        .param("graduation", years.map(|y| y.1))
        .param("audit", format!("SISAUD-{}", uuid::Uuid::new_v4()));
    (q, permanent)
}
