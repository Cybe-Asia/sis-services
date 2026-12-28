// SIS persistence (spec §3.4 — school structure, SIS side).
//
// Graph edges maintained here:
//   (EnrolledStudent)-[:ENROLLED_IN]->(Section)
//
// Constraints:
//   Section.section_id unique
//   A given EnrolledStudent can be ENROLLED_IN exactly one Section at a
//   time — the assign fn removes any existing edge before creating the
//   new one. Mid-year section moves are a later feature; for v0.1 the
//   straight-line case (one section per kid per year) is enough.

mod admin_boundary;
pub(crate) mod transfers;
use crate::handlers::auth_helper::AdminActor;
use admin_boundary::{execute, invalid, Resource, CHILD, CLASS_READ, ENROLMENT_MANAGE, RECORDS_MANAGE, SECTION_MANAGE};

use chrono::Utc;
use neo4rs::{query, Graph, Node};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::models::section_model::{is_valid_section_status, Section, SECTION_STATUS_ACTIVE};
use crate::repositories::lead_repository::RepositoryError;

pub async fn init_section_indexes(graph: &Graph) -> Result<(), RepositoryError> {
    graph
        .run(query(
            "CREATE CONSTRAINT section_id_unique IF NOT EXISTS \
             FOR (s:Section) REQUIRE s.section_id IS UNIQUE",
        ))
        .await
        .map_err(|e| RepositoryError::DbError(e.to_string()))?;
    Ok(())
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateSectionInput {
    pub school_id: String,
    pub name: String,
    pub year_group: String,
    pub academic_year: String,
    /// Optional. The class belongs to the school's own tenant (ADR 0029); a tenant named here must
    /// be that one.
    pub tenant_id: Option<String>,
}

impl CreateSectionInput {
    /// The field rules of a new class; bulk import checks rows with the same rule.
    pub fn valid(&self) -> bool {
        !(self.school_id.trim().is_empty()
            || self.name.trim().is_empty()
            || self.year_group.trim().is_empty()
            || self.academic_year.trim().is_empty()
            || self.school_id.len() > 128
            || self.name.len() > 200
            || self.year_group.len() > 128
            || self.academic_year.len() > 128
            || self
                .tenant_id
                .as_ref()
                .is_some_and(|t| t.trim().is_empty() || t.len() > 128))
    }
}

pub async fn create_section(
    graph: &Graph,
    actor: &AdminActor,
    input: &CreateSectionInput,
) -> Result<Section, RepositoryError> {
    if !input.valid() {
        return Err(invalid());
    }
    let section_id = format!("SEC-{}", Uuid::new_v4());
    let now = Utc::now();
    let tenant = school_tenant(graph, &input.school_id).await?;
    if input.tenant_id.as_ref().is_some_and(|named| *named != tenant) {
        return Err(admin_boundary::forbidden());
    }
    let q = query(
        "CREATE (s:Section { \
            section_id: $id, tenant_id: $tenant, school_id: $school, \
            name: $name, year_group: $year_group, academic_year: $academic_year, \
            grade_code: $grade_code, academic_year_code: $academic_year_code, \
            status: $status, \
            created_at: datetime($now), updated_at: datetime($now) \
         }) RETURN s",
    )
    .param("id", section_id.clone())
    .param("tenant", tenant.clone())
    .param("school", input.school_id.clone())
    .param("name", input.name.clone())
    .param("year_group", input.year_group.clone())
    .param("academic_year", input.academic_year.clone())
    // Nomenclature codes beside the text (slice 5); null when the text is not recognised.
    .param(
        "grade_code",
        crate::academic_nomenclature::model::grade_code(&input.year_group).map(str::to_string),
    )
    .param(
        "academic_year_code",
        crate::academic_nomenclature::model::academic_year_code(&input.academic_year),
    )
    .param("status", SECTION_STATUS_ACTIVE.to_string())
    .param("now", now.to_rfc3339());
    let rs = execute(
        graph,
        actor,
        &[SECTION_MANAGE],
        Resource::School(&input.school_id, &tenant),
        q,
        Some(("section.created", &section_id)),
        None,
    )
    .await?;
    if let Some(row) = rs.into_iter().next() {
        let node: Node = row
            .get("s")
            .map_err(|e| RepositoryError::DbError(e.to_string()))?;
        return Ok(map_node_to_section(node, 0));
    }
    Err(RepositoryError::DbError("failed to create section".into()))
}

/// The tenant of exactly one `School` node; anything else is refused, as `Resource::List` does.
/// The write transaction checks the pair and the caller's scope again.
async fn school_tenant(graph: &Graph, school: &str) -> Result<String, RepositoryError> {
    let mut rows = graph
        .execute(
            query("MATCH(school:School {school_id:$school}) RETURN school.tenant_id AS tenant LIMIT 2")
                .param("school", school),
        )
        .await
        .map_err(|e| RepositoryError::DbError(e.to_string()))?;
    let mut tenants = Vec::new();
    while let Some(row) = rows.next().await.map_err(|e| RepositoryError::DbError(e.to_string()))? {
        tenants.push(row.get::<String>("tenant").unwrap_or_default());
    }
    match <[String; 1]>::try_from(tenants) {
        Ok([tenant]) if !tenant.is_empty() => Ok(tenant),
        _ => Err(admin_boundary::forbidden()),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListSectionFilters {
    pub school: Option<String>,
    pub academic_year: Option<String>,
    pub year_group: Option<String>,
    pub status: Option<String>,
}

pub async fn list_sections(
    graph: &Graph,
    actor: &AdminActor,
    filters: &ListSectionFilters,
) -> Result<Vec<Section>, RepositoryError> {
    let mut wheres: Vec<String> = vec!["EXISTS {MATCH(school:School {school_id:s.school_id,tenant_id:s.tenant_id}) WHERE NOT EXISTS {MATCH(other:School {school_id:s.school_id}) WHERE other<>school}}".into(), "NOT EXISTS {MATCH(other:Section {section_id:s.section_id}) WHERE other<>s}".into(), concat!("(('owner' IN coalesce(a.roles,[]) AND ", crate::tenancy::unscoped_in!("a", "s.tenant_id"), ") OR (s.school_id IN coalesce(a.schoolIds,[]) AND s.tenant_id IN coalesce(a.tenantIds,[])))").into()];
    // Staff let in by a capability see the classes of the schools where they hold it.
    wheres.push("(any(role IN coalesce(a.roles,[]) WHERE role IN ['owner','school_admin']) OR s.school_id IN $capable_schools)".into());
    if filters.school.is_some() {
        wheres.push("s.school_id = $school".to_string());
    }
    if filters.academic_year.is_some() {
        wheres.push("s.academic_year = $academic_year".to_string());
    }
    if filters.year_group.is_some() {
        wheres.push("s.year_group = $year_group".to_string());
    }
    if filters.status.is_some() {
        wheres.push("s.status = $status".to_string());
    }
    let where_sql = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };

    let cy = format!(
        "{} WITH a MATCH (s:Section) {where_sql} \
         OPTIONAL MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(s) WHERE e.status='active' AND e.school_id=s.school_id AND e.tenant_id=s.tenant_id \
         WITH s, count(DISTINCT e) AS enrolledCount \
         RETURN s, enrolledCount \
         ORDER BY s.academic_year DESC, s.school_id, s.year_group, s.name", admin_boundary::ACTOR
    );
    let mut q = query(&cy);
    if let Some(v) = &filters.school {
        q = q.param("school", v.clone());
    }
    if let Some(v) = &filters.academic_year {
        q = q.param("academic_year", v.clone());
    }
    if let Some(v) = &filters.year_group {
        q = q.param("year_group", v.clone());
    }
    if let Some(v) = &filters.status {
        q = q.param("status", v.clone());
    }
    let rs = execute(
        graph,
        actor,
        CLASS_READ,
        Resource::List(filters.school.as_deref()),
        q,
        None,
        None,
    )
    .await?;
    let mut out = Vec::new();
    for row in rs {
        let node: Node = row
            .get("s")
            .map_err(|e| RepositoryError::DbError(e.to_string()))?;
        let cnt = row.get::<i64>("enrolledCount").unwrap_or(0);
        out.push(map_node_to_section(node, cnt));
    }
    Ok(out)
}

pub async fn find_section_by_id(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
) -> Result<Option<Section>, RepositoryError> {
    let q = query(
        "MATCH (s:Section {section_id: $id}) \
         OPTIONAL MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(s) WHERE e.status='active' AND e.school_id=s.school_id AND e.tenant_id=s.tenant_id \
         RETURN s, count(DISTINCT e) AS enrolledCount"
    )
    .param("id", section_id.to_string());
    let rs = execute(graph, actor, CLASS_READ, Resource::Section(section_id), q, None, None).await?;
    if let Some(row) = rs.into_iter().next() {
        let node: Node = row
            .get("s")
            .map_err(|e| RepositoryError::DbError(e.to_string()))?;
        let cnt = row.get::<i64>("enrolledCount").unwrap_or(0);
        return Ok(Some(map_node_to_section(node, cnt)));
    }
    Ok(None)
}

/// Admin sets the homeroom teacher shown for the class. Either field can be
/// None to clear it. The name and email stay free text; when the email belongs
/// to exactly one active teacher of the section's school and tenant, that staff
/// member becomes the class's homeroom (`homeroom_staff_member_id`, which the
/// Parent contact, appointment routing and the teacher's homeroom rights read)
/// and the acting admin is recorded on the section. When the email was changed
/// or cleared and names no such teacher, the link is removed, so the rights
/// never outlive the panel; a save that leaves the email as it was (a name
/// correction) keeps an existing link untouched. The staff directory keeps a
/// member's address in `primaryEmail` and name in `displayName`; `email` and
/// `fullName` are read as the older spelling of the same.
pub async fn set_homeroom_teacher(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    name: Option<&str>,
    email: Option<&str>,
) -> Result<Section, RepositoryError> {
    if name.map_or(false, |v| v.len() > 200) || email.map_or(false, |v| v.len() > 254) {
        return Err(invalid());
    }
    let now = Utc::now();
    let q = query(
        "MATCH (s:Section {section_id: $id}) \
         OPTIONAL MATCH (t:StaffMember {membershipStatus:'ACTIVE'}) \
         WHERE $email <> '' AND coalesce(t.id,'') <> '' AND toLower(coalesce(t.primaryEmail, t.email, '')) = toLower($email) \
           AND 'teacher' IN coalesce(t.roles,[]) \
           AND s.school_id IN coalesce(t.schoolIds,[]) AND s.tenant_id IN coalesce(t.tenantIds,[]) \
           AND NOT EXISTS { MATCH (other:StaffMember {id: t.id}) WHERE other <> t } \
         WITH s, collect(DISTINCT t) AS teachers, \
              toLower(coalesce(s.homeroom_teacher_email,'')) <> toLower($email) AS changed \
         SET s.homeroom_teacher_name = $name, \
             s.homeroom_teacher_email = $email, \
             s.updated_at = datetime($now) \
         FOREACH (t IN CASE WHEN size(teachers) = 1 THEN teachers ELSE [] END | \
           SET s.homeroom_staff_member_id = t.id, s.homeroom_staff_linked_by = $actor, s.homeroom_staff_linked_at = datetime($now)) \
         FOREACH (ignored IN CASE WHEN size(teachers) <> 1 AND changed THEN [1] ELSE [] END | \
           REMOVE s.homeroom_staff_member_id, s.homeroom_staff_linked_by, s.homeroom_staff_linked_at) \
         WITH s \
         OPTIONAL MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(s) WHERE e.status='active' AND e.school_id=s.school_id AND e.tenant_id=s.tenant_id \
         RETURN s, count(DISTINCT e) AS enrolledCount"
    )
    .param("id", section_id.to_string())
    .param("name", name.unwrap_or(""))
    .param("email", email.unwrap_or(""))
    .param("now", now.to_rfc3339());
    let rs = execute(
        graph,
        actor,
        &[SECTION_MANAGE],
        Resource::Section(section_id),
        q,
        Some(("section.homeroom.set", section_id)),
        None,
    )
    .await?;
    if let Some(row) = rs.into_iter().next() {
        let node: Node = row
            .get("s")
            .map_err(|e| RepositoryError::DbError(e.to_string()))?;
        let cnt = row.get::<i64>("enrolledCount").unwrap_or(0);
        return Ok(map_node_to_section(node, cnt));
    }
    Err(RepositoryError::NotFound)
}

pub async fn set_section_status(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    status: &str,
) -> Result<Section, RepositoryError> {
    if !is_valid_section_status(status) {
        return Err(invalid());
    }
    let now = Utc::now();
    let q = query(
        "MATCH (s:Section {section_id: $id}) \
         SET s.status = $status, s.updated_at = datetime($now) \
         RETURN s",
    )
    .param("id", section_id.to_string())
    .param("status", status.to_string())
    .param("now", now.to_rfc3339());
    let rs = execute(
        graph,
        actor,
        &[SECTION_MANAGE],
        Resource::Section(section_id),
        q,
        Some(("section.status.set", section_id)),
        None,
    )
    .await?;
    if let Some(row) = rs.into_iter().next() {
        let node: Node = row
            .get("s")
            .map_err(|e| RepositoryError::DbError(e.to_string()))?;
        return Ok(map_node_to_section(node, 0));
    }
    Err(RepositoryError::NotFound)
}

/// Assigns a set of EnrolledStudents to a Section. Removes any existing
/// `[:ENROLLED_IN]` edges from each student first so a kid is never in
/// two sections at once. Returns the number of successfully assigned
/// students. Every requested student must have a current enrollment in the
/// same school, tenant and academic context; otherwise the batch rolls back.
pub async fn assign_students(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    applicant_student_ids: &[String],
) -> Result<i64, RepositoryError> {
    if !admin_boundary::ids_valid(applicant_student_ids, 200) {
        return Err(invalid());
    }
    let now = Utc::now();
    // The year in this class is recorded for the Learning pathway (`enrolment_history`) in the same transaction.
    let q = query(&format!(
        "MATCH (sec:Section {{section_id: $section_id}}) \
         UNWIND $ids AS appId \
         MATCH (s:Student {{studentId: appId}})-[:ENROLLED_AS]->(e:EnrolledStudent) \
         OPTIONAL MATCH (e)-[old:ENROLLED_IN]->(previous:Section) \
         FOREACH (_ IN CASE WHEN previous IS NOT NULL AND previous <> sec THEN [1] ELSE [] END | \
           CREATE (e)-[:HAS_SECTION_TRANSFER]->(:SISSectionTransfer {{ \
             id:randomUUID(), student_id:s.studentId, enrolled_student_id:e.student_id, \
             tenant_id:sec.tenant_id, school_id:sec.school_id, academic_year:sec.academic_year, \
             year_group:sec.year_group, previous_id:previous.section_id, previous_name:previous.name, \
             section_id:sec.section_id, section_name:sec.name, staff_member_id:$actor, occurred_at:datetime($now)}})) \
         FOREACH (_ IN CASE WHEN previous <> sec THEN [1] ELSE [] END | DELETE old) \
         MERGE (e)-[r:ENROLLED_IN]->(sec) \
         ON CREATE SET r.assigned_at = datetime($now) \
         {} \
         SET sec.updated_at = datetime($now) \
         RETURN count(DISTINCT e) AS assigned",
        crate::enrolment_history::record("roster")
    ))
    .param("section_id", section_id.to_string())
    .param("ids", applicant_student_ids.to_vec())
    .param("now", now.to_rfc3339());
    let rs = execute(
        graph,
        actor,
        &[ENROLMENT_MANAGE],
        Resource::Section(section_id),
        q,
        Some(("section.assign", section_id)),
        Some((applicant_student_ids, false)),
    )
    .await?;
    if let Some(row) = rs.into_iter().next() {
        return Ok(row.get::<i64>("assigned").unwrap_or(0));
    }
    Ok(0)
}

#[derive(Clone, serde::Serialize, ToSchema)]
#[allow(non_snake_case)]
pub struct SectionMemberRow {
    pub applicantStudentId: String,
    pub studentNumber: String,
    pub fullName: String,
    pub yearGroup: Option<String>,
    pub parentName: String,
    pub parentEmail: String,
    pub guardianName: Option<String>,
    pub imported: bool,
}

#[derive(Clone, serde::Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlacementCandidate {
    applicant_student_id: String,
    student_number: String,
    full_name: String,
    current_class_name: Option<String>,
}

/// Use the placement guard here too. An unassigned child has no section to fan out from.
pub async fn placement_candidates(
    graph: &Graph, actor: &AdminActor, id: &str,
) -> Result<Vec<PlacementCandidate>, RepositoryError> {
    let child = admin_boundary::placement_rule();
    let q = query(&format!(
        "MATCH(sec:Section {{section_id:$id,status:'active'}}) \
         MATCH (s:Student)-[:ENROLLED_AS]->(e:EnrolledStudent {{school_id:sec.school_id,tenant_id:sec.tenant_id,status:'active'}}) \
         WHERE {child} AND NOT (e)-[:ENROLLED_IN]->(sec) \
         OPTIONAL MATCH (e)-[:ENROLLED_IN]->(previous:Section) \
         RETURN DISTINCT s.studentId AS student, e.student_number AS number, s.fullName AS name, previous.name AS currentClass \
         ORDER BY name, student"
    )).param("id", id);
    let rows = execute(graph, actor, &[ENROLMENT_MANAGE], Resource::Section(id), q, None, None).await?;
    rows.into_iter().map(|row| Ok(PlacementCandidate {
        applicant_student_id: row.get("student").map_err(|_| invalid())?,
        student_number: row.get("number").map_err(|_| invalid())?,
        full_name: row.get("name").map_err(|_| invalid())?,
        current_class_name: row.get("currentClass").ok(),
    })).collect()
}

pub async fn list_section_members(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
) -> Result<Vec<SectionMemberRow>, RepositoryError> {
    let q = query(&format!(
        "MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(sec:Section {{section_id: $id}}) \
         MATCH (s:Student)-[:ENROLLED_AS]->(e) WHERE {CHILD} \
         OPTIONAL MATCH (l:Lead)-[:HAS_STUDENT]->(s) WHERE $contacts \
         OPTIONAL MATCH (s)-[:HAS_GUARDIAN]->(guardian:Guardian) WHERE $administrator AND guardian.school_id=sec.school_id AND guardian.tenant_id=sec.tenant_id \
         WITH s, e, l, guardian ORDER BY guardian.position, guardian.guardian_id \
         WITH s, e, l, head(collect(guardian.full_name)) AS guardianName \
         RETURN \
           guardianName, coalesce(s.applicantStatus='imported',false) AS imported, \
           s.studentId AS applicantStudentId, \
           e.student_number AS studentNumber, \
           s.fullName AS fullName, \
           e.year_group AS yearGroup, \
           coalesce(l.parent_name, '') AS parentName, \
           coalesce(l.email, '') AS parentEmail \
         ORDER BY s.fullName"
    ))
    .param("id", section_id.to_string());
    let rs = execute(graph, actor, CLASS_READ, Resource::Section(section_id), q, None, None).await?;
    let mut out = Vec::new();
    for row in rs {
        out.push(SectionMemberRow {
            guardianName: row.get("guardianName").ok(),
            imported: row.get("imported").unwrap_or(false),
            applicantStudentId: row.get::<String>("applicantStudentId").unwrap_or_default(),
            studentNumber: row.get::<String>("studentNumber").unwrap_or_default(),
            fullName: row.get::<String>("fullName").unwrap_or_default(),
            yearGroup: row
                .get::<String>("yearGroup")
                .ok()
                .filter(|s| !s.is_empty()),
            parentName: row.get::<String>("parentName").unwrap_or_default(),
            parentEmail: row.get::<String>("parentEmail").unwrap_or_default(),
        });
    }
    Ok(out)
}

/// A Parent of a class member who linked a Block Identity DID from the Parent app. The
/// presentation is stored unverified; the reader verifies it before using `did`.
#[derive(Clone, serde::Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlockIdentityParentRow {
    pub parent_user_id: String,
    pub parent_name: String,
    pub did: String,
    pub verifiable_presentation: String,
    /// Block Identity's id for this Parent in the asked org (`orgDid`), once the portal linked them.
    pub parent_ref: Option<String>,
    /// Linked to this student in that org with the DID above (false after a new wallet DID).
    pub linked: bool,
    /// Blocked from parent gate passes in that org.
    pub blocked: bool,
}

