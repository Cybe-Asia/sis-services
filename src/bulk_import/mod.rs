//! Bulk import of students, guardians, staff and classes from CSV for the tenant's Admin (ADR 0029 Decision 6,
//! ticket T6; contract `docs/BULK_IMPORT.md`). Every row is checked first; a dry run answers the per-row errors,
//! a commit writes through the existing create paths and is recorded with its outcome for the import history.
use crate::academic_staffing::repository::{refuse, unavailable, Failure};
use crate::handlers::auth_helper::AdminActor;
use crate::repositories::{lead_repository::RepositoryError, sis_repository};
use crate::student_biodata::{model::GuardianInput, repository as biodata};
use crate::AppState;
use axum::{
    extract::{rejection::JsonRejection, rejection::QueryRejection, Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use model::{error, Kind, Row, RowError};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

mod csv;
pub mod model;
mod repository;
pub use repository::init;

fn invalid() -> Failure {
    refuse(StatusCode::BAD_REQUEST, "INVALID_INPUT", json!({}))
}

/// The caller (an Owner or school administrator) and the tenant's schools they manage; 404 for anyone else,
/// the same answer as an unknown tenant.
async fn access(state: &AppState, h: &HeaderMap, tenant: &str) -> Result<(AdminActor, String, Vec<String>), Failure> {
    let actor = crate::tenant_registry::staff(state, h).await?;
    if !crate::tenant_registry::model::registry_id(tenant) {
        return Err(invalid());
    }
    let (status, schools) = sis_repository::administered_schools(&state.graph, &actor, tenant)
        .await
        .map_err(unavailable)?
        .filter(|(_, schools)| !schools.is_empty())
        .ok_or_else(repository::not_found)?;
    Ok((actor, status, schools))
}

/// The duplicate key of a row within one file.
fn identity(kind: Kind, row: &Row) -> Option<String> {
    let key = |cols: &[&str]| cols.iter().map(|c| row.get(c).unwrap_or("").to_lowercase()).collect::<Vec<_>>().join("\u{1f}");
    match kind {
        Kind::Classes => Some(key(&["schoolId", "name", "academicYear"])),
        Kind::Students => row.get("nisn").map(str::to_owned),
        Kind::Staff => Some(key(&["email"])),
        Kind::Guardians => None,
    }
}

struct Checked {
    rows: Vec<Row>,
    errors: Vec<RowError>,
    children: BTreeMap<usize, repository::Child>,
}

async fn validate(state: &AppState, kind: Kind, tenant: &str, schools: &[String], text: &str) -> Result<Checked, Failure> {
    let file = |e: RowError| refuse(StatusCode::BAD_REQUEST, "INVALID_CSV", json!({"errors": [e]}));
    let records = csv::parse(text).map_err(|line| file(error(line, None, "UNCLOSED_QUOTE")))?;
    let rows = model::rows(kind, records).map_err(file)?;
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    for row in &rows {
        let found = model::check(kind, row, tenant);
        let clean = found.is_empty();
        errors.extend(found);
        if clean && row.get("schoolId").is_some_and(|s| !schools.iter().any(|mine| mine == s)) {
            errors.push(error(row.line, Some("schoolId"), "SCHOOL_NOT_ALLOWED"));
        }
        if identity(kind, row).is_some_and(|key| !seen.insert(key)) {
            errors.push(error(row.line, None, "DUPLICATE_ROW"));
        }
    }
    let failed: BTreeSet<usize> = errors.iter().map(|e| e.line).collect();
    let pending: Vec<&Row> = rows.iter().filter(|r| !failed.contains(&r.line)).collect();
    let found = repository::references(&state.graph, kind, tenant, &pending).await?;
    errors.extend(found.errors);
    // A Student of a school the caller does not manage is as unknown as one of another tenant.
    let mut children = BTreeMap::new();
    for (i, child) in found.children {
        if schools.contains(&child.school_id) {
            children.insert(pending[i].line, child);
        } else {
            let column = if pending[i].get("studentId").is_some() { "studentId" } else { "studentNisn" };
            errors.push(error(pending[i].line, Some(column), "STUDENT_NOT_FOUND"));
        }
    }
    errors.sort_by_key(|e| e.line);
    Ok(Checked { rows, errors, children })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportBody {
    kind: String,
    dry_run: bool,
    idempotency_key: Option<String>,
    csv: String,
}

async fn post_import(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Json<ImportBody>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    let (actor, status, schools) = access(&state, &h, &tenant).await?;
    let Json(body) = body.map_err(|_| invalid())?;
    let kind = Kind::parse(&body.kind).ok_or_else(invalid)?;
    let key = body.idempotency_key.filter(|k| !k.is_empty());
    if key.as_deref().is_some_and(|k| k.len() > 128 || !crate::school_portal::model::identifier(k)) || (!body.dry_run && key.is_none()) {
        return Err(invalid());
    }
    // A retried commit answers the first one's record: its rows would now fail as duplicates.
    if let (false, Some(k)) = (body.dry_run, key.as_deref()) {
        if let Some(record) = repository::earlier(&state.graph, &tenant, k, &schools).await? {
            return Ok(Json(json!({"data": record, "replayed": true})));
        }
    }
    let checked = validate(&state, kind, &tenant, &schools, &body.csv).await?;
    let total = checked.rows.len();
    if body.dry_run {
        let failed = checked.errors.iter().map(|e| e.line).collect::<BTreeSet<_>>().len();
        return Ok(Json(json!({"data": {"kind": kind.as_str(), "dryRun": true, "total": total, "valid": total - failed, "errors": checked.errors}})));
    }
    if !matches!(status.as_str(), "trial" | "active") {
        return Err(refuse(StatusCode::CONFLICT, "TENANT_NOT_ACTIVE", json!({})));
    }
    // shortcut: staff members are Auth's records (StaffMember, `admin/staff-users`); SIS checks staff files but
    // cannot create them. Commit them here once Auth has a bulk staff route SIS may call.
    if kind == Kind::Staff {
        return Err(refuse(StatusCode::CONFLICT, "STAFF_IMPORT_IN_AUTH", json!({})));
    }
    if !checked.errors.is_empty() {
        return Err(refuse(StatusCode::UNPROCESSABLE_ENTITY, "IMPORT_INVALID", json!({"errors": checked.errors})));
    }
    let touched: BTreeSet<String> = match kind {
        Kind::Guardians => checked.children.values().map(|c| c.school_id.clone()).collect(),
        _ => checked.rows.iter().map(|r| r.text("schoolId").to_owned()).collect(),
    };
    let id = format!("IMP-{}", uuid::Uuid::new_v4());
    let touched: Vec<String> = touched.into_iter().collect();
    let by = (actor.staff.as_str(), actor.subject.as_str());
    let key = key.unwrap_or_default();
    if let Some(earlier) = repository::claim(&state.graph, &tenant, &key, kind, &id, by, &touched).await? {
        return Ok(Json(json!({"data": earlier, "replayed": true})));
    }
    let (created, errors) = commit(&state, &actor, kind, &tenant, &id, &checked).await;
    repository::finish(&state.graph, &id, total, created.len(), &errors).await?;
    let mut record = repository::one(&state.graph, &tenant, &id, None).await?.ok_or_else(|| unavailable(()))?;
    record["createdIds"] = json!(created);
    Ok(Json(json!({"data": record})))
}

fn code(e: RepositoryError) -> &'static str {
    match e {
        RepositoryError::NotFound => "NOT_FOUND",
        RepositoryError::DbError(c) => match c.as_str() {
            "FORBIDDEN" => "FORBIDDEN",
            "INVALID_INPUT" => "INVALID_VALUE",
            "CLASS_NOT_OPEN" => "CLASS_NOT_FOUND",
            "NISN_IN_USE" => "NISN_IN_USE",
            _ => "WRITE_FAILED",
        },
    }
}

/// Writes row by row through the create paths, each in its own transaction with its own authority check;
/// a row that fails there is reported and the rest go on. Answers the created ids by line, and the errors.
async fn commit(state: &AppState, actor: &AdminActor, kind: Kind, tenant: &str, id: &str, c: &Checked) -> (Vec<Value>, Vec<RowError>) {
    let (mut created, mut errors) = (Vec::new(), Vec::new());
    for row in &c.rows {
        let done = match kind {
            Kind::Classes => sis_repository::create_section(&state.graph, actor, &model::section(row, tenant))
                .await
                .map(|s| json!({"line": row.line, "classId": s.sectionId}))
                .map_err(code),
            Kind::Students => student(state, actor, tenant, id, row).await,
            Kind::Guardians => match c.children.get(&row.line) {
                Some(child) => guardian(state, actor, tenant, child, row).await,
                None => Err("STUDENT_NOT_FOUND"),
            },
            Kind::Staff => Err("STAFF_IMPORT_IN_AUTH"),
        };
        match done {
            Ok(v) => created.push(v),
            Err(code) => errors.push(error(row.line, None, code)),
        }
    }
    (created, errors)
}

async fn student(state: &AppState, actor: &AdminActor, tenant: &str, id: &str, row: &Row) -> Result<Value, &'static str> {
    let clean = model::biodata_change(row, vec![]).clean().ok_or("INVALID_VALUE")?;
    let b = &clean.biodata;
    let s = sis_repository::ImportedStudent {
        tenant_id: tenant,
        school_id: row.text("schoolId"),
        class_id: row.text("classId"),
        full_name: row.text("fullName"),
        date_of_birth: row.text("dateOfBirth"),
        gender: b.gender.as_deref(),
        nisn: b.nisn.as_deref(),
        birth_place: b.birth_place.as_deref(),
        import_id: id,
    };
    let (student, enrolled) = sis_repository::import_student(&state.graph, actor, &s).await.map_err(code)?;
    Ok(json!({"line": row.line, "studentId": student, "enrolledStudentId": enrolled}))
}

/// Adds the guardian to the Student's biodata record through its own read and save (same rules, audit and
/// version check as the Admin screen).
async fn guardian(state: &AppState, actor: &AdminActor, tenant: &str, child: &repository::Child, row: &Row) -> Result<Value, &'static str> {
    let scope = crate::student_biodata::model::Scope { tenant_id: tenant.into(), school_id: child.school_id.clone(), student_id: child.student_id.clone() };
    let current = biodata::read_as(&state.graph, &actor.staff, false, &scope).await.map_err(|_| "WRITE_FAILED")?.ok_or("FORBIDDEN")?;
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let mut guardians: Vec<GuardianInput> = current["guardians"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| GuardianInput {
            id: text(&g["id"]),
            full_name: text(&g["fullName"]).unwrap_or_default(),
            relationship: text(&g["relationship"]).unwrap_or_default(),
            phone_primary: text(&g["phonePrimary"]).unwrap_or_default(),
            phone_secondary: text(&g["phoneSecondary"]),
            email: text(&g["email"]),
        })
        .collect();
    guardians.push(model::guardian(row));
    let b = &current["biodata"];
    let change = crate::student_biodata::model::Change {
        tenant_id: scope.tenant_id.clone(),
        school_id: scope.school_id.clone(),
        student_id: scope.student_id.clone(),
        expected_version: current["version"].as_u64().and_then(|v| u32::try_from(v).ok()).ok_or("WRITE_FAILED")?,
        biodata: crate::student_biodata::model::BiodataInput {
            nisn: text(&b["nisn"]),
            birth_place: text(&b["birthPlace"]),
            gender: text(&b["gender"]),
            emergency_contact: text(&b["emergencyContact"]),
        },
        admissions_guardian_relationship: text(&current["admissionsGuardian"]["relationship"]),
        guardians,
    };
    // An older record that breaks today's rules is fixed on the Admin screen first.
    let clean = change.clean().ok_or(if change.guardians.len() > crate::student_biodata::model::MAX_GUARDIANS { "GUARDIAN_LIMIT" } else { "BIODATA_NEEDS_REVIEW" })?;
    match biodata::save_as(&state.graph, &actor.staff, false, &clean, &scope, change.expected_version).await.map_err(|_| "WRITE_FAILED")? {
        biodata::Saved::Version(_) => Ok(json!({"line": row.line, "studentId": scope.student_id})),
        biodata::Saved::Conflict => Err("REVISION_CONFLICT"),
        biodata::Saved::NisnInUse | biodata::Saved::Invalid => Err("BIODATA_NEEDS_REVIEW"),
        biodata::Saved::NotFound => Err("FORBIDDEN"),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageQuery {
    limit: Option<i64>,
    cursor: Option<String>,
}

async fn list_imports(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    q: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Value>, Failure> {
    let (_, _, schools) = access(&state, &h, &tenant).await?;
    let Query(q) = q.map_err(|_| invalid())?;
    let limit = q.limit.unwrap_or(25);
    let cursor = match q.cursor.filter(|c| !c.is_empty()) {
        None => None,
        Some(c) => {
            let (ms, id) = c.split_once('~').ok_or_else(invalid)?;
            Some((ms.parse::<i64>().map_err(|_| invalid())?, id.to_owned()))
        }
    };
    if !(1..=100).contains(&limit) || cursor.as_ref().is_some_and(|(_, id)| !crate::school_portal::model::identifier(id)) {
        return Err(invalid());
    }
    Ok(Json(json!({"data": repository::history(&state.graph, &tenant, &schools, limit, cursor).await?})))
}

async fn get_import(State(state): State<AppState>, h: HeaderMap, Path((tenant, id)): Path<(String, String)>) -> Result<Json<Value>, Failure> {
    let (_, _, schools) = access(&state, &h, &tenant).await?;
    if !crate::school_portal::model::identifier(&id) {
        return Err(invalid());
    }
    let found = repository::one(&state.graph, &tenant, &id, Some(&schools)).await?;
    found
        .map(|v| Json(json!({"data": v})))
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "IMPORT_NOT_FOUND", json!({})))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sis-service/admin/tenants/:tenant_id/imports", get(list_imports).post(post_import))
        .route("/api/v1/sis-service/admin/tenants/:tenant_id/imports/:import_id", get(get_import))
        .layer(axum::extract::DefaultBodyLimit::max(1024 * 1024))
        .layer(axum::middleware::map_response(|mut r: axum::response::Response| async move {
            r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
            r
        }))
}

#[cfg(test)]
mod database_tests;
