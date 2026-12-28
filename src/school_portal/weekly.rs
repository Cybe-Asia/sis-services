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
        toString(s.dateOfBirth) AS birth,sec.year_group AS grade,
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
        // Only the coarse band crosses the SIS boundary, never birth date or exact age.
        let band = age_band(
            row.get::<Option<String>>("birth")
                .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
                .as_deref(),
            row.get::<Option<String>>("grade")
                .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
                .as_deref(),
            q.monday + chrono::Duration::days(6),
        );
        data.push(json!({"age_band":band,"class":read("class")?,"student":read("student")?,
        "present":row.get::<i64>("present").map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?,
        "recorded":row.get::<i64>("recorded").map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?,
        "grades":row.get::<Vec<Vec<String>>>("grades").map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?}));
    }
    Ok(Json(json!({"data":data})))
}

#[derive(serde::Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AgeBand {
    Primary,
    EarlyTeen,
    OlderTeen,
}

// Resolve the stage on the last day of the reporting week so a later
// retry (including one after a birthday) makes the same choice.
fn age_band(birth: Option<&str>, grade: Option<&str>, end: NaiveDate) -> Option<AgeBand> {
    let age = birth
        .and_then(|text| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
        .and_then(|date| end.years_since(date));
    match age {
        Some(5..=11) => Some(AgeBand::Primary),
        Some(12..=14) => Some(AgeBand::EarlyTeen),
        Some(15..=19) => Some(AgeBand::OlderTeen),
        _ => {
            let year = grade?.trim().to_ascii_lowercase();
            let number = year
                .strip_prefix("year")
                .or_else(|| year.strip_prefix("grade"))
                .unwrap_or(&year);
            match number.trim().parse::<u8>().ok()? {
                1..=6 => Some(AgeBand::Primary),
                7..=9 => Some(AgeBand::EarlyTeen),
                10..=12 => Some(AgeBand::OlderTeen),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_age_band_uses_closed_week_and_never_returns_birth_or_exact_age() {
        use AgeBand::*;
        let end = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        for (birth, grade, expected) in [
            (Some("2011-12-21"), Some("year10"), Some(EarlyTeen)),
            (Some("2011-12-20"), None, Some(OlderTeen)),
            (Some("2015-12-20"), None, Some(Primary)),
            (Some("invalid"), Some("year9"), Some(EarlyTeen)),
            (None, Some("Grade 10"), Some(OlderTeen)),
            (None, Some("year12A"), None),
            (Some("2030-01-01"), None, None),
            (None, None, None),
        ] {
            assert_eq!(age_band(birth, grade, end), expected);
        }
        assert_eq!(json!(EarlyTeen), "early_teen");
    }
}
