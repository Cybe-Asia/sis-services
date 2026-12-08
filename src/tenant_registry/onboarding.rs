//! One-step tenant onboarding (ADR 0033): the tenant, its schools and the onboarding record in one transaction,
//! keyed by the tenant id so a retry never duplicates anything. The first Owner is Auth's (Staff Directory); the
//! Platform Console reports Auth's answer back with `record_owner`.
use super::model::{host, registry_id, SchoolInput, TenantInput};
use super::repository::{conflict, first, in_txn, write_school, write_tenant};
use crate::academic_staffing::repository::{refuse, unavailable, Failure};
use axum::http::StatusCode;
use neo4rs::{query, Graph};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const MAX_SCHOOLS: usize = 10;
/// v1 offers an empty catalogue only (ADR 0033 §5); never IIEC content (ADR 0029 Decision 14).
const STARTER_CONTENT: &[&str] = &["empty"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OnboardingInput {
    /// Exactly the body of the tenant PUT, with `expectedVersion` 0.
    pub tenant: TenantInput,
    pub schools: Vec<NewSchool>,
    pub owner: OwnerInput,
    #[serde(default)]
    pub starter_content: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSchool {
    pub school_id: String,
    pub name: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub grade_from: Option<i64>,
    #[serde(default)]
    pub grade_to: Option<i64>,
    #[serde(default)]
    pub time_zone: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerInput {
    pub email: String,
    pub display_name: String,
}

/// The checked request: what the transaction writes.
#[derive(Debug)]
pub struct Onboarding {
    pub tenant: TenantInput,
    pub schools: Vec<(String, SchoolInput)>,
    pub owner_email: String,
    pub owner_display_name: String,
    pub starter_content: String,
}

impl OnboardingInput {
    pub fn validated(self) -> Option<Onboarding> {
        if self.tenant.expected_version != 0 || !(1..=MAX_SCHOOLS).contains(&self.schools.len()) {
            return None;
        }
        let tenant = self.tenant.validated()?;
        let ids: BTreeSet<_> = self.schools.iter().map(|s| s.school_id.as_str()).collect();
        if ids.len() != self.schools.len() || !ids.iter().all(|id| registry_id(id)) {
            return None;
        }
        let schools = self
            .schools
            .into_iter()
            .map(|s| {
                let input = SchoolInput { name: s.name, code: s.code, grade_from: s.grade_from, grade_to: s.grade_to, time_zone: s.time_zone };
                Some((s.school_id, input.validated()?))
            })
            .collect::<Option<Vec<_>>>()?;
        let owner_email = owner_email(&self.owner.email, &tenant.staff_email_domains)?;
        let name = self.owner.display_name.trim();
        if name.is_empty() || name.chars().count() > 160 || name.chars().any(char::is_control) {
            return None;
        }
        let starter = self.starter_content.unwrap_or_else(|| "empty".into());
        if !STARTER_CONTENT.contains(&starter.as_str()) {
            return None;
        }
        Some(Onboarding { tenant, schools, owner_email, owner_display_name: name.to_owned(), starter_content: starter })
    }
}

/// A lower-cased address on one of the tenant's own staff email domains: the Owner can never be an outsider (Auth
/// checks the same against the registry).
fn owner_email(email: &str, domains: &[String]) -> Option<String> {
    let email = email.trim().to_ascii_lowercase();
    let (local, domain) = email.split_once('@')?;
    let local_ok = !local.is_empty()
        && local.len() <= 64
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b));
    (local_ok && host(domain).as_deref() == Some(domain) && domains.iter().any(|d| d == domain)).then_some(email)
}

/// The stored record as the Console reads it.
const VIEW: &str = "RETURN o.tenant_id AS tenant_id, o.status AS status, o.starter_content AS starter_content, \
    coalesce(o.school_ids, []) AS school_ids, o.actor AS actor, toString(o.created_at) AS created_at, \
    o.owner_email AS owner_email, o.owner_display_name AS owner_name, o.owner_staff_member_id AS owner_staff, \
    o.owner_delivery_status AS owner_delivery, toString(o.owner_invited_at) AS owner_invited_at";

fn view(row: &neo4rs::Row) -> Result<Value, Failure> {
    let text = |k: &str| row.get::<Option<String>>(k).map_err(unavailable);
    Ok(json!({
        "tenantId": text("tenant_id")?,
        "status": text("status")?,
        "starterContent": text("starter_content")?,
        "schoolIds": row.get::<Vec<String>>("school_ids").map_err(unavailable)?,
        "actor": text("actor")?,
        "createdAt": text("created_at")?,
        "owner": {
            "email": text("owner_email")?,
            "displayName": text("owner_name")?,
            "staffMemberId": text("owner_staff")?,
            "deliveryStatus": text("owner_delivery")?,
            "invitedAt": text("owner_invited_at")?,
        },
    }))
}

pub async fn get(graph: &Graph, tenant: &str) -> Result<Option<Value>, Failure> {
    let q = query(&format!("MATCH (o:TenantOnboarding {{tenant_id:$tenant}}) {VIEW}")).param("tenant", tenant);
    let mut rows = graph.execute(q).await.map_err(unavailable)?;
    rows.next().await.map_err(unavailable)?.map(|row| view(&row)).transpose()
}

/// Creates tenant, schools, the onboarding record and its audit entry, or nothing. `request` is the canonical body
/// without `owner` (sorted keys): the same request again is a replay (`Ok(true)`); another one for the id is refused.
/// Until the Owner is recorded, a replay may correct the Owner (Auth refused the first email): audited, nothing else.
pub async fn onboard(
    graph: &Graph,
    tenant: &str,
    input: Onboarding,
    request: String,
    actor: Option<String>,
) -> Result<bool, Failure> {
    let tenant = tenant.to_owned();
    in_txn(graph, move |tx| {
        Box::pin(async move {
            // MERGE on the unique id locks it, so two concurrent onboardings of one id run one after the other.
            let q = query("MERGE (o:TenantOnboarding {tenant_id:$tenant}) ON CREATE SET o.fresh=true \
                WITH o, coalesce(o.fresh, false) AS fresh REMOVE o.fresh \
                RETURN fresh, o.request AS request, o.owner_email AS email, o.owner_display_name AS name, \
                  o.owner_staff_member_id IS NOT NULL AS owner_recorded")
                .param("tenant", tenant.as_str());
            let row = first(tx, q).await?.ok_or_else(|| unavailable(()))?;
            if !row.get::<bool>("fresh").map_err(unavailable)? {
                let stored: Option<String> = row.get("request").map_err(unavailable)?;
                if stored.as_deref() != Some(request.as_str()) {
                    return Err(conflict("ONBOARDING_CONFLICT"));
                }
                let same_owner = row.get::<Option<String>>("email").map_err(unavailable)?.as_deref() == Some(input.owner_email.as_str())
                    && row.get::<Option<String>>("name").map_err(unavailable)?.as_deref() == Some(input.owner_display_name.as_str());
                if same_owner {
                    return Ok(true);
                }
                if row.get::<bool>("owner_recorded").map_err(unavailable)? {
                    return Err(conflict("ONBOARDING_CONFLICT"));
                }
                let q = query("MATCH (o:TenantOnboarding {tenant_id:$tenant}) \
                    CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'onboarding.owner_changed', \
                      before_owner_email:o.owner_email, after_owner_email:$email, actor:$actor, at:datetime()}) \
                    SET o.owner_email=$email, o.owner_display_name=$name")
                    .param("tenant", tenant.as_str())
                    .param("email", input.owner_email.clone())
                    .param("name", input.owner_display_name.clone())
                    .param("actor", actor.unwrap_or_else(|| "platform-token".into()));
                tx.run(q).await.map_err(unavailable)?;
                return Ok(true);
            }
            // TENANT_EXISTS for TENANT-001/002 and any tenant made outside onboarding; the rollback removes `o`.
            write_tenant(tx, &tenant, &input.tenant, actor.as_deref()).await?;
            for (school, school_input) in &input.schools {
                write_school(tx, &tenant, school, school_input).await?;
            }
            let school_ids: Vec<String> = input.schools.iter().map(|(id, _)| id.clone()).collect();
            let q = query("MATCH (o:TenantOnboarding {tenant_id:$tenant}) \
                SET o.request=$request, o.status='registry_created', o.starter_content=$starter, o.school_ids=$schools, \
                  o.owner_email=$email, o.owner_display_name=$name, o.actor=$actor, o.created_at=datetime() \
                CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'tenant.onboarded', \
                  schools:$schools, owner_email:$email, starter_content:$starter, actor:$actor, at:datetime()})")
                .param("tenant", tenant.as_str())
                .param("request", request)
                .param("starter", input.starter_content.clone())
                .param("schools", school_ids)
                .param("email", input.owner_email.clone())
                .param("name", input.owner_display_name.clone())
                .param("actor", actor.unwrap_or_else(|| "platform-token".into()));
            tx.run(q).await.map_err(unavailable)?;
            Ok(false)
        })
    })
    .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerStep {
    pub staff_member_id: String,
    pub delivery_status: String,
}

impl OwnerStep {
    /// Auth's staff ids (`staff_<uuid>`) and its invite answers (`ready`, `link_requested`, `already_active`).
    pub fn validated(self) -> Option<OwnerStep> {
        let id_ok = (1..=128).contains(&self.staff_member_id.len())
            && self.staff_member_id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b));
        let status_ok = ["ready", "link_requested", "already_active", "pending"].contains(&self.delivery_status.as_str());
        (id_ok && status_ok).then_some(self)
    }
}