/// Gate access (Owners and school admins only, by role: no capability grants it): the linked
/// DIDs of `student`'s eligible Parents, only while the student is an active member of the class,
/// with what the portal recorded for Block Identity org `org_did` (empty: nothing recorded).
pub async fn list_block_identity_parents(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    student_id: &str,
    org_did: &str,
) -> Result<Vec<BlockIdentityParentRow>, RepositoryError> {
    let eligible = crate::school_portal::repository::PARENT_ELIGIBLE;
    let q = query(&format!(
        "MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(sec:Section {{section_id: $id}}) \
         MATCH (s:Student {{studentId: $student}})-[:ENROLLED_AS]->(e) WHERE {CHILD} \
         MATCH (u:User)-[:HAS_APPLICATION]->(l:Lead)-[:HAS_STUDENT]->(s) WHERE {eligible} \
         MATCH (u)-[:HAS_BLOCK_IDENTITY]->(b:ParentBlockIdentity) \
         OPTIONAL MATCH (u)-[:HAS_PARENT_GATE]->(g:ParentGate {{org_did: $org}}) \
         WITH u, b, g, [n IN collect(DISTINCT l.parent_name) WHERE coalesce(n, '') <> ''] AS names \
         RETURN u.id AS parentUserId, coalesce(names[0], '') AS parentName, b.did AS did, \
           b.presentation AS presentation, g.parent_ref AS parentRef, \
           coalesce(g.blocked, false) AS blocked, \
           ($student + ' ' + b.did) IN coalesce(g.links, []) AS linked ORDER BY parentName, did LIMIT 10"
    ))
    .param("id", section_id.to_string())
    .param("student", student_id.to_string())
    .param("org", org_did.to_string());
    let rs = execute(graph, actor, &[], Resource::Section(section_id), q, None, None).await?;
    Ok(rs
        .into_iter()
        .filter_map(|row| {
            Some(BlockIdentityParentRow {
                parent_user_id: row.get("parentUserId").ok()?,
                parent_name: row.get("parentName").unwrap_or_default(),
                did: row.get("did").ok()?,
                verifiable_presentation: row.get("presentation").ok()?,
                parent_ref: row.get("parentRef").ok(),
                linked: row.get("linked").unwrap_or_default(),
                blocked: row.get("blocked").unwrap_or_default(),
            })
        })
        .collect())
}

