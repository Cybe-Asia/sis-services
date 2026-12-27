//! Minimal internal feed for a closed school week. No names, contacts or free text.
use super::*;
use chrono::{Datelike, NaiveDate, Weekday};
use neo4rs::query;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Range {
    school: String,
    tenant: String,
    monday: NaiveDate,
    start: i64,
    end: i64,
}

pub(super) async fn facts(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Range>,
) -> Result<Json<Value>, Failure> {
    let (token, scopes) = crate::config::kibo_roster();
    auth::internal_token(token.as_deref(), &h)?;
    let scope = format!("{}/{}", q.tenant, q.school);
    if q.tenant.contains('/')
        || q.school.contains('/')
        || scopes.split(',').all(|v| v.trim() != scope)
    {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    let now = chrono::Utc::now().timestamp_millis();
    if q.monday.weekday() != Weekday::Mon
        || q.end > now
        || q.end < now - 8 * 86400000
        || q.start.abs_diff(
            q.monday
                .and_hms_opt(0, 0, 0)
                .ok_or_else(|| failure(StatusCode::BAD_REQUEST))?
                .and_utc()
                .timestamp_millis(),
        ) > 14 * 3600000
        || !(167 * 3600000..=169 * 3600000).contains(&q.end.saturating_sub(q.start))
    {
        return Err(failure(StatusCode::BAD_REQUEST));
    }
    let unavailable = |_| failure(StatusCode::SERVICE_UNAVAILABLE);
    let mut rows=s.graph.execute(query(&format!("MATCH (sec:Section {{status:'active',school_id:$school,tenant_id:$tenant}})
        {} WITH DISTINCT sec,s
        OPTIONAL MATCH (a:AttendanceRecord {{section_id:sec.section_id,applicant_student_id:s.studentId}})
        WHERE a.date >= $monday AND a.date < $next
        WITH sec,s,collect(DISTINCT a) AS records
        OPTIONAL MATCH (s)-[:HAS_GRADE]->(g:GradeEntry {{section_id:sec.section_id,applicant_student_id:s.studentId}})
        WHERE g.recorded_at.epochMillis >= $start AND g.recorded_at.epochMillis < $end AND g.max_score>0 AND g.score>=0 AND g.score<=g.max_score
        RETURN sec.section_id AS class,s.studentId AS student,
        size([r IN records WHERE r.status IN ['present','late']]) AS present,size(records) AS recorded,
        collect(CASE WHEN g IS NULL THEN null ELSE [g.subject,toString(toInteger(round(100.0*g.score/g.max_score)))] END) AS grades
        ORDER BY class,student LIMIT 10001",repository::ENROLLED))
        .param("school",q.school).param("tenant",q.tenant).param("start",q.start).param("end",q.end)
        .param("monday",q.monday.to_string()).param("next",(q.monday+chrono::Duration::days(7)).to_string()))
        .await.map_err(unavailable)?;
    let mut data = Vec::new();
    while let Some(row) = rows.next().await.map_err(unavailable)? {
        if data.len() >= 10000 {
            return Err(failure(StatusCode::SERVICE_UNAVAILABLE));
        }
        let read = |name| {
            row.get::<String>(name)
                .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))
        };
        data.push(json!({"class":read("class")?,"student":read("student")?,
        "present":row.get::<i64>("present").map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?,
        "recorded":row.get::<i64>("recorded").map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?,
        "grades":row.get::<Vec<Vec<String>>>("grades").map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?}));
    }
    Ok(Json(json!({"data":data})))
}
