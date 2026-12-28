//! Private Learning → SIS handoff. A correction carries opaque routing IDs only.
//! Delivery rechecks the live guardian/Student relationship and preferences.
use super::*;
use crate::tenant_registry::region::{local_now, ZoneOf};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
mod outbox;
mod worker;
pub(crate) use worker::start;

const MAX_CORRECTIONS: usize = 500;
const MAX_URL_BYTES: usize = 512;
const EVENT_KIND: &str = "assessment.corrected";
const GRADES: usize = 1;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Batch {
    class_id: String,
    event: String,
    corrections: Vec<Correction>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Correction {
    student_id: String,
    course_id: String,
    assessment_id: String,
    attempt_id: String,
    parent_visible: bool,
}

impl Batch {
    fn valid(&self) -> bool {
        let mut seen = HashSet::new();
        identifier(&self.class_id)
            && self.event.len() == 64
            && self
                .event
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && (1..=MAX_CORRECTIONS).contains(&self.corrections.len())
            && self.corrections.iter().all(|c| {
                [&c.student_id, &c.course_id, &c.assessment_id, &c.attempt_id]
                    .iter()
                    .all(|id| identifier(id))
                    && seen.insert((&c.course_id, &c.assessment_id, &c.attempt_id))
                    && c.path(&self.class_id, false).len() <= MAX_URL_BYTES
                    && (!c.parent_visible || c.path(&self.class_id, true).len() <= MAX_URL_BYTES)
            })
    }
}

impl Correction {
    fn path(&self, class: &str, parent: bool) -> String {
        let Self {
            student_id,
            course_id,
            assessment_id,
            attempt_id,
            ..
        } = self;
        if parent {
            format!("/parent#tab=growth&student_id={student_id}&course={course_id}&assessment={assessment_id}&attempt={attempt_id}")
        } else {
            format!("/quiz?class_id={class}&course={course_id}&assessment={assessment_id}&attempt={attempt_id}")
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Delivery {
    recipient: String,
    target: Correction,
}
impl Delivery {
    fn payload(&self, class: &str, tenant: &str, locale: &str) -> Value {
        let (title, body) = if locale.starts_with("id") {
            (
                "Nilai diperbarui",
                "Guru telah mengoreksi nilai. Ketuk untuk melihat hasilnya.",
            )
        } else {
            (
                "Grade updated",
                "A teacher has corrected a grade. Tap to view the result.",
            )
        };
        json!({"tenantId":tenant,"recipientId":self.recipient,"title":title,"body":body,
        "url":self.target.path(class,self.recipient.starts_with("parent:"))})
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/internal/learning/grade-corrections", post(accept))
        .layer(axum::extract::DefaultBodyLimit::max(384 * 1024))
}

async fn accept(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Scope>,
    j: Result<Json<Batch>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), Failure> {
    let Json(batch) = j.map_err(|_| invalid())?;
    if !q.valid() || !batch.valid() {
        return Err(invalid());
    }
    let (_, role) = crate::learning_access::owner::class_actor(
        &s,
        &h,
        &q.school_id,
        &q.tenant_id,
        &batch.class_id,
    )
    .await?;
    if !matches!(role.as_str(), "teacher" | "owner") {
        return Err(refuse(StatusCode::FORBIDDEN, "FORBIDDEN"));
    }
    let duplicate = queue(&s, &q, batch).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"data":{"duplicate":duplicate}})),
    ))
}

async fn queue(s: &AppState, q: &Scope, batch: Batch) -> Result<bool, Failure> {
    let students: HashSet<_> = batch
        .corrections
        .iter()
        .map(|c| c.student_id.clone())
        .collect();
    let ids: Vec<_> = students.into_iter().collect();
    let outside =
        repository::outside_class(&s.graph, &batch.class_id, &q.school_id, &q.tenant_id, &ids)
            .await
            .map_err(unavailable)?;
    if !outside.is_empty() {
        return Err(refuse(StatusCode::FORBIDDEN, "FORBIDDEN"));
    }
    let zone = ZoneOf::School {
        tenant: &q.tenant_id,
        school: &q.school_id,
    }
    .read(&s.graph)
    .await
    .map_err(unavailable)?;
    let now = local_now(zone);
    let targets = outbox::readers(&s.graph, q, &batch.class_id, &ids)
        .await
        .map_err(unavailable)?;
    let (jobs, skipped) = deliveries(&batch, &targets, quiet(now.hour()))?;
    let key = format!(
        "{}|{}|{EVENT_KIND}|{}|{}",
        q.tenant_id, q.school_id, batch.class_id, batch.event
    );
    let result = outbox::enqueue(
        &s.graph,
        &key,
        q,
        &batch.class_id,
        &now.format("%Y-%m-%d").to_string(),
        jobs,
        skipped,
    )
    .await
    .map_err(unavailable)?;
    match result {
        Claim::Capped => Err(refuse(StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED")),
        Claim::Fresh => Ok(false),
        Claim::Duplicate => Ok(true),
    }
}

fn deliveries(
    batch: &Batch,
    targets: &HashMap<String, Vec<Recipient>>,
    muted: bool,
) -> Result<(Vec<String>, i64), Failure> {
    let mut jobs = Vec::new();
    let mut skipped = 0;
    let mut parent_links = HashSet::new();
    for c in &batch.corrections {
        for recipient in targets.get(&c.student_id).into_iter().flatten() {
            if recipient.id.starts_with("parent:")
                && (!c.parent_visible
                    || !parent_links.insert((
                        &recipient.id,
                        &c.student_id,
                        &c.course_id,
                        &c.assessment_id,
                        &c.attempt_id,
                    )))
            {
                continue;
            }
            if muted || !recipient.notify {
                skipped += 1;
                continue;
            }
            jobs.push(
                serde_json::to_string(&Delivery {
                    recipient: recipient.id.clone(),
                    target: c.clone(),
                })
                .map_err(unavailable)?,
            );
        }
    }
    Ok((jobs, skipped))
}

#[cfg(test)]
mod tests;
