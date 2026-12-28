//! Graph reads that check rows against the tenant's data, and the import record (`SisImport`).
use super::model::{error, Kind, Row, RowError};
use crate::academic_staffing::repository::{refuse, unavailable, Failure};
use axum::http::StatusCode;
use neo4rs::{query, Graph, Query};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub async fn init(graph: &Graph) -> Result<(), neo4rs::Error> {
    graph
        .run(query("CREATE CONSTRAINT sis_import_key IF NOT EXISTS FOR (i:SisImport) REQUIRE i.key IS UNIQUE"))
        .await
}

async fn rows(graph: &Graph, q: Query) -> Result<Vec<neo4rs::Row>, Failure> {
    let mut found = graph.execute(q).await.map_err(unavailable)?;
    let mut out = Vec::new();
    while let Some(row) = found.next().await.map_err(unavailable)? {
        out.push(row);
    }
    Ok(out)
}

/// A guardian row's Student: its id and its one active enrolment's school in this tenant.
pub struct Child {
    pub section_id: Option<String>,
    pub remaining: usize,
    pub student_id: String,
    pub school_id: String,
}

/// What the graph says about each row, by index into `rows`.
pub struct Found {
    pub errors: Vec<RowError>,
    /// Guardian rows only.
    pub children: BTreeMap<usize, Child>,
}

/// Checks rows against existing data in `tenant`: classes not yet there, open classes, NISNs not in use,
/// students enrolled in this tenant with room for another guardian.
pub async fn references(graph: &Graph, kind: Kind, tenant: &str, schools: &[String], rows_in: &[&Row]) -> Result<Found, Failure> {
    let col = |c: &str| rows_in.iter().map(|r| r.get(c).unwrap_or("").to_owned()).collect::<Vec<_>>();
    let mut found = Found { errors: Vec::new(), children: BTreeMap::new() };
    if rows_in.is_empty() {
        return Ok(found);
    }
    let q = match kind {
        Kind::Classes => query(
            "UNWIND range(0, size($school)-1) AS i \
             OPTIONAL MATCH (s:Section {school_id:$school[i], tenant_id:$tenant, name:$name[i], academic_year:$year[i]}) \
             RETURN i, count(s) > 0 AS exists",
        )
        .param("school", col("schoolId"))
        .param("name", col("name"))
        .param("year", col("academicYear")),
        Kind::Students => query(
            "UNWIND range(0, size($class)-1) AS i \
             OPTIONAL MATCH (sec:Section {section_id:$class[i], school_id:$school[i], tenant_id:$tenant, status:'active'}) \
             OPTIONAL MATCH (o:Student {nisn:$nisn[i]}) \
             OPTIONAL MATCH (same:Student {dateOfBirth:$birth[i]})-[:ENROLLED_AS]->(:EnrolledStudent {tenant_id:$tenant,school_id:$school[i],status:'active'}) \
             WHERE sec IS NOT NULL AND ($nisn[i]='' OR coalesce(trim(same.nisn),'')='') AND [part IN split(toLower(same.fullName), ' ') WHERE part <> '']=[part IN split(toLower($name[i]), ' ') WHERE part <> ''] \
             RETURN i, count(DISTINCT sec) = 1 AS open, count(DISTINCT o) > 0 AS taken, count(DISTINCT same)>0 AS duplicate",
        )
        .param("class", col("classId"))
        .param("birth", col("dateOfBirth"))
        .param("name", col("fullName"))
        .param("school", col("schoolId"))
        .param("nisn", col("nisn")),
        Kind::Guardians => query(
            "UNWIND range(0, size($id)-1) AS i \
             OPTIONAL MATCH (s:Student) WHERE ($id[i] <> '' AND s.studentId = $id[i]) OR ($nisn[i] <> '' AND s.nisn = $nisn[i]) \
             OPTIONAL MATCH (s)-[:ENROLLED_AS]->(e:EnrolledStudent {status:'active', tenant_id:$tenant}) \
             OPTIONAL MATCH (e)-[:ENROLLED_IN]->(sec:Section {status:'active',tenant_id:$tenant}) WHERE sec.school_id=e.school_id \
             OPTIONAL MATCH (s)-[:HAS_GUARDIAN]->(g:Guardian) \
             RETURN i, collect(DISTINCT s.studentId) AS students, collect(DISTINCT e.school_id) AS schools, \
             collect(DISTINCT sec.section_id) AS sections, count(DISTINCT g) AS guardians, collect(DISTINCT [g.full_name,g.phone_primary]) AS contacts",
        )
        .param("id", col("studentId"))
        .param("nisn", col("studentNisn")),
    }
    .param("tenant", tenant);
    // Guardians of one Student across rows count together against the record's limit.
    let mut contacts = std::collections::BTreeSet::new();
    let mut planned: BTreeMap<String, i64> = BTreeMap::new();
    for row in rows(graph, q).await? {
        let i = row.get::<i64>("i").map_err(unavailable)? as usize;
        let line = rows_in[i].line;
        let flag = |k: &str| row.get::<bool>(k).unwrap_or(false);
        match kind {
            Kind::Classes if flag("exists") => found.errors.push(error(line, Some("name"), "CLASS_EXISTS")),
            Kind::Students => {
                if !flag("open") {
                    found.errors.push(error(line, Some("classId"), "CLASS_NOT_FOUND"));
                }
                if flag("duplicate") {
                    found.errors.push(error(line, None, "DUPLICATE_ROW"));
                }
                if flag("taken") {
                    found.errors.push(error(line, Some("nisn"), "NISN_IN_USE"));
                }
            }
            Kind::Guardians => {
                let students: Vec<String> = row.get("students").unwrap_or_default();
                let enrolled_schools: Vec<String> = row.get("schools").unwrap_or_default();
                let column = if rows_in[i].get("studentId").is_some() { "studentId" } else { "studentNisn" };
                let ([student], [school]) = (students.as_slice(), enrolled_schools.as_slice()) else {
                    found.errors.push(error(line, Some(column), "STUDENT_NOT_FOUND"));
                    continue;
                };
                // Do not expose duplicate or quota errors about a different school.
                if !schools.contains(school) {
                    found.errors.push(error(line, Some(column), "STUDENT_NOT_FOUND"));
                    continue;
                }
                use crate::student_biodata::model::contact_key;
                let prior: Vec<Vec<Option<String>>> = row.get("contacts").map_err(unavailable)?;
                for contact in prior {
                    if let [Some(name), Some(phone)] = contact.as_slice() {
                        contacts.insert((student.clone(), contact_key(name, phone)));
                    }
                }
                let sections: Vec<String> = row.get("sections").map_err(unavailable)?;
                let used: i64 = row.get("guardians").map_err(unavailable)?;
                // Only the already stored contacts occupy slots. Count proposed rows separately below.
                found.children.insert(i, Child {
                    student_id: student.clone(),
                    school_id: school.clone(),
                    remaining: crate::student_biodata::model::MAX_GUARDIANS.saturating_sub(used as usize),
                    section_id: match sections.as_slice() {
                        [one] => Some(one.clone()),
                        _ => None,
                    },
                });
                let key = contact_key(rows_in[i].text("fullName"), rows_in[i].text("phonePrimary"));
                if !contacts.insert((student.clone(), key)) {
                    found.errors.push(error(line, None, "DUPLICATE_ROW"));
                    continue;
                }
                let count = planned.entry(student.clone()).or_insert(used);
                *count += 1;
                if *count > crate::student_biodata::model::MAX_GUARDIANS as i64 {
                    found.errors.push(error(line, None, "GUARDIAN_LIMIT"));
                    continue;
                }
            }
            _ => {}
        }
    }
    Ok(found)
}