/// What the portal just did on Block Identity for one Parent of one student.
pub enum ParentGateChange {
    /// Linked to the student with this wallet DID.
    Linked(String),
    Unlinked,
    Blocked(bool),
}

/// Gate access write after a Block Identity link, unlink, block or unblock: keeps the Parent's
/// `parentRef` per org (`(:User)-[:HAS_PARENT_GATE]->(:ParentGate {org_did})`), the students linked
/// with which DID (`links`: "studentId did"), and the blocked flag. Same scope as the read; the
/// Parent must be an eligible Parent of the student, else FORBIDDEN.
#[allow(clippy::too_many_arguments)]
pub async fn save_parent_gate(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    student_id: &str,
    parent_user_id: &str,
    org_did: &str,
    parent_ref: &str,
    change: ParentGateChange,
) -> Result<(), RepositoryError> {
    let eligible = crate::school_portal::repository::PARENT_ELIGIBLE;
    let others = "[x IN g.links WHERE NOT x STARTS WITH $student + ' ']";
    let (set, action, did) = match change {
        ParentGateChange::Linked(did) => (format!("g.links={others}+($student+' '+$did)"), "block_identity.parent_linked", did),
        ParentGateChange::Unlinked => (format!("g.links={others}"), "block_identity.parent_unlinked", String::new()),
        ParentGateChange::Blocked(true) => ("g.blocked=true".into(), "block_identity.parent_blocked", String::new()),
        ParentGateChange::Blocked(false) => ("g.blocked=false".into(), "block_identity.parent_unblocked", String::new()),
    };
    // Locking the Parent first makes concurrent writes for one Parent MERGE one ParentGate per org.
    let q = query(&format!(
        "OPTIONAL MATCH (u:User {{id: $parent}})-[:HAS_APPLICATION]->(l:Lead)-[:HAS_STUDENT]->(:Student {{studentId: $student}}) \
         WHERE {eligible} WITH DISTINCT u \
         FOREACH (_ IN CASE WHEN u IS NULL THEN [] ELSE [1] END | SET u.id = u.id \
           MERGE (u)-[:HAS_PARENT_GATE]->(g:ParentGate {{org_did: $org}}) \
           ON CREATE SET g.links = [], g.blocked = false, g.created_at = datetime() \
           SET g.parent_ref = $ref, g.updated_at = datetime(), {set}) \
         RETURN CASE WHEN u IS NULL THEN 0 ELSE 1 END AS n"
    ))
    .param("parent", parent_user_id.to_string())
    .param("student", student_id.to_string())
    .param("org", org_did.to_string())
    .param("ref", parent_ref.to_string())
    .param("did", did);
    let students = [student_id.to_string()];
    let action = Some((action, section_id));
    execute(graph, actor, &[], Resource::Section(section_id), q, action, Some((&students, true))).await?;
    Ok(())
}

