// Tenant-ownership gaps backfill — DRY RUN (read-only counts), sis-services, 2026-12-07.
// What: for each label the apply file fills, counts rows still missing tenant_id and the tenant each would get, using
// the same derivation as 20261207-tenant-ownership-gaps.apply.cypher. Writes nothing.
// Run: cypher-shell -a <bolt> -u neo4j -p <password> -f 20261207-tenant-ownership-gaps.dryrun.cypher
// Expected: one row per (label, resolved tenant); after the apply every label reports no rows.
// "unresolved" = a key that does not split as expected; the apply leaves those rows untouched.

MATCH (r) WHERE (r:AcademicNomenclatureReceipt OR r:AcademicStaffingReceipt) AND r.tenant_id IS NULL
WITH labels(r)[0] AS label, split(r.key, '|') AS p
RETURN label, CASE WHEN size(p) >= 4 AND p[1] <> '' THEN p[1] ELSE 'unresolved' END AS tenant, count(*) AS missing
ORDER BY label, tenant;

MATCH (r:AuthorizationReceipt) WHERE r.tenant_id IS NULL
WITH split(r.key, '|') AS p
RETURN 'AuthorizationReceipt' AS label, CASE WHEN size(p) >= 3 AND p[1] <> '' THEN p[1] ELSE 'unresolved' END AS tenant, count(*) AS missing
ORDER BY tenant;

MATCH (l) WHERE (l:EducationCalendarLock OR l:SchoolArticleLock) AND l.tenant_id IS NULL
WITH labels(l)[0] AS label, split(l.key, '|') AS p
RETURN label, CASE WHEN size(p) = 2 AND p[0] <> '' AND p[1] <> '' THEN p[0] ELSE 'unresolved' END AS tenant, count(*) AS missing
ORDER BY label, tenant;

MATCH (reply:SchoolRsvp) WHERE reply.tenant_id IS NULL
WITH reply, split(reply.key, '|') AS p
WITH reply, size(p) >= 5 AS ok, p[0] AS user_id, CASE WHEN size(p) >= 5 THEN reduce(k = p[2], x IN p[3..] | k + '|' + x) END AS record_key
OPTIONAL MATCH (:SchoolPublishedRecord {key: record_key})-[:FOR_SECTION]->(sec:Section)
OPTIONAL MATCH (u:User {id: user_id})
WITH reply, ok, head(collect(DISTINCT sec)) AS sec, head(collect(DISTINCT u)) AS u
RETURN 'SchoolRsvp' AS label,
       CASE WHEN NOT ok THEN 'unresolved' ELSE coalesce(sec.tenant_id, u.tenantId, 'TENANT-001') END AS tenant,
       CASE WHEN sec IS NULL THEN 'no record' ELSE 'from record' END AS source, count(*) AS missing
ORDER BY tenant, source;

MATCH (a:SchoolPortalAudit) WHERE a.tenant_id IS NULL
OPTIONAL MATCH (u:User {id: a.actor_id})
WITH a, head(collect(DISTINCT u)) AS u
RETURN 'SchoolPortalAudit' AS label, a.kind AS kind,
       CASE WHEN a.kind IN ['preferences', 'block_identity_link'] THEN coalesce(u.tenantId, 'TENANT-001') ELSE 'not filled (other kind)' END AS tenant,
       count(*) AS missing
ORDER BY kind, tenant;

MATCH (h:SISEnrollmentHandover) WHERE h.tenant_id IS NULL
OPTIONAL MATCH (:Student {studentId: h.student_id})-[:HAS_OFFER]->(o:Offer {status: 'accepted'})
OPTIONAL MATCH (l:Lead)-[:HAS_STUDENT]->(:Student {studentId: h.student_id})
WITH h,
     collect(DISTINCT CASE WHEN o IS NULL THEN null ELSE [coalesce(o.tenant_id, 'TENANT-001'), o.target_school_id] END) AS offers,
     collect(DISTINCT CASE WHEN l IS NULL THEN null ELSE coalesce(l.tenant_id, 'TENANT-001') END) AS leads
RETURN 'SISEnrollmentHandover' AS label,
       CASE WHEN size(offers) = 1 THEN offers[0][0] WHEN size(leads) = 1 THEN leads[0] ELSE 'TENANT-001' END AS tenant,
       CASE WHEN size(offers) = 1 THEN 'offer' WHEN size(leads) = 1 THEN 'lead' ELSE 'default (none or ambiguous)' END AS source,
       count(*) AS missing
ORDER BY tenant, source;