/// Records the Owner Auth created and invited. The same Owner again is a no-op; another one is refused.
pub async fn record_owner(graph: &Graph, tenant: &str, step: OwnerStep, actor: Option<String>) -> Result<(), Failure> {
    let tenant = tenant.to_owned();
    in_txn(graph, move |tx| {
        Box::pin(async move {
            let q = query("MATCH (o:TenantOnboarding {tenant_id:$tenant}) SET o.lock=coalesce(o.lock,0)+1 \
                RETURN o.owner_staff_member_id AS owner")
                .param("tenant", tenant.as_str());
            let row = first(tx, q)
                .await?
                .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "ONBOARDING_NOT_FOUND", json!({})))?;
            match row.get::<Option<String>>("owner").map_err(unavailable)? {
                Some(owner) if owner == step.staff_member_id => return Ok(()),
                Some(_) => return Err(conflict("ONBOARDING_CONFLICT")),
                None => {}
            }
            let q = query("MATCH (o:TenantOnboarding {tenant_id:$tenant}) \
                SET o.owner_staff_member_id=$staff, o.owner_delivery_status=$delivery, o.owner_invited_at=datetime(), \
                  o.status='owner_invited' \
                CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'onboarding.owner_invited', \
                  owner_staff_member_id:$staff, delivery_status:$delivery, actor:$actor, at:datetime()})")
                .param("tenant", tenant.as_str())
                .param("staff", step.staff_member_id.clone())
                .param("delivery", step.delivery_status.clone())
                .param("actor", actor.unwrap_or_else(|| "platform-token".into()));
            tx.run(q).await.map_err(unavailable)
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(owner: &str, schools: Value) -> Value {
        json!({
            "tenant": {"expectedVersion": 0, "name": "Yayasan Contoh", "staffEmailDomains": ["contoh.sch.id"]},
            "schools": schools,
            "owner": {"email": owner, "displayName": "Ibu Owner"},
        })
    }
    fn check(v: Value) -> Option<Onboarding> {
        serde_json::from_value::<OnboardingInput>(v).ok()?.validated()
    }
    fn one_school() -> Value {
        json!([{"schoolId": "SCH-CONTOH", "name": "SMA Contoh", "gradeFrom": 10, "gradeTo": 12}])
    }

    #[test]
    fn the_owner_is_on_the_tenants_own_staff_domain() {
        let ok = check(body(" Owner@Contoh.sch.id ", one_school())).unwrap();
        assert_eq!(ok.owner_email, "owner@contoh.sch.id");
        assert_eq!(ok.starter_content, "empty");
        assert_eq!(ok.schools[0].0, "SCH-CONTOH");
        // TENANT-001's domain, a look-alike, and broken addresses are refused.
        for bad in ["owner@iiec.school", "owner@contoh.sch.id.evil.test", "@contoh.sch.id", "a@b@contoh.sch.id", "o wner@contoh.sch.id"] {
            assert!(check(body(bad, one_school())).is_none(), "{bad}");
        }
    }

    #[test]
    fn schools_starter_content_and_version_are_bounded() {
        assert!(check(body("o@contoh.sch.id", json!([]))).is_none(), "at least one school");
        let twice = json!([{"schoolId": "SCH-A", "name": "A"}, {"schoolId": "SCH-A", "name": "B"}]);
        assert!(check(body("o@contoh.sch.id", twice)).is_none(), "no school id twice");
        assert!(check(body("o@contoh.sch.id", json!([{"schoolId": "sch-a", "name": "A"}]))).is_none());
        let mut v = body("o@contoh.sch.id", one_school());
        v["starterContent"] = json!("iiec_modul_ajar");
        assert!(check(v).is_none(), "only the empty catalogue in v1 (ADR 0029 Decision 14)");
        let mut v = body("o@contoh.sch.id", one_school());
        v["tenant"]["expectedVersion"] = json!(3);
        assert!(check(v).is_none(), "onboarding only creates");
        let mut v = body("o@contoh.sch.id", one_school());
        v["owner"]["password"] = json!("x");
        assert!(serde_json::from_value::<OnboardingInput>(v).is_err(), "never a password");
    }

    #[test]
    fn owner_step_takes_auth_ids_and_known_delivery_states() {
        let step = |id: &str, d: &str| OwnerStep { staff_member_id: id.into(), delivery_status: d.into() }.validated();
        assert!(step("staff_6f1c0d2e-0000-4000-8000-000000000001", "link_requested").is_some());
        assert!(step("staff 1", "ready").is_none());
        assert!(step("staff_1", "sent-by-carrier-pigeon").is_none());
    }
}