/// The import an earlier commit with this key made, if any. A key another administrator used for schools
/// the caller does not cover is refused without showing that import.
pub async fn earlier(graph: &Graph, tenant: &str, key: &str, schools: &[String], kind: Kind, staff: &str, fingerprint: &[u8]) -> Result<Option<Value>, Failure> {
    let q = query("MATCH (i:SisImport {key:$key}) RETURN i.import_id AS id,
        i.actor_staff_member_id=$staff AND i.kind=$kind AND (i.fingerprint IS NULL OR i.fingerprint=$fingerprint) AS same")
        .param("key", format!("{tenant}|{key}")).param("kind", kind.as_str())
        .param("staff", staff).param("fingerprint", fingerprint.to_vec());
    let Some(row) = rows(graph, q).await?.into_iter().next() else { return Ok(None) };
    if !row.get::<bool>("same").unwrap_or(false) {
        return Err(refuse(StatusCode::CONFLICT, "IDEMPOTENCY_KEY_USED", json!({})));
    }
    let id: String = row.get("id").map_err(unavailable)?;
    one(graph, tenant, &id, Some(schools))
        .await?
        .map(Some)
        .ok_or_else(|| refuse(StatusCode::CONFLICT, "IDEMPOTENCY_KEY_USED", json!({})))
}

/// Claims the import key; `Some(record)` when that key already ran (a retried commit), so nothing repeats.
pub async fn claim(graph: &Graph, tenant: &str, key: &str, kind: Kind, id: &str, by: (&str, &str), schools: &[String], fingerprint: &[u8]) -> Result<Option<Value>, Failure> {
    let q = query(
        "MERGE (i:SisImport {key:$key}) \
         ON CREATE SET i.import_id=$id, i.tenant_id=$tenant, i.kind=$kind, i.status='running', i.total=0, i.created=0, \
           i.failed=0, i.errors='[]', i.school_ids=$schools, i.actor_staff_member_id=$staff, i.actor_user_id=$user, \
           i.fingerprint=$fingerprint, i.created_at=datetime(), i.created_ms=datetime().epochMillis \
         RETURN i.import_id = $id AS mine, i.import_id AS id",
    )
    .param("key", format!("{tenant}|{key}"))
    .param("id", id)
    .param("tenant", tenant)
    .param("kind", kind.as_str())
    .param("schools", schools.to_vec())
    .param("staff", by.0)
    .param("user", by.1)
    .param("fingerprint", fingerprint.to_vec());
    let row = rows(graph, q).await?.into_iter().next().ok_or_else(|| unavailable(()))?;
    if row.get::<bool>("mine").map_err(unavailable)? {
        return Ok(None);
    }
    earlier(graph, tenant, key, schools, kind, by.0, fingerprint).await?
        .map(Some).ok_or_else(|| unavailable(()))
}

pub async fn finish(graph: &Graph, id: &str, total: usize, created_rows: &[Value], errors: &[RowError]) -> Result<(), Failure> {
    let failed = errors.iter().map(|e| e.line).collect::<std::collections::BTreeSet<_>>().len();
    let created = created_rows.len();
    let mappings: Vec<_> = created_rows.iter().filter(|r| r["studentId"].is_string() && r["enrolledStudentId"].is_string())
        .map(|r| json!({"line":r["line"],"studentId":r["studentId"]})).collect();
    let status = match (created, failed) {
        (_, 0) => "completed",
        (0, _) => "failed",
        _ => "partial",
    };
    let kept: Vec<&RowError> = errors.iter().take(200).collect();
    let q = query("MATCH (i:SisImport {import_id:$id}) SET i.status=$status, i.total=$total, i.created=$created, i.failed=$failed, i.errors=$errors, i.student_rows=$mappings, i.finished_at=datetime()")
        .param("mappings", serde_json::to_string(&mappings).map_err(unavailable)?)
        .param("id", id)
        .param("status", status)
        .param("total", total as i64)
        .param("created", created as i64)
        .param("failed", failed as i64)
        .param("errors", serde_json::to_string(&kept).map_err(unavailable)?);
    graph.run(q).await.map_err(unavailable)
}

const VIEW: &str = "RETURN i.import_id AS id, i.kind AS kind, i.status AS status, i.total AS total, i.created AS created, \
    i.failed AS failed, i.errors AS errors, i.school_ids AS schools, i.actor_staff_member_id AS staff, \
    toString(i.created_at) AS created_at, toString(i.finished_at) AS finished_at, i.created_ms AS ms";

fn view(row: &neo4rs::Row, with_errors: bool) -> Value {
    let text = |k: &str| row.get::<String>(k).ok();
    let number = |k: &str| row.get::<i64>(k).unwrap_or(0);
    let mut out = json!({
        "importId": text("id"), "kind": text("kind"), "status": text("status"),
        "total": number("total"), "created": number("created"), "failed": number("failed"),
        "schoolIds": row.get::<Vec<String>>("schools").unwrap_or_default(),
        "importedBy": text("staff"), "createdAt": text("created_at"), "finishedAt": text("finished_at"),
    });
    if with_errors {
        if out["kind"] == "students" {
            if let Some(created) = text("student_rows").and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
                out["createdIds"] = created;
            }
        }
        out["errors"] = text("errors").and_then(|e| serde_json::from_str(&e).ok()).unwrap_or(json!([]));
    }
    out
}

