//! Within one tenant the source administrator releases a named student and
//! a different destination administrator reconciles the original number.
//! The only authorization input is the staff principal rechecked by execute.
use super::{admin_boundary, execute, Resource};
use crate::academic_staffing::repository::{refuse, unavailable, Failure};
use crate::repositories::lead_repository::RepositoryError;
use crate::school_portal::model::identifier;
use crate::AppState;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Command {
    Offer {
        tenant_id: String,
        school_id: String,
        section_id: String,
        student_id: String,
        destination_school_id: String,
    },
    Cancel {
        tenant_id: String,
        school_id: String,
        section_id: String,
        transfer_id: String,
    },
    Accept {
        tenant_id: String,
        school_id: String,
        section_id: String,
        transfer_id: String,
        student_number: String,
    },
}

impl Command {
    fn scope(&self) -> (&str, &str, &str) {
        match self {
            Self::Offer {
                tenant_id,
                school_id,
                section_id,
                ..
            }
            | Self::Cancel {
                tenant_id,
                school_id,
                section_id,
                ..
            }
            | Self::Accept {
                tenant_id,
                school_id,
                section_id,
                ..
            } => (tenant_id, school_id, section_id),
        }
    }
    fn statement(&self) -> Option<(&'static str, neo4rs::Query)> {
        let (tenant, school, section) = self.scope();
        if ![tenant, school, section].iter().all(|s| identifier(s)) {
            return None;
        }
        let (action, q) = match self {
            Self::Offer {
                student_id,
                destination_school_id,
                ..
            } if identifier(student_id)
                && identifier(destination_school_id)
                && destination_school_id != school =>
            {
                let body = include_str!("offer.cypher").replace("/*CHILD*/", admin_boundary::CHILD);
                (
                    "transfer.offer",
                    neo4rs::query(&body)
                        .param("student", student_id.clone())
                        .param("destination", destination_school_id.clone())
                        .param("transfer", uuid::Uuid::new_v4().to_string()),
                )
            }
            Self::Cancel { transfer_id, .. } if uuid::Uuid::parse_str(transfer_id).is_ok() => (
                "transfer.cancel",
                neo4rs::query(include_str!("cancel.cypher")).param("transfer", transfer_id.clone()),
            ),
            Self::Accept {
                transfer_id,
                student_number,
                ..
            } if uuid::Uuid::parse_str(transfer_id).is_ok() && identifier(student_number) => {
                let body = include_str!("accept.cypher")
                    .replace(
                        "/*CHILD*/",
                        &admin_boundary::CHILD
                            .replace("sec.", "origin.")
                            .replace("<>sec}", "<>origin}"),
                    )
                    .replace(
                        "/*UNSCOPED*/",
                        crate::tenancy::unscoped_in!("source", "origin.tenant_id"),
                    )
                    .replace("/*PERIOD*/", &crate::enrolment_history::record("transfer"));
                (
                    "transfer.accept",
                    neo4rs::query(&body)
                        .param("transfer", transfer_id.clone())
                        .param("number", student_number.clone()),
                )
            }
            _ => return None,
        };
        Some((
            action,
            q.param("section", section)
                .param("tenant", tenant)
                .param("school", school),
        ))
    }
}

async fn submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(command): Json<Command>,
) -> Result<Json<Value>, Failure> {
    let actor = crate::tenant_registry::staff(&state, &headers).await?;
    let (_, _, section) = command.scope();
    let (action, statement) = command
        .statement()
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "INVALID_INPUT", json!({})))?;
    // No delegated enrollment permission for inter-school approvals.
    let rows = execute(
        &state.graph,
        &actor,
        &[],
        Resource::Section(section),
        statement,
        Some((action, section)),
        None,
    )
    .await
    .map_err(|err| match err {
        RepositoryError::NotFound => refuse(StatusCode::NOT_FOUND, "NOT_FOUND", json!({})),
        RepositoryError::DbError(code) if code == "FORBIDDEN" => {
            refuse(StatusCode::FORBIDDEN, "FORBIDDEN", json!({}))
        }
        _ => unavailable(()),
    })?;
    let row = rows.first().ok_or_else(|| unavailable(()))?;
    let id: String = row.get("id").map_err(unavailable)?;
    let status: String = row.get("status").map_err(unavailable)?;
    Ok(Json(json!({"data":{"transferId":id,"status":status}})))
}

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sis-service/admin/school-transfers", post(submit))
        .layer(axum::extract::DefaultBodyLimit::max(2048))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_is_scoped_and_never_takes_an_actor_or_owner_from_the_request() {
        let mut body = json!({"action":"offer","schoolId":"A","sectionId":"room","tenantId":"org","studentId":"child","destinationSchoolId":"A"});
        let parse = |v: &Value| {
            serde_json::from_value::<Command>(v.clone())
                .ok()
                .and_then(|c| c.statement())
        };
        assert!(parse(&body).is_none());
        body["destinationSchoolId"] = json!("B");
        assert!(parse(&body).is_some());
        body["actor"] = json!("owner");
        assert!(parse(&body).is_none());
        let accept = json!({"action":"accept","schoolId":"B","sectionId":"dest","tenantId":"org","transferId":uuid::Uuid::new_v4().to_string(),"studentNumber":"S-1"});
        assert!(parse(&accept).is_some());
    }
}