/// Parent-facing: find Sections (plus parent-friendly context) for every
/// kid an authed parent owns. Returns one row per kid that IS assigned;
/// kids without an ENROLLED_IN edge are not in the response.
#[derive(Clone, serde::Serialize, ToSchema)]
#[allow(non_snake_case)]
pub struct ParentSectionRow {
    pub applicantStudentId: String,
    pub studentName: String,
    pub studentNumber: String,
    pub sectionId: String,
    pub sectionName: String,
    pub yearGroup: String,
    pub academicYear: String,
    pub schoolId: String,
    pub homeroomTeacherName: Option<String>,
    pub homeroomTeacherEmail: Option<String>,
    /// The year the child joined the school and the year it finishes it, stored when it was placed.
    pub entryYear: Option<i64>,
    pub graduationYear: Option<i64>,
}

pub async fn list_parent_sections(
    graph: &Graph,
    lead_ids: &[String],
    principal: &str,
) -> Result<Vec<ParentSectionRow>, RepositoryError> {
    let q = query(&format!(
        "{} AND l.lead_id IN $lead_ids WITH DISTINCT u,l,s \
         MATCH(s)-[:ENROLLED_AS]->(e:EnrolledStudent)-[:ENROLLED_IN]->(sec:Section) \
         OPTIONAL MATCH (homeroom:StaffMember {{id:sec.homeroom_staff_member_id,membershipStatus:'ACTIVE'}}) \
         WHERE 'teacher' IN coalesce(homeroom.roles,[]) AND sec.status='active' AND e.status='active' \
           AND e.school_id=sec.school_id AND e.tenant_id=sec.tenant_id \
           AND sec.school_id IN coalesce(homeroom.schoolIds,[]) AND sec.tenant_id IN coalesce(homeroom.tenantIds,[]) \
         RETURN \
           s.studentId AS applicantStudentId, \
           s.fullName AS studentName, \
           e.student_number AS studentNumber, \
           sec.section_id AS sectionId, \
           sec.name AS sectionName, \
           sec.year_group AS yearGroup, \
           sec.academic_year AS academicYear, \
           sec.school_id AS schoolId, \
           CASE WHEN homeroom IS NULL THEN null \
                WHEN trim(coalesce(sec.homeroom_teacher_name,'')) <> '' \
                  AND toLower(coalesce(sec.homeroom_teacher_email,'')) = toLower(coalesce(homeroom.primaryEmail, homeroom.email, '')) \
                  THEN trim(sec.homeroom_teacher_name) \
                ELSE coalesce(homeroom.displayName, homeroom.fullName) END AS homeroomTeacherName, \
           coalesce(homeroom.primaryEmail, homeroom.email) AS homeroomTeacherEmail, \
           e.entry_year AS entryYear, e.graduation_year AS graduationYear \
         ORDER BY s.fullName", crate::school_portal::repository::PARENT
    ))
    .param("lead_ids", lead_ids.to_vec()).param("sub",principal);
    let mut rs = graph.execute(q).await.map_err(|e| RepositoryError::DbError(e.to_string()))?;
    let mut out = Vec::new();
    while let Some(row) = rs.next().await.map_err(|e| RepositoryError::DbError(e.to_string()))? {
        out.push(ParentSectionRow {
            applicantStudentId: row.get::<String>("applicantStudentId").unwrap_or_default(),
            studentName: row.get::<String>("studentName").unwrap_or_default(),
            studentNumber: row.get::<String>("studentNumber").unwrap_or_default(),
            sectionId: row.get::<String>("sectionId").unwrap_or_default(),
            sectionName: row.get::<String>("sectionName").unwrap_or_default(),
            yearGroup: row.get::<String>("yearGroup").unwrap_or_default(),
            academicYear: row.get::<String>("academicYear").unwrap_or_default(),
            schoolId: row.get::<String>("schoolId").unwrap_or_default(),
            homeroomTeacherName: row.get::<String>("homeroomTeacherName").ok().filter(|s| !s.is_empty()),
            homeroomTeacherEmail: row.get::<String>("homeroomTeacherEmail").ok().filter(|s| !s.is_empty()),
            entryYear: row.get::<i64>("entryYear").ok(),
            graduationYear: row.get::<i64>("graduationYear").ok(),
        });
    }
    Ok(out)
}