/// One import of the tenant; with `schools`, require every affected school to be in scope.
pub async fn one(graph: &Graph, tenant: &str, id: &str, schools: Option<&[String]>) -> Result<Option<Value>, Failure> {
    let q = query(&format!(
        "MATCH (i:SisImport {{import_id:$id, tenant_id:$tenant}}) \
         WHERE $schools IS NULL OR all(s IN i.school_ids WHERE s IN $schools) {VIEW}, i.student_rows AS student_rows"
    ))
    .param("id", id)
    .param("tenant", tenant)
    .param("schools", schools.map(<[String]>::to_vec));
    Ok(rows(graph, q).await?.first().map(|r| view(r, true)))
}

/// The tenant's imports that touched the caller's schools, newest first. Cursor: `<createdMs>~<importId>`.
pub async fn history(graph: &Graph, tenant: &str, schools: &[String], limit: i64, cursor: Option<(i64, String)>) -> Result<Value, Failure> {
    let (ms, after) = cursor.map_or((None, None), |(ms, id)| (Some(ms), Some(id)));
    let q = query(&format!(
        "MATCH (i:SisImport {{tenant_id:$tenant}}) WHERE all(s IN i.school_ids WHERE s IN $schools) \
         AND ($ms IS NULL OR i.created_ms < $ms OR (i.created_ms = $ms AND i.import_id < $after)) \
         WITH i ORDER BY i.created_ms DESC, i.import_id DESC LIMIT $take {VIEW}"
    ))
    .param("tenant", tenant)
    .param("schools", schools.to_vec())
    .param("ms", ms)
    .param("after", after)
    .param("take", limit + 1);
    let found = rows(graph, q).await?;
    let more = found.len() as i64 > limit;
    let page: Vec<&neo4rs::Row> = found.iter().take(limit as usize).collect();
    let next = more
        .then(|| page.last().map(|r| format!("{}~{}", r.get::<i64>("ms").unwrap_or(0), r.get::<String>("id").unwrap_or_default())))
        .flatten();
    Ok(json!({"items": page.iter().map(|r| view(r, false)).collect::<Vec<_>>(), "nextCursor": next}))
}

pub fn not_found() -> Failure {
    refuse(StatusCode::NOT_FOUND, "TENANT_NOT_FOUND", json!({}))
}
