//! SIS-owned, governed references to Auth identity and Admission enrolment.
//! Grants never create accounts, change roles, or infer identity from contact data.
use crate::{config::config::AppConfig, AppState};
use axum::{
    extract::{rejection::JsonRejection, Query, State},
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use neo4rs::query;
use serde::Deserialize;
use serde_json::{json, Value};

type Failure = (StatusCode, Json<Value>);
fn failure(status: StatusCode) -> Failure {
    (
        status,
        Json(
            json!({"error":{"code":match status { StatusCode::FORBIDDEN=>"FORBIDDEN", StatusCode::UNAUTHORIZED=>"UNAUTHORIZED", StatusCode::BAD_REQUEST=>"INVALID_INPUT", StatusCode::CONFLICT=>"REVISION_OR_BINDING_CONFLICT", _=>"DEPENDENCY_UNAVAILABLE"}}}),
        ),
    )
}
fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GrantRequest {
    pub tenant_id: String,
    pub school_id: String,
    pub section_id: String,
    pub target_id: String,
    pub student_id: Option<String>,
    pub expected_version: u32,
    pub active: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Membership {
    active: bool,
    staff_member_id: Option<String>,
    roles: Option<Vec<String>>,
    tenant_ids: Option<Vec<String>>,
    school_ids: Option<Vec<String>>,
}
async fn membership(config: &AppConfig, headers: &HeaderMap) -> Result<Membership, Failure> {
    verified(config, headers, true).await
}
/// The Auth portal session, verified. `administrators` keeps today's rule (an Owner or school
/// administrator); without it any active staff member passes, for routes that then decide from
/// the caller's own capabilities.
async fn verified(
    config: &AppConfig,
    headers: &HeaderMap,
    administrators: bool,
) -> Result<Membership, Failure> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty() && s.len() <= 8192)
        .ok_or_else(|| failure(StatusCode::UNAUTHORIZED))?;
    let endpoint = config
        .auth_portal_introspection_url
        .as_deref()
        .ok_or_else(|| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    let url =
        reqwest::Url::parse(endpoint).map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/api/v1/auth-service/oauth/portal-session/introspect"
    {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE));
    }
    let client = crate::school_portal::auth::auth_client(config, false)?;
    let response = client
        .post(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(failure(StatusCode::UNAUTHORIZED));
    }
    if !response.status().is_success() {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE));
    }
    let member = read_membership(response).await?;
    if !member.active
        || !member.roles.as_ref().is_some_and(|roles| {
            if administrators {
                roles
                    .iter()
                    .any(|r| matches!(r.as_str(), "school_admin" | "owner"))
            } else {
                !roles.is_empty()
            }
        })
        || !member
            .staff_member_id
            .as_ref()
            .is_some_and(|id| valid_id(id))
    {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    for ids in [&member.tenant_ids, &member.school_ids] {
        if !ids
            .as_ref()
            .is_some_and(|values| values.len() <= 64 && values.iter().all(|id| valid_id(id)))
        {
            return Err(failure(StatusCode::FORBIDDEN));
        }
    }
    let (Some(schools), Some(tenants)) = (&member.school_ids, &member.tenant_ids) else {
        return Err(failure(StatusCode::FORBIDDEN));
    };
    // Auth lists every Owner's tenant and schools (ADR 0029): empty lists never mean "every school".
    if schools.is_empty() || tenants.is_empty() {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    Ok(member)
}
pub(crate) async fn calendar_membership_for(
    config: &AppConfig,
    headers: &HeaderMap,
    selection: &crate::school_portal::staff_capability::Selection,
) -> Result<(String, Vec<String>, Vec<String>), Failure> {
    let (id, _, schools, tenants) = calendar_actor(config, headers, selection).await?;
    Ok((id, schools, tenants))
}
pub(crate) async fn calendar_actor(
    config: &AppConfig,
    headers: &HeaderMap,
    selection: &crate::school_portal::staff_capability::Selection,
) -> Result<(String, String, Vec<String>, Vec<String>), Failure> {
    let m = membership(config, headers).await?;
    let owner = m
        .roles
        .as_ref()
        .is_some_and(|rs| rs.iter().any(|r| r == "owner"));
    let selected = selection
        .pair()
        .map_err(|_| failure(StatusCode::BAD_REQUEST))?;
    let (schools, tenants) = calendar_scope(
        owner,
        m.school_ids.unwrap_or_default(),
        m.tenant_ids.unwrap_or_default(),
        selected,
    )
    .map_err(failure)?;
    Ok((
        m.staff_member_id.unwrap_or_default(),
        if owner { "owner" } else { "admin" }.into(),
        schools,
        tenants,
    ))
}
/// The schools an administrator's context read covers. A named school must be in the session's own
/// lists. Without one, the session's lists stand: Auth lists an Owner's schools of its own tenant
/// (ADR 0029), so an Owner of one tenant reads its own schools and never another tenant's. Only an
/// Owner whose session spans several tenants must still name a school.
fn calendar_scope(
    owner: bool,
    schools: Vec<String>,
    tenants: Vec<String>,
    selected: Option<(&str, &str)>,
) -> Result<(Vec<String>, Vec<String>), StatusCode> {
    match selected {
        Some((school, tenant)) => {
            if !crate::school_portal::staff_capability::live_scope(&schools, &tenants, school, tenant) {
                return Err(StatusCode::FORBIDDEN);
            }
            Ok((vec![school.into()], vec![tenant.into()]))
        }
        None if owner && tenants.len() != 1 => Err(StatusCode::BAD_REQUEST),
        None => Ok((schools, tenants)),
    }
}
pub(crate) async fn administrator_actor(
    config: &AppConfig,
    headers: &HeaderMap,
    tenant_id: &String,
    school_id: &String,
) -> Result<(String, String), Failure> {
    staff_session(config, headers).await?.administrator(tenant_id, school_id)
}
/// A verified staff session whose school scope is decided later, for routes that first look up
/// which school a record belongs to.
pub(crate) struct StaffSession(Membership);
pub(crate) async fn staff_session(
    config: &AppConfig,
    headers: &HeaderMap,
) -> Result<StaffSession, Failure> {
    Ok(StaffSession(membership(config, headers).await?))
}
/// Any active staff member's session, whatever their Auth role (ADR 0018): only for routes that
/// decide everything from the caller's capabilities, as the authorization routes do.
pub(crate) async fn any_staff_session(
    config: &AppConfig,
    headers: &HeaderMap,
) -> Result<StaffSession, Failure> {
    Ok(StaffSession(verified(config, headers, false).await?))
}
/// Any active staff member whose session covers the school (ADR 0018 slice 6): actor and role as
/// Auth has it (`owner`, `school_admin` or `staff`). The route then decides from the caller's
/// capabilities at the school, which Owners and school administrators hold on day one; this check
/// alone lets nobody read or write.
pub(crate) async fn school_staff_actor(
    config: &AppConfig,
    headers: &HeaderMap,
    tenant_id: &String,
    school_id: &String,
) -> Result<(String, String), Failure> {
    let (actor, role, schools, tenants) = any_staff_session(config, headers).await?.staff_scope();
    if !crate::school_portal::staff_capability::live_scope(
        &schools,
        &tenants,
        school_id,
        tenant_id,
    ) {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    Ok((actor, role))
}
/// ADR 0018 slice 7: Owners and school administrators of the school by role, as before, or any other
/// staff member of the school who holds `capability` there now. Actor and role as Auth has it
/// (`owner`, `school_admin` or `staff`); a write passes `role == "staff"` to the graph as
/// `$capable` and checks again with [`recheck_capable`] under its locks.
pub(crate) async fn capable_actor(
    graph: &neo4rs::Graph,
    config: &AppConfig,
    headers: &HeaderMap,
    tenant_id: &String,
    school_id: &String,
    capability: &str,
) -> Result<(String, String), Failure> {
    let (actor, role) = school_staff_actor(config, headers, tenant_id, school_id).await?;
    if role == "staff"
        && !crate::authorization::reads::permits(
            &mut crate::authorization::facts::Db::Graph(graph),
            tenant_id,
            school_id,
            &actor,
            capability,
        )
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
    {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    Ok((actor, role))
}
/// [`capable_actor`] again inside a write transaction, after its locks: the same session and role,
/// and for staff the capability read under the caller's locks (an assignment revoked meanwhile
/// denies).
pub(crate) async fn recheck_capable(
    tx: &mut neo4rs::Txn,
    config: &AppConfig,
    headers: &HeaderMap,
    tenant_id: &String,
    school_id: &String,
    capability: &str,
    expected: (&str, &str),
) -> Result<(), Failure> {
    let (actor, role) = school_staff_actor(config, headers, tenant_id, school_id).await?;
    if (actor.as_str(), role.as_str()) != expected {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    if role == "staff"
        && !crate::authorization::reads::permits(
            &mut crate::authorization::facts::Db::Tx(tx),
            tenant_id,
            school_id,
            &actor,
            capability,
        )
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
    {
        return Err(failure(StatusCode::FORBIDDEN));
    }
    Ok(())
}
/// One write by staff let in through `capability`: the capability is read again in the write's own
/// transaction, so an assignment revoked meanwhile denies. `None` is a CAS miss.
pub(crate) async fn capable_write(
    graph: &neo4rs::Graph,
    tenant: &str,
    school: &str,
    actor: &str,
    capability: &str,
    write: neo4rs::Query,
) -> Result<Option<neo4rs::Row>, Failure> {
    let unavailable = || failure(StatusCode::SERVICE_UNAVAILABLE);
    let mut tx = graph.start_txn().await.map_err(|_| unavailable())?;
    let result = async {
        if !crate::authorization::reads::permits(
            &mut crate::authorization::facts::Db::Tx(&mut tx),
            tenant,
            school,
            actor,
            capability,
        )
        .await
        .map_err(|_| unavailable())?
        {
            return Err(failure(StatusCode::FORBIDDEN));
        }
        timetable::repository::one(&mut tx, write).await
    }
    .await;
    match result {
        Ok(Some(row)) => {
            tx.commit().await.map_err(|_| unavailable())?;
            Ok(Some(row))
        }
        Ok(None) => {
            let _ = tx.rollback().await;
            Ok(None)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}
impl StaffSession {
    /// As `scope`, naming the role as Auth has it: `owner`, `school_admin` or `staff`.
    pub(crate) fn staff_scope(self) -> (String, String, Vec<String>, Vec<String>) {
        let admin = self
            .0
            .roles
            .as_ref()
            .is_some_and(|rs| rs.iter().any(|r| r == "school_admin"));
        let (actor, role, schools, tenants) = self.scope();
        let role = if role == "owner" || admin {
            role
        } else {
            "staff".into()
        };
        (actor, role, schools, tenants)
    }
    /// Actor, role (`owner` or `school_admin`) and the session's own school and tenant lists,
    /// for reads that list what the caller may administer. Both lists are empty only for an
    /// Owner without a school scope.
    pub(crate) fn scope(self) -> (String, String, Vec<String>, Vec<String>) {
        let member = self.0;
        let owner = member
            .roles
            .as_ref()
            .is_some_and(|rs| rs.iter().any(|r| r == "owner"));
        (
            member.staff_member_id.unwrap_or_default(),
            if owner { "owner" } else { "school_admin" }.into(),
            member.school_ids.unwrap_or_default(),
            member.tenant_ids.unwrap_or_default(),
        )
    }
    pub(crate) fn administrator(
        self,
        tenant_id: &String,
        school_id: &String,
    ) -> Result<(String, String), Failure> {
        let member = self.0;
        let owner = member
            .roles
            .as_ref()
            .is_some_and(|rs| rs.iter().any(|r| r == "owner"));
        let (Some(schools), Some(tenants)) = (&member.school_ids, &member.tenant_ids) else {
            return Err(failure(StatusCode::FORBIDDEN));
        };
        if !crate::school_portal::staff_capability::live_scope(
            schools,
            tenants,
            school_id,
            tenant_id,
        ) {
            return Err(failure(StatusCode::FORBIDDEN));
        }
        Ok((
            member
                .staff_member_id
                .ok_or_else(|| failure(StatusCode::FORBIDDEN))?,
            if owner { "owner" } else { "school_admin" }.into(),
        ))
    }
}
pub(crate) mod class_meetings;
mod context;
pub(crate) mod owner;
mod parent_binding;
mod prework_policy;
pub(crate) mod timetable;

const SCOPE: &str = concat!("MATCH (sec:Section {section_id:$section,school_id:$school,tenant_id:$tenant}) SET sec.learning_access_lock=coalesce(sec.learning_access_lock,0)+1 WITH sec MATCH (actor:StaffMember {id:$actor,membershipStatus:'ACTIVE'}) WHERE ((NOT 'owner' IN coalesce(actor.roles,[]) AND 'school_admin' IN coalesce(actor.roles,[]) AND $school IN coalesce(actor.schoolIds,[]) AND $tenant IN coalesce(actor.tenantIds,[])) OR ('owner' IN coalesce(actor.roles,[]) AND size(coalesce(actor.teamIds,[]))=0 AND ((", crate::tenancy::unscoped_in!("actor", "$tenant"), ") OR ($school IN coalesce(actor.schoolIds,[]) AND $tenant IN coalesce(actor.tenantIds,[]))) AND NOT EXISTS {MATCH(other:StaffMember {id:actor.id}) WHERE other<>actor} AND EXISTS {MATCH(:School {school_id:$school,tenant_id:$tenant})} AND NOT EXISTS {MATCH(one:School {school_id:$school,tenant_id:$tenant}),(two:School {school_id:$school,tenant_id:$tenant}) WHERE one<>two})) WITH actor,sec");
/// Class Learning access and the prework rule (ADR 0018 slice 7): Owners and school administrators
/// by role, and members of the school holding this capability.
pub(crate) const CLASS_ACCESS_MANAGE: &str = "academic.class_access.manage";
/// `SCOPE` / `READ_SCOPE` with the capability branch after the administrator predicate (`$capable`).
fn with_capable(statement: &str, after: &str) -> String {
    let end = format!("WHERE one<>two}})) {after}");
    assert_eq!(statement.matches(&end).count(), 1, "scope statement shape");
    statement.replacen(
        &end,
        &format!(
            "WHERE one<>two}})) OR {} {after}",
            crate::school_portal::staff_capability::capable("actor")
        ),
        1,
    )
}
pub(crate) fn scope() -> String {
    with_capable(SCOPE, "WITH actor,sec")
}
pub const TEACHER_QUERY:&str="MATCH (teacher:StaffMember {id:$target}) WHERE $active=false OR (teacher.membershipStatus='ACTIVE' AND 'teacher' IN coalesce(teacher.roles,[]) AND $school IN coalesce(teacher.schoolIds,[]) AND $tenant IN coalesce(teacher.tenantIds,[]) AND sec.status='active') OPTIONAL MATCH (existing:LearningTeachingGrant {key:$key}) WITH actor,sec,existing WHERE (existing IS NULL AND $version=0 AND $active=true) OR (existing.version=$version AND existing.staff_member_id=$target AND existing.section_id=$section AND existing.school_id=$school AND existing.tenant_id=$tenant) MERGE (grant:LearningTeachingGrant {key:$key}) ON CREATE SET grant.version=0,grant.staff_member_id=$target,grant.section_id=$section,grant.school_id=$school,grant.tenant_id=$tenant SET grant.version=grant.version+1,grant.status=$status,grant.updated_at=datetime() CREATE (:LearningAccessAudit {id:$audit,actor_id:$actor,actor_role:CASE WHEN 'owner' IN coalesce(actor.roles,[]) THEN 'owner' WHEN 'school_admin' IN coalesce(actor.roles,[]) THEN 'school_admin' ELSE 'staff' END,target_id:$target,record_key:$key,kind:'teaching',school_id:$school,tenant_id:$tenant,version:grant.version,status:$status,created_at:datetime()}) RETURN grant.version AS version";
pub const STUDENT_QUERY:&str=concat!("MATCH (u:User {id:$target}) MERGE (lock:LearningBindingLock {key:'user|'+$target}) ON CREATE SET lock.version=0 SET lock.version=lock.version+1 WITH sec,u MATCH (actor:StaffMember {id:$actor,membershipStatus:'ACTIVE'}) WHERE ((NOT 'owner' IN coalesce(actor.roles,[]) AND 'school_admin' IN coalesce(actor.roles,[]) AND $school IN coalesce(actor.schoolIds,[]) AND $tenant IN coalesce(actor.tenantIds,[])) OR ('owner' IN coalesce(actor.roles,[]) AND size(coalesce(actor.teamIds,[]))=0 AND ((", crate::tenancy::unscoped_in!("actor", "$tenant"), ") OR ($school IN coalesce(actor.schoolIds,[]) AND $tenant IN coalesce(actor.tenantIds,[]))) AND NOT EXISTS {MATCH(other:StaffMember {id:actor.id}) WHERE other<>actor} AND EXISTS {MATCH(:School {school_id:$school,tenant_id:$tenant})} AND NOT EXISTS {MATCH(one:School {school_id:$school,tenant_id:$tenant}),(two:School {school_id:$school,tenant_id:$tenant}) WHERE one<>two})) WITH actor,sec,u MATCH (student:Student {studentId:$student}) WHERE $active=false OR (u.role='student' AND sec.status='active' AND EXISTS { MATCH (student)-[:ENROLLED_AS]->(:EnrolledStudent {status:'active',tenant_id:$tenant,school_id:$school})-[:ENROLLED_IN]->(sec) }) OPTIONAL MATCH (existing:LearningStudentBinding {user_id:$target}) OPTIONAL MATCH (other:LearningStudentBinding {student_id:$student}) WITH actor,sec,u,existing,other WHERE ((existing IS NULL AND $version=0 AND $active=true) OR (existing.version=$version AND existing.student_id=$student AND existing.school_id=$school AND existing.tenant_id=$tenant)) AND (other IS NULL OR other.user_id=$target) MERGE (grant:LearningStudentBinding {user_id:$target}) ON CREATE SET grant.version=0,grant.student_id=$student,grant.school_id=$school,grant.tenant_id=$tenant SET grant.version=grant.version+1,grant.status=$status,grant.updated_at=datetime() CREATE (:LearningAccessAudit {id:$audit,actor_id:$actor,actor_role:CASE WHEN 'owner' IN coalesce(actor.roles,[]) THEN 'owner' WHEN 'school_admin' IN coalesce(actor.roles,[]) THEN 'school_admin' ELSE 'staff' END,target_id:$target,record_key:$target,kind:'student_binding',student_id:$student,school_id:$school,tenant_id:$tenant,version:grant.version,status:$status,created_at:datetime()}) RETURN grant.version AS version");
async fn ensure_schema(graph: &neo4rs::Graph) -> Result<(), Failure> {
    let mut schema = graph.execute(query("SHOW CONSTRAINTS YIELD name WHERE name IN ['learning_teaching_key','learning_student_user','learning_student_identity','learning_access_audit','learning_binding_lock'] RETURN count(*) AS count")).await.map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?;
    let count = schema
        .next()
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
        .and_then(|r| r.get::<i64>("count").ok());
    if count != Some(5) {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE));
    }
    Ok(())
}
pub async fn migrate(
    graph: &neo4rs::Graph,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    prework_policy::migrate(graph).await?;
    class_meetings::migrate(graph).await?;
    for statement in include_str!("../migrations/0001_learning_access.cypher")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        graph.run(query(statement)).await?;
    }
    ensure_schema(graph)
        .await
        .map_err(|_| "Learning access schema verification failed")?;
    Ok(())
}
async fn update(
    state: AppState,
    headers: HeaderMap,
    input: Result<Json<GrantRequest>, JsonRejection>,
    student: bool,
) -> Result<Json<Value>, Failure> {
    let Json(input) = input.map_err(|_| failure(StatusCode::BAD_REQUEST))?;
    if ![
        &input.tenant_id,
        &input.school_id,
        &input.section_id,
        &input.target_id,
    ]
    .iter()
    .all(|s| valid_id(s))
        || input.expected_version >= i32::MAX as u32
        || (student && !input.student_id.as_deref().is_some_and(valid_id))
        || (!student && input.student_id.is_some())
    {
        return Err(failure(StatusCode::BAD_REQUEST));
    }
    let (actor, actor_role) = capable_actor(
        &state.graph,
        &state.config,
        &headers,
        &input.tenant_id,
        &input.school_id,
        CLASS_ACCESS_MANAGE,
    )
    .await?;
    ensure_schema(&state.graph).await?;
    // One implicit transaction commits state and immutable evidence together. CAS protects unknown HTTP outcomes.
    let q = query(&format!(
        "{} {}",
        scope(),
        if student {
            STUDENT_QUERY
        } else {
            TEACHER_QUERY
        }
    ))
    .param("actor", actor.clone())
    .param("capable", actor_role == "staff")
    .param("tenant", input.tenant_id.clone())
    .param("school", input.school_id.clone())
    .param("section", input.section_id.clone())
    .param("target", input.target_id.clone())
    .param("student", input.student_id.clone().unwrap_or_default())
    .param("key", format!("{}|{}", input.target_id, input.section_id))
    .param("version", i64::from(input.expected_version))
    .param("active", input.active)
    .param("status", if input.active { "ACTIVE" } else { "REVOKED" })
    .param("audit", uuid::Uuid::new_v4().to_string());
    let row = if actor_role=="owner" {
        let binding_lock=if student {"MATCH (u:User {id:$target}) MERGE (lock:LearningBindingLock {key:'user|'+$target}) ON CREATE SET lock.version=0 SET lock.version=lock.version+1 WITH sec"} else {"WITH sec"};
        let lock=query(&format!("{} {binding_lock} RETURN sec.section_id AS id",scope())).param("actor",actor.clone()).param("capable",false).param("school",input.school_id.clone()).param("tenant",input.tenant_id.clone()).param("section",input.section_id.clone()).param("target",input.target_id.clone());
        crate::school_portal::staff_capability::live_write(&state.graph,crate::school_portal::staff_capability::OwnerSession{config:&state.config,headers:&headers,actor:&actor,school:&input.school_id,tenant:&input.tenant_id,learning:false},lock,q).await?
    } else if actor_role=="staff" {
        capable_write(&state.graph,&input.tenant_id,&input.school_id,&actor,CLASS_ACCESS_MANAGE,q).await?
    } else {
        let mut rows=state.graph.execute(q).await.map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?;
        let row=rows.next().await.map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?;
        while rows.next().await.map_err(|_|failure(StatusCode::SERVICE_UNAVAILABLE))?.is_some(){}
        row
    }.ok_or_else(||failure(StatusCode::CONFLICT))?;
    let version: i64 = row
        .get("version")
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    Ok(Json(json!({"data":{"version":version}})))
}
async fn teacher(
    State(s): State<AppState>,
    h: HeaderMap,
    j: Result<Json<GrantRequest>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    update(s, h, j, false).await
}
async fn student(
    State(s): State<AppState>,
    h: HeaderMap,
    j: Result<Json<GrantRequest>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    update(s, h, j, true).await
}
async fn read_membership(mut response: reqwest::Response) -> Result<Membership, Failure> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
    {
        if body.len() + chunk.len() > 16 * 1024 {
            return Err(failure(StatusCode::SERVICE_UNAVAILABLE));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))
}
const READ_SCOPE: &str = concat!("MATCH (actor:StaffMember {id:$actor,membershipStatus:'ACTIVE'}) WHERE ((NOT 'owner' IN coalesce(actor.roles,[]) AND 'school_admin' IN coalesce(actor.roles,[]) AND $school IN coalesce(actor.schoolIds,[]) AND $tenant IN coalesce(actor.tenantIds,[])) OR ('owner' IN coalesce(actor.roles,[]) AND size(coalesce(actor.teamIds,[]))=0 AND ((", crate::tenancy::unscoped_in!("actor", "$tenant"), ") OR ($school IN coalesce(actor.schoolIds,[]) AND $tenant IN coalesce(actor.tenantIds,[]))) AND NOT EXISTS {MATCH(other:StaffMember {id:actor.id}) WHERE other<>actor} AND EXISTS {MATCH(:School {school_id:$school,tenant_id:$tenant})} AND NOT EXISTS {MATCH(one:School {school_id:$school,tenant_id:$tenant}),(two:School {school_id:$school,tenant_id:$tenant}) WHERE one<>two})) MATCH (sec:Section {section_id:$section,school_id:$school,tenant_id:$tenant})");
const READ_STUDENTS: &str = "MATCH (s:Student)-[:ENROLLED_AS]->(:EnrolledStudent {school_id:$school,tenant_id:$tenant})-[:ENROLLED_IN]->(sec) MATCH (g:LearningStudentBinding {student_id:s.studentId,school_id:$school,tenant_id:$tenant}) WITH DISTINCT g WHERE g.user_id>$after RETURN g.user_id AS target,g.student_id AS student,g.version AS version,g.status AS status ORDER BY target LIMIT 201";
const READ_TEACHERS: &str = "MATCH (g:LearningTeachingGrant {section_id:sec.section_id,school_id:$school,tenant_id:$tenant}) WITH g WHERE g.staff_member_id>$after RETURN g.staff_member_id AS target,null AS student,g.version AS version,g.status AS status ORDER BY target LIMIT 201";
fn read_query(student: bool) -> String {
    format!(
        "{} {}",
        with_capable(READ_SCOPE, "MATCH (sec:Section"),
        if student {
            READ_STUDENTS
        } else {
            READ_TEACHERS
        }
    )
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScopeQuery {
    tenant_id: String,
    school_id: String,
    section_id: String,
    after: Option<String>,
}
async fn list(
    state: AppState,
    headers: HeaderMap,
    input: ScopeQuery,
    student: bool,
) -> Result<Json<Value>, Failure> {
    if ![&input.tenant_id, &input.school_id, &input.section_id]
        .iter()
        .all(|s| valid_id(s))
        || input.after.as_deref().is_some_and(|s| !valid_id(s))
    {
        return Err(failure(StatusCode::BAD_REQUEST));
    }
    let (actor, role) = capable_actor(
        &state.graph,
        &state.config,
        &headers,
        &input.tenant_id,
        &input.school_id,
        CLASS_ACCESS_MANAGE,
    )
    .await?;
    ensure_schema(&state.graph).await?;
    let mut rows = state
        .graph
        .execute(
            query(&read_query(student))
                .param("actor", actor)
                .param("capable", role == "staff")
                .param("tenant", input.tenant_id)
                .param("school", input.school_id)
                .param("section", input.section_id)
                .param("after", input.after.unwrap_or_default()),
        )
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
    let mut items = vec![];
    while let Some(row) = rows
        .next()
        .await
        .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?
    {
        let target: String = row
            .get("target")
            .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
        let student: Option<String> = row
            .get("student")
            .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
        let version: i64 = row
            .get("version")
            .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
        let status: String = row
            .get("status")
            .map_err(|_| failure(StatusCode::SERVICE_UNAVAILABLE))?;
        items
            .push(json!({"targetId":target,"studentId":student,"version":version,"status":status}));
    }
    let next = if items.len() > 200 {
        items.truncate(200);
        items.last().and_then(|v| v.get("targetId")).cloned()
    } else {
        None
    };
    Ok(Json(json!({"data":{"items":items,"next":next}})))
}
async fn teachers(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<ScopeQuery>,
) -> Result<Json<Value>, Failure> {
    list(s, h, q, false).await
}
async fn students(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<ScopeQuery>,
) -> Result<Json<Value>, Failure> {
    list(s, h, q, true).await
}
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(prework_policy::router())
        .merge(class_meetings::router())
        .merge(timetable::router())
        .merge(owner::router())
        .merge(parent_binding::router())
        .route(
            "/api/v1/sis-service/learning/context",
            axum::routing::get(context::context),
        )
        .route(
            "/api/v1/sis-service/learning/teaching-grants",
            post(teacher).get(teachers),
        )
        .route(
            "/api/v1/sis-service/learning/student-bindings",
            post(student).get(students),
        )
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .layer(axum::middleware::map_response(
            |mut r: axum::response::Response| async move {
                r.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                r
            },
        ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn introspection_body_is_bounded_before_decoding() {
        async fn response(body: String) -> (reqwest::Response, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let app = Router::new().route("/", axum::routing::get(move || async move { body }));
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            (
                reqwest::get(format!("http://{addr}/")).await.unwrap(),
                server,
            )
        }
        let (large, server) = response("x".repeat(16 * 1024 + 1)).await;
        assert!(read_membership(large).await.is_err());
        server.abort();
        let (valid, server) = response(r#"{"active":false}"#.to_owned()).await;
        assert!(!read_membership(valid).await.unwrap().active);
        server.abort();
    }
    #[test]
    fn calendar_scope_keeps_an_owner_inside_its_own_tenant() {
        let v = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // Braemar's Owner, as Auth lists it: its tenant and that tenant's school.
        let braemar = || (v(&["SCH-BRAEMAR"]), v(&["TENANT-002"]));
        let (s, t) = braemar();
        assert_eq!(calendar_scope(true, s, t, None), Ok(braemar()), "no school named: its own");
        let (s, t) = braemar();
        assert_eq!(calendar_scope(true, s, t, Some(("SCH-BRAEMAR", "TENANT-002"))), Ok(braemar()));
        let (s, t) = braemar();
        assert_eq!(
            calendar_scope(true, s, t, Some(("SCH-IISS", "TENANT-001"))),
            Err(StatusCode::FORBIDDEN),
            "another tenant's school is refused"
        );
        let (s, t) = braemar();
        assert_eq!(
            calendar_scope(true, s, t, Some(("SCH-BRAEMAR", "TENANT-001"))),
            Err(StatusCode::FORBIDDEN),
            "its school under another tenant is refused"
        );
        // IIEC's Owner: two schools of TENANT-001, and never Braemar's.
        let iiec = || (v(&["SCH-IIHS", "SCH-IISS"]), v(&["TENANT-001"]));
        let (s, t) = iiec();
        assert_eq!(calendar_scope(true, s, t, None), Ok(iiec()));
        let (s, t) = iiec();
        assert_eq!(calendar_scope(true, s, t, Some(("SCH-BRAEMAR", "TENANT-002"))), Err(StatusCode::FORBIDDEN));
        // A session over several tenants (support access never is) must name a school.
        assert_eq!(
            calendar_scope(true, v(&["SCH-A", "SCH-B"]), v(&["TENANT-001", "TENANT-002"]), None),
            Err(StatusCode::BAD_REQUEST)
        );
        // A school administrator reads its own schools, as before.
        assert_eq!(
            calendar_scope(false, v(&["SCH-BRAEMAR"]), v(&["TENANT-002"]), None),
            Ok(braemar())
        );
        assert_eq!(
            calendar_scope(false, v(&["SCH-BRAEMAR"]), v(&["TENANT-002"]), Some(("SCH-IISS", "TENANT-001"))),
            Err(StatusCode::FORBIDDEN)
        );
    }
    #[test]
    fn identifiers_cannot_change_query_keys() {
        assert!(valid_id("SEC-123"));
        assert!(!valid_id("a|b"));
        assert!(!valid_id(""));
        assert!(!valid_id("../x"));
    }
}

#[cfg(test)]
mod database_tests;