// ---- Attendance ------------------------------------------------------------

use crate::models::attendance_model::{is_valid_attendance_status, AttendanceRecord};

#[derive(Clone, Debug, Deserialize)]
pub struct BulkAttendanceEntry {
    pub applicant_student_id: String,
    pub status: String,
    pub notes: Option<String>,
}

// Caller has already restricted s to the authenticated family. Preserve the school and class
// of each historical record for both /me/attendance and the Parent arrival/departure times.
pub(crate) const PARENT_ATTENDANCE: &str = "MATCH (s)-[:ENROLLED_AS]->(e:EnrolledStudent {status:'active'})-[:ENROLLED_IN]->(current:Section) \
         MATCH (r:AttendanceRecord {applicant_student_id:s.studentId}) \
         MATCH (sec:Section {section_id:r.section_id,school_id:e.school_id,tenant_id:e.tenant_id}) \
         WHERE current.school_id=e.school_id AND current.tenant_id=e.tenant_id AND (sec=current OR EXISTS { \
           MATCH (e)-[:HAS_SECTION_TRANSFER]->(move:SISSectionTransfer {student_id:s.studentId, enrolled_student_id:e.student_id, \
             school_id:e.school_id,tenant_id:e.tenant_id,previous_id:sec.section_id}) \
         } OR EXISTS { MATCH (h:SISEnrollmentHandover {id:e.handover_id,student_id:s.studentId,version:1, \
           school_id:e.school_id,tenant_id:e.tenant_id,enrolled_student_id:e.student_id,section_id:sec.section_id}) })";

pub(crate) const ATTENDANCE_PERIOD: &str = include_str!("sis_repository/attendance_period.cypher");

/// Upserts attendance for a set of students on one date. Idempotent —
/// MERGE keyed on (section_id, applicant_student_id, date) so replaying
/// the same call corrects instead of duplicating. Invalid or foreign entries
/// reject the entire batch; no partial writes or audit are committed.
pub async fn upsert_attendance_batch(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    date: &str,
    entries: &[BulkAttendanceEntry],
) -> Result<i64, RepositoryError> {
    if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() || date.len() != 10 {
        return Err(invalid());
    }
    let requested_ids: Vec<String> = entries
        .iter()
        .map(|e| e.applicant_student_id.clone())
        .collect();
    if !admin_boundary::ids_valid(&requested_ids, 500)
        || !entries.iter().all(|e| {
            is_valid_attendance_status(&e.status)
                && e.notes.as_ref().map_or(true, |n| n.len() <= 2000)
        })
    {
        return Err(invalid());
    }
    let valid: Vec<_> = entries.iter().collect();
    let ids: Vec<String> = valid
        .iter()
        .map(|e| e.applicant_student_id.clone())
        .collect();
    let statuses: Vec<String> = valid.iter().map(|e| e.status.clone()).collect();
    let notes: Vec<Option<String>> = valid.iter().map(|e| e.notes.clone()).collect();

    let q = query(
        &"MATCH (sec:Section {section_id: $section_id}) \
         UNWIND range(0, size($ids) - 1) AS i \
         WITH sec, $ids[i] AS sid, $statuses[i] AS st, $notes[i] AS nt \
         MATCH (s:Student {studentId: sid})-[:ENROLLED_AS]->(e:EnrolledStudent)-[:ENROLLED_IN]->(sec) \
         WITH *, $date AS attendanceDay \
         /*ATTENDANCE_PERIOD*/ \
         MERGE (r:AttendanceRecord { \
            section_id: $section_id, \
            applicant_student_id: sid, \
            date: $date \
         }) \
         ON CREATE SET r.record_id = 'ATT-' + randomUUID() \
         SET r.status = st, \
             r.notes = coalesce(nt, r.notes), \
             r.recorded_at = datetime(), \
             r.recorded_by = $by \
         MERGE (s)-[:HAS_ATTENDANCE]->(r) \
         RETURN count(DISTINCT r) AS n".replace("/*ATTENDANCE_PERIOD*/", ATTENDANCE_PERIOD)
    )
    .param("section_id", section_id.to_string())
    .param("date", date.to_string())
    .param("ids", ids.clone())
    .param("statuses", statuses)
    .param("notes", notes)
    .param("by", actor.staff.clone());

    let rs = execute(
        graph,
        actor,
        &[RECORDS_MANAGE],
        Resource::Section(section_id),
        q,
        Some(("attendance.recorded", section_id)),
        Some((&ids, true)),
    )
    .await?;
    if let Some(row) = rs.into_iter().next() {
        return Ok(row.get::<i64>("n").unwrap_or(0));
    }
    Ok(0)
}

/// Roster view for one date. Returns one row per student currently
/// assigned to the section, with their attendance status if recorded
/// (None if not yet). Lets the admin UI render the full section as a
/// checklist and pre-fill known statuses.
#[derive(Clone, Serialize, utoipa::ToSchema)]
#[allow(non_snake_case)]
pub struct AttendanceRosterRow {
    pub applicantStudentId: String,
    pub studentNumber: String,
    pub fullName: String,
    pub status: Option<String>,
    pub notes: Option<String>,
    pub recordedAt: Option<String>,
    pub recordedBy: Option<String>,
}

