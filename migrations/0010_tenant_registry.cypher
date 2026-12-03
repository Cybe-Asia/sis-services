// Tenant and school registry (ADR 0029 Decision 2, docs/TENANT_REGISTRY.md). Runs at every start and changes
// nothing the second time. No id changes: existing School {tenant_id, school_id} nodes are only linked and filled.
CREATE CONSTRAINT tenant_id_unique IF NOT EXISTS FOR (t:Tenant) REQUIRE t.tenant_id IS UNIQUE;
CREATE CONSTRAINT tenant_host_unique IF NOT EXISTS FOR (h:TenantHost) REQUIRE h.host IS UNIQUE;
// TENANT-001 is IIEC. Values come from source: name and logo from admission-services branded_email.rs, colours
// from the parent portal's default theme, hosts from the gitops ingresses (hostinger/prod and the staging lab).
// Plan and entitlements stay empty until phase 1 defines them. Registered once: later edits through the platform
// API are never overwritten here. A Tenant node an older seed created (tenant_code/tenant_name, no version, found
// on school-staging 2026-12-03) is registered the same way, keeping every value it already has.
MERGE (t:Tenant {tenant_id:'TENANT-001'})
  ON CREATE SET t.version=0, t.created_at=datetime()
WITH t WHERE coalesce(t.version, 0)=0
SET t.version=1, t.status=coalesce(t.status, 'active'), t.name=coalesce(t.name, 'IIEC'),
  t.display_name=coalesce(t.display_name, 'International Islamic Education Council'),
  t.logo_url=coalesce(t.logo_url, '/brand/iiec-logo.png'), t.primary_color=coalesce(t.primary_color, '#0b6e4f'),
  t.secondary_color=coalesce(t.secondary_color, '#2b4162'), t.accent_color=coalesce(t.accent_color, '#e1c15a'),
  t.entitlements=coalesce(t.entitlements, []), t.created_at=coalesce(t.created_at, datetime()), t.updated_at=datetime()
WITH t
UNWIND ['parent.twsi.school','portal.twsi.school','staff.twsi.school','elearning.twsi.school',
  'parent-staging.twsi.school','teacher-staging.twsi.school','staff-staging.twsi.school',
  'shop-staging.twsi.school','lms-staging.twsi.school'] AS host
MERGE (h:TenantHost {host:host})
WITH t, h WHERE NOT EXISTS { MATCH (h)<-[:SERVES_HOST]-(:Tenant) }
MERGE (t)-[:SERVES_HOST]->(h);
// Every School of TENANT-001 belongs to it, including ones a seed adds later.
MATCH (t:Tenant {tenant_id:'TENANT-001'})
MATCH (s:School {tenant_id:'TENANT-001'})
MERGE (s)-[:BELONGS_TO_TENANT]->(t);
// Names and grade ranges where they are empty: payment-services' seed names and LEARNING_SCHOOLS grades
// (SCH-IISS:TENANT-001:7-9, SCH-IIHS:TENANT-001:10-12).
UNWIND [
  {id:'SCH-IISS', code:'IISS', name:'International Islamic Secondary School', grade_from:7, grade_to:9},
  {id:'SCH-IIHS', code:'IIHS', name:'International Islamic High School', grade_from:10, grade_to:12}
] AS known
MATCH (s:School {tenant_id:'TENANT-001', school_id:known.id})
SET s.school_code=coalesce(s.school_code, known.code), s.school_name=coalesce(s.school_name, s.name, known.name),
  s.grade_from=coalesce(s.grade_from, known.grade_from), s.grade_to=coalesce(s.grade_to, known.grade_to)
