// Tenant-ownership gaps backfill — sis-services, 2026-12-07 (ADR 0035 §3–4: positive ownership only).
// What: sets the missing tenant_id (and school_id where one exists) on rows written before the fix:
//   AcademicNomenclatureReceipt, AcademicStaffingReceipt, AuthorizationReceipt (from the key actor|tenant|school|command),
//   EducationCalendarLock, SchoolArticleLock (from the key tenant|school), SchoolRsvp (record_key from the key
//   user|student|record; tenant/school from the record's Section, else the User's tenantId), SchoolPortalAudit kinds
//   preferences/block_identity_link (the actor User's tenantId), SISEnrollmentHandover (the student's accepted Offer,
//   else its Lead). Anything that resolves to no other tenant is TENANT-001.
// Additive and idempotent: each statement touches only rows WHERE tenant_id IS NULL; nothing is deleted or renamed.
// Run (after the release that writes the keys, so no keyless row is written afterwards; safe to re-run):
//   run the .dryrun.cypher first, then
//   cypher-shell -a <bolt> -u neo4j -p <password> -f 20261207-tenant-ownership-gaps.apply.cypher
// Expected effect: every count of the dry run's "missing" column becomes 0; no other property changes.

MATCH (r:AcademicNomenclatureReceipt) WHERE r.tenant_id IS NULL
WITH r, split(r.key, '|') AS p WHERE size(p) >= 4 AND p[1] <> ''
SET r.tenant_id = p[1], r.school_id = coalesce(r.school_id, p[2]);

MATCH (r:AcademicStaffingReceipt) WHERE r.tenant_id IS NULL
WITH r, split(r.key, '|') AS p WHERE size(p) >= 4 AND p[1] <> ''
SET r.tenant_id = p[1], r.school_id = coalesce(r.school_id, p[2]);

MATCH (r:AuthorizationReceipt) WHERE r.tenant_id IS NULL
WITH r, split(r.key, '|') AS p WHERE size(p) >= 3 AND p[1] <> ''
SET r.tenant_id = p[1];

MATCH (l) WHERE (l:EducationCalendarLock OR l:SchoolArticleLock) AND l.tenant_id IS NULL
WITH l, split(l.key, '|') AS p WHERE size(p) = 2 AND p[0] <> '' AND p[1] <> ''
SET l.tenant_id = p[0], l.school_id = coalesce(l.school_id, p[1]);

MATCH (reply:SchoolRsvp) WHERE reply.tenant_id IS NULL
WITH reply, split(reply.key, '|') AS p WHERE size(p) >= 5
WITH reply, p[0] AS user_id, reduce(k = p[2], x IN p[3..] | k + '|' + x) AS record_key
OPTIONAL MATCH (:SchoolPublishedRecord {key: record_key})-[:FOR_SECTION]->(sec:Section)
OPTIONAL MATCH (u:User {id: user_id})
WITH reply, record_key, head(collect(DISTINCT sec)) AS sec, head(collect(DISTINCT u)) AS u
SET reply.record_key = coalesce(reply.record_key, record_key),
    reply.school_id = coalesce(reply.school_id, sec.school_id),
    reply.tenant_id = coalesce(sec.tenant_id, u.tenantId, 'TENANT-001');

MATCH (a:SchoolPortalAudit) WHERE a.tenant_id IS NULL AND a.kind IN ['preferences', 'block_identity_link']
OPTIONAL MATCH (u:User {id: a.actor_id})
WITH a, head(collect(DISTINCT u)) AS u
SET a.tenant_id = coalesce(u.tenantId, 'TENANT-001');

MATCH (h:SISEnrollmentHandover) WHERE h.tenant_id IS NULL
OPTIONAL MATCH (:Student {studentId: h.student_id})-[:HAS_OFFER]->(o:Offer {status: 'accepted'})
OPTIONAL MATCH (l:Lead)-[:HAS_STUDENT]->(:Student {studentId: h.student_id})
WITH h,
     collect(DISTINCT CASE WHEN o IS NULL THEN null ELSE [coalesce(o.tenant_id, 'TENANT-001'), o.target_school_id] END) AS offers,
     collect(DISTINCT CASE WHEN l IS NULL THEN null ELSE coalesce(l.tenant_id, 'TENANT-001') END) AS leads
SET h.tenant_id = CASE WHEN size(offers) = 1 THEN offers[0][0] WHEN size(leads) = 1 THEN leads[0] ELSE 'TENANT-001' END,
    h.school_id = coalesce(h.school_id, CASE WHEN size(offers) = 1 THEN offers[0][1] END);