pub async fn list_attendance_for_date(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    date: &str,
) -> Result<Vec<AttendanceRosterRow>, RepositoryError> {
    if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() || date.len() != 10 {
        return Err(invalid());
    }
    let q = query(&format!(
        "MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(sec:Section {{section_id: $section_id}}) \
         MATCH (s:Student)-[:ENROLLED_AS]->(e) WHERE {CHILD} \
         OPTIONAL MATCH (r:AttendanceRecord {{section_id: $section_id, applicant_student_id: s.studentId, date: $date}}) \
         RETURN \
           s.studentId AS applicantStudentId, \
           e.student_number AS studentNumber, \
           s.fullName AS fullName, \
           r.status AS status, \
           r.notes AS notes, \
           toString(r.recorded_at) AS recordedAt, \
           r.recorded_by AS recordedBy \
         ORDER BY s.fullName"
    ))
    .param("section_id", section_id.to_string())
    .param("date", date.to_string());
    let rs = execute(graph, actor, &[RECORDS_MANAGE], Resource::Section(section_id), q, None, None).await?;
    let mut out = Vec::new();
    for row in rs {
        out.push(AttendanceRosterRow {
            applicantStudentId: row.get::<String>("applicantStudentId").unwrap_or_default(),
            studentNumber: row.get::<String>("studentNumber").unwrap_or_default(),
            fullName: row.get::<String>("fullName").unwrap_or_default(),
            status: row.get::<String>("status").ok().filter(|s| !s.is_empty()),
            notes: row.get::<String>("notes").ok().filter(|s| !s.is_empty()),
            recordedAt: row
                .get::<String>("recordedAt")
                .ok()
                .filter(|s| !s.is_empty() && s != "null"),
            recordedBy: row
                .get::<String>("recordedBy")
                .ok()
                .filter(|s| !s.is_empty()),
        });
    }
    Ok(out)
}

/// Parent-scoped attendance window — returns records across all
/// sections the given leads' kids belong to, for a date range.
#[derive(Clone, Serialize, utoipa::ToSchema)]
#[allow(non_snake_case)]
pub struct ParentAttendanceRow {
    pub applicantStudentId: String,
    pub studentName: String,
    pub sectionName: String,
    pub date: String,
    pub status: String,
}

pub async fn list_attendance_for_parent(
    graph: &Graph,
    lead_ids: &[String],
    principal: &str,
    from_date: &str,
    to_date: &str,
) -> Result<Vec<ParentAttendanceRow>, RepositoryError> {
    // Same Parent rule as /me/sections: only a verified parent's own children.
    let q = query(&format!(
        "{} AND l.lead_id IN $lead_ids WITH DISTINCT l, s \
         {PARENT_ATTENDANCE} \
         WITH DISTINCT s, e, sec, r, r.date AS attendanceDay \
         WHERE r.date >= $from AND r.date <= $to \
         /*ATTENDANCE_PERIOD*/ \
         RETURN \
           s.studentId AS applicantStudentId, \
           s.fullName AS studentName, \
           sec.name AS sectionName, \
           r.date AS date, \
           r.status AS status \
         ORDER BY r.date DESC, s.fullName",
        crate::school_portal::repository::PARENT
    ).replace("/*ATTENDANCE_PERIOD*/", ATTENDANCE_PERIOD))
    .param("lead_ids", lead_ids.to_vec())
    .param("sub", principal)
    .param("from", from_date.to_string())
    .param("to", to_date.to_string());
    let mut rs = graph.execute(q).await.map_err(|e| RepositoryError::DbError(e.to_string()))?;
    let mut out = Vec::new();
    while let Some(row) = rs.next().await.map_err(|e| RepositoryError::DbError(e.to_string()))? {
        out.push(ParentAttendanceRow {
            applicantStudentId: row.get::<String>("applicantStudentId").unwrap_or_default(),
            studentName: row.get::<String>("studentName").unwrap_or_default(),
            sectionName: row.get::<String>("sectionName").unwrap_or_default(),
            date: row.get::<String>("date").unwrap_or_default(),
            status: row.get::<String>("status").unwrap_or_default(),
        });
    }
    Ok(out)
}

// Kept around so AttendanceRecord isn't flagged as unused while we
// grow the domain. Next patch will surface individual records to
// admins for correction after initial roll-call.
#[allow(dead_code)]
fn _keep_attendance_model_import(r: AttendanceRecord) -> AttendanceRecord {
    r
}

// ---- end attendance -------------------------------------------------------

// ---- Grades --------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
pub struct BulkGradeEntry {
    pub applicant_student_id: String,
    pub score: f64,
    pub max_score: f64,
    pub notes: Option<String>,
}

/// Upsert grades for a set of students against one (subject, term).
/// Same idempotency pattern as attendance — MERGE keyed on (section,
/// student, subject, term). Score range validated at the handler;
/// repository only requires max_score > 0.
pub async fn upsert_grades_batch(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    subject: &str,
    term: &str,
    entries: &[BulkGradeEntry],
) -> Result<i64, RepositoryError> {
    if subject.trim().is_empty()
        || term.trim().is_empty()
        || subject.len() > 128
        || term.len() > 128
    {
        return Err(invalid());
    }
    let requested_ids: Vec<String> = entries
        .iter()
        .map(|e| e.applicant_student_id.clone())
        .collect();
    if !admin_boundary::ids_valid(&requested_ids, 500)
        || !entries.iter().all(|e| {
            e.score.is_finite()
                && e.max_score.is_finite()
                && e.max_score > 0.0
                && e.score >= 0.0
                && e.score <= e.max_score
                && e.notes.as_ref().map_or(true, |n| n.len() <= 2000)
        })
    {
        return Err(invalid());
    }
    let valid: Vec<_> = entries.iter().collect();
    let ids: Vec<String> = valid
        .iter()
        .map(|e| e.applicant_student_id.clone())
        .collect();
    let scores: Vec<f64> = valid.iter().map(|e| e.score).collect();
    let maxes: Vec<f64> = valid.iter().map(|e| e.max_score).collect();
    let notes: Vec<Option<String>> = valid.iter().map(|e| e.notes.clone()).collect();

    let q = query(
        "MATCH (sec:Section {section_id: $section_id}) \
         UNWIND range(0, size($ids) - 1) AS i \
         WITH sec, $ids[i] AS sid, $scores[i] AS sc, $maxes[i] AS ms, $notes[i] AS nt \
         MATCH (s:Student {studentId: sid})-[:ENROLLED_AS]->(e:EnrolledStudent)-[:ENROLLED_IN]->(sec) \
         MERGE (g:GradeEntry { \
            section_id: $section_id, applicant_student_id: sid, \
            subject: $grade_subject, term: $term \
         }) \
         ON CREATE SET g.entry_id = 'GRD-' + randomUUID() \
         SET g.score = sc, g.max_score = ms, g.notes = coalesce(nt, g.notes), \
             g.recorded_at = datetime(), g.recorded_by = $by \
         MERGE (s)-[:HAS_GRADE]->(g) \
         RETURN count(DISTINCT g) AS n"
    )
    .param("section_id", section_id.to_string())
    .param("grade_subject", subject.to_string())
    .param("term", term.to_string())
    .param("ids", ids.clone())
    .param("scores", scores)
    .param("maxes", maxes)
    .param("notes", notes)
    .param("by", actor.staff.clone());

    let rs = execute(
        graph,
        actor,
        &[RECORDS_MANAGE],
        Resource::Section(section_id),
        q,
        Some(("grades.recorded", section_id)),
        Some((&ids, true)),
    )
    .await?;
    if let Some(row) = rs.into_iter().next() {
        return Ok(row.get::<i64>("n").unwrap_or(0));
    }
    Ok(0)
}

#[derive(Clone, Serialize, utoipa::ToSchema)]
#[allow(non_snake_case)]
pub struct GradeRosterRow {
    pub applicantStudentId: String,
    pub studentNumber: String,
    pub fullName: String,
    pub score: Option<f64>,
    pub maxScore: Option<f64>,
    pub recordedAt: Option<String>,
    pub recordedBy: Option<String>,
}

pub async fn list_grades_for_subject_term(
    graph: &Graph,
    actor: &AdminActor,
    section_id: &str,
    subject: &str,
    term: &str,
) -> Result<Vec<GradeRosterRow>, RepositoryError> {
    if subject.trim().is_empty()
        || term.trim().is_empty()
        || subject.len() > 128
        || term.len() > 128
    {
        return Err(invalid());
    }
    let q = query(&format!(
        "MATCH (e:EnrolledStudent)-[:ENROLLED_IN]->(sec:Section {{section_id: $section_id}}) \
         MATCH (s:Student)-[:ENROLLED_AS]->(e) WHERE {CHILD} \
         OPTIONAL MATCH (g:GradeEntry {{ \
            section_id: $section_id, applicant_student_id: s.studentId, \
            subject: $grade_subject, term: $term \
         }}) \
         RETURN \
           s.studentId AS applicantStudentId, \
           e.student_number AS studentNumber, \
           s.fullName AS fullName, \
           g.score AS score, \
           g.max_score AS maxScore, \
           toString(g.recorded_at) AS recordedAt, \
           g.recorded_by AS recordedBy \
         ORDER BY s.fullName"
    ))
    .param("section_id", section_id.to_string())
    .param("grade_subject", subject.to_string())
    .param("term", term.to_string());
    let rs = execute(graph, actor, &[RECORDS_MANAGE], Resource::Section(section_id), q, None, None).await?;
    let mut out = Vec::new();
    for row in rs {
        out.push(GradeRosterRow {
            applicantStudentId: row.get::<String>("applicantStudentId").unwrap_or_default(),
            studentNumber: row.get::<String>("studentNumber").unwrap_or_default(),
            fullName: row.get::<String>("fullName").unwrap_or_default(),
            score: row.get::<f64>("score").ok(),
            maxScore: row.get::<f64>("maxScore").ok(),
            recordedAt: row
                .get::<String>("recordedAt")
                .ok()
                .filter(|s| !s.is_empty() && s != "null"),
            recordedBy: row
                .get::<String>("recordedBy")
                .ok()
                .filter(|s| !s.is_empty()),
        });
    }
    Ok(out)
}

#[derive(Clone, Serialize, utoipa::ToSchema)]
#[allow(non_snake_case)]
pub struct ParentGradeRow {
    pub applicantStudentId: String,
    pub studentName: String,
    pub sectionName: String,
    pub subject: String,
    pub term: String,
    pub score: f64,
    pub maxScore: f64,
    pub recordedAt: String,
}

pub async fn list_grades_for_parent(
    graph: &Graph,
    lead_ids: &[String],
    principal: &str,
) -> Result<Vec<ParentGradeRow>, RepositoryError> {
    // Same Parent rule as /me/sections: only a verified parent's own children.
    let q = query(&format!(
        "{} AND l.lead_id IN $lead_ids WITH DISTINCT l, s \
         MATCH (s)-[:ENROLLED_AS]->(e:EnrolledStudent {{status:'active'}})-[:ENROLLED_IN]->(current:Section) \
         MATCH (g:GradeEntry {{applicant_student_id:s.studentId}}) \
         MATCH (sec:Section {{section_id:g.section_id,school_id:e.school_id,tenant_id:e.tenant_id}}) \
         WHERE current.school_id=e.school_id AND current.tenant_id=e.tenant_id AND (sec=current OR EXISTS {{ \
           MATCH (e)-[:HAS_SECTION_TRANSFER]->(move:SISSectionTransfer {{student_id:s.studentId, enrolled_student_id:e.student_id, \
             school_id:e.school_id,tenant_id:e.tenant_id,previous_id:sec.section_id}}) \
         }} OR EXISTS {{ MATCH (h:SISEnrollmentHandover {{id:e.handover_id,student_id:s.studentId,version:1, \
           school_id:e.school_id,tenant_id:e.tenant_id,enrolled_student_id:e.student_id,section_id:sec.section_id}}) }}) \
         WITH DISTINCT s, sec, g \
         RETURN \
           s.studentId AS applicantStudentId, \
           s.fullName AS studentName, \
           sec.name AS sectionName, \
           g.subject AS subject, \
           g.term AS term, \
           g.score AS score, \
           g.max_score AS maxScore, \
           toString(g.recorded_at) AS recordedAt \
         ORDER BY g.recorded_at DESC, s.fullName",
        crate::school_portal::repository::PARENT
    ))
    .param("lead_ids", lead_ids.to_vec())
    .param("sub", principal);
    let mut rs = graph.execute(q).await.map_err(|e| RepositoryError::DbError(e.to_string()))?;
    let mut out = Vec::new();
    while let Some(row) = rs.next().await.map_err(|e| RepositoryError::DbError(e.to_string()))? {
        out.push(ParentGradeRow {
            applicantStudentId: row.get::<String>("applicantStudentId").unwrap_or_default(),
            studentName: row.get::<String>("studentName").unwrap_or_default(),
            sectionName: row.get::<String>("sectionName").unwrap_or_default(),
            subject: row.get::<String>("subject").unwrap_or_default(),
            term: row.get::<String>("term").unwrap_or_default(),
            score: row.get::<f64>("score").unwrap_or(0.0),
            maxScore: row.get::<f64>("maxScore").unwrap_or(0.0),
            recordedAt: row.get::<String>("recordedAt").unwrap_or_default(),
        });
    }
    Ok(out)
}

// ---- end grades -----------------------------------------------------------

fn map_node_to_section(node: Node, enrolled_count: i64) -> Section {
    Section {
        sectionId: node.get::<String>("section_id").unwrap_or_default(),
        tenantId: node.get::<String>("tenant_id").unwrap_or_default(),
        schoolId: node.get::<String>("school_id").unwrap_or_default(),
        name: node.get::<String>("name").unwrap_or_default(),
        yearGroup: node.get::<String>("year_group").unwrap_or_default(),
        academicYear: node.get::<String>("academic_year").unwrap_or_default(),
        gradeCode: node.get::<String>("grade_code").ok().filter(|s| !s.is_empty()),
        academicYearCode: node
            .get::<String>("academic_year_code")
            .ok()
            .filter(|s| !s.is_empty()),
        status: node
            .get::<String>("status")
            .unwrap_or_else(|_| SECTION_STATUS_ACTIVE.to_string()),
        enrolledCount: enrolled_count,
        homeroomTeacherName: node
            .get::<String>("homeroom_teacher_name")
            .ok()
            .filter(|s| !s.is_empty()),
        homeroomTeacherEmail: node
            .get::<String>("homeroom_teacher_email")
            .ok()
            .filter(|s| !s.is_empty()),
        homeroomTeacherLinked: node
            .get::<String>("homeroom_staff_member_id")
            .map_or(false, |id| !id.is_empty()),
        createdAt: parse_dt(node.get::<String>("created_at").ok()),
        updatedAt: parse_dt(node.get::<String>("updated_at").ok()),
    }
}

fn parse_dt(val: Option<String>) -> chrono::DateTime<chrono::Utc> {
    val.and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
        .map(|d| d.with_timezone(&chrono::Utc))
        .unwrap_or_else(chrono::Utc::now)
}

/// The schools of `tenant` an Owner or school administrator manages, with the tenant's registry status
/// (bulk import, ADR 0029 T6). `None` for an unknown tenant or a caller with no school there.
pub async fn administered_schools(
    graph: &Graph,
    actor: &AdminActor,
    tenant: &str,
) -> Result<Option<(String, Vec<String>)>, RepositoryError> {
    let q = admin_boundary::parameters(query(&format!(
        "{} WITH a MATCH (t:Tenant {{tenant_id:$tenant}})<-[:BELONGS_TO_TENANT]-(school:School {{tenant_id:$tenant}}) \
         WHERE coalesce(school.school_id,'')<>'' AND NOT EXISTS {{MATCH(other:School {{school_id:school.school_id}}) WHERE other<>school}} \
         AND (('owner' IN coalesce(a.roles,[]) AND {}) OR (school.school_id IN coalesce(a.schoolIds,[]) AND school.tenant_id IN coalesce(a.tenantIds,[]))) \
         WITH t, school ORDER BY school.school_id RETURN t.status AS status, collect(school.school_id) AS schools",
        admin_boundary::ACTOR,
        crate::tenancy::unscoped_in!("a", "school.tenant_id"),
    )), actor)
    .param("tenant", tenant);
    let mut rows = graph.execute(q).await.map_err(|e| RepositoryError::DbError(e.to_string()))?;
    let Some(row) = rows.next().await.map_err(|e| RepositoryError::DbError(e.to_string()))? else {
        return Ok(None);
    };
    Ok(Some((row.get("status").unwrap_or_default(), row.get("schools").unwrap_or_default())))
}

/// A Student who joins without an admission (bulk import): biodata already checked by the biodata rules.
pub struct ImportedStudent<'a> {
    pub tenant_id: &'a str,
    pub school_id: &'a str,
    pub class_id: &'a str,
    pub full_name: &'a str,
    pub date_of_birth: &'a str,
    pub gender: Option<&'a str>,
    pub nisn: Option<&'a str>,
    pub birth_place: Option<&'a str>,
    pub import_id: &'a str,
}

/// Creates the Student and enrols it in an active class through the admission handover's own enrolment
/// (`enrollment_handover::enrolment`: ids, number, enrolment history, `SISEnrollmentAudit` kind `bulk_import`),
/// under the class's enrolment authority. Answers (student id, enrolled student id); a closed class or a NISN in
/// use writes nothing (`CLASS_NOT_OPEN`, `NISN_IN_USE`).
pub async fn import_student(
    graph: &Graph,
    actor: &AdminActor,
    s: &ImportedStudent<'_>,
) -> Result<(String, String), RepositoryError> {
    let db = |e: neo4rs::Error| RepositoryError::DbError(e.to_string());
    let closed = || RepositoryError::DbError("CLASS_NOT_OPEN".into());
    // The year group and academic year decide the enrolment's years; the write checks they are unchanged.
    let mut found = graph
        .execute(query("MATCH (sec:Section {section_id:$class}) RETURN sec.year_group AS year, sec.academic_year AS academic").param("class", s.class_id))
        .await
        .map_err(db)?;
    let row = found.next().await.map_err(db)?.ok_or_else(closed)?;
    let (year, academic): (String, String) = (row.get("year").map_err(|_| closed())?, row.get("academic").map_err(|_| closed())?);
    let student = format!("STUDENT-{}", Uuid::new_v4());
    let q = query(&format!(
        // Serialize the identity check across parallel classes of one school.
        "MATCH (school:School {{tenant_id:$in_tenant,school_id:$in_school}}) \
         SET school._student_import_lock=true REMOVE school._student_import_lock \
         WITH school MATCH (sec:Section {{section_id:$class}}) \
         WITH sec, sec.status='active' AND sec.school_id=$in_school AND sec.tenant_id=$in_tenant \
           AND sec.year_group=$year AND sec.academic_year=$academic AS open \
         OPTIONAL MATCH (other:Student) WHERE $nisn IS NOT NULL AND other.nisn=$nisn \
         WITH sec, open, count(other)=0 AS free \
         OPTIONAL MATCH (same:Student {{dateOfBirth:$birth}})-[:ENROLLED_AS]->(:EnrolledStudent {{tenant_id:$in_tenant,school_id:$in_school,status:'active'}}) \
         WHERE ($nisn IS NULL OR coalesce(trim(same.nisn),'')='') AND [part IN split(toLower(same.fullName), ' ') WHERE part <> '']=[part IN split(toLower($name), ' ') WHERE part <> ''] \
         WITH sec, open, free, count(same)>0 AS duplicate \
         FOREACH (_new IN CASE WHEN open AND free AND NOT duplicate THEN [1] ELSE [] END | \
           CREATE (s:Student {{studentId:$student,fullName:$name,dateOfBirth:$birth,gender:$gender,nisn:$nisn,birthPlace:$place, \
             applicantStatus:'imported',import_id:$import,createdAt:datetime(),updatedAt:datetime()}}) \
           {} \
           SET e.import_id=$import, audit.import_id=$import) \
         RETURN open, free, duplicate",
        crate::enrollment_handover::enrolment::create("import", "bulk_import")
    ))
    .param("class", s.class_id)
    .param("in_school", s.school_id)
    .param("in_tenant", s.tenant_id)
    .param("academic", academic.as_str())
    .param("nisn", s.nisn.map(str::to_owned))
    .param("student", student.clone())
    .param("name", s.full_name)
    .param("birth", s.date_of_birth)
    .param("gender", s.gender.map(str::to_owned))
    .param("place", s.birth_place.map(str::to_owned))
    .param("import", s.import_id);
    let (q, permanent) = crate::enrollment_handover::enrolment::parameters(q, s.school_id, &year, &academic);
    let rows = execute(graph, actor, &[ENROLMENT_MANAGE], Resource::Section(s.class_id), q, None, None).await?;
    let row = rows.into_iter().next().ok_or_else(admin_boundary::forbidden)?;
    let flag = |k: &str| row.get::<bool>(k).unwrap_or(false);
    match (flag("open"), flag("free")) {
        (false, _) => Err(closed()),
        (_, false) => Err(RepositoryError::DbError("NISN_IN_USE".into())),
        _ if flag("duplicate") => Err(RepositoryError::DbError("DUPLICATE_ROW".into())),
        _ => Ok((student, permanent)),
    }
}
