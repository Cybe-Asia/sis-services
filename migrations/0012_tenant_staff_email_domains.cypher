// Staff email domains (ADR 0029, docs/TENANT_REGISTRY.md): Auth finds the tenant of a staff sign-in by the domain
// of the Google Workspace email. One node per domain, unique, so a domain belongs to at most one tenant.
CREATE CONSTRAINT tenant_staff_email_domain_unique IF NOT EXISTS
  FOR (d:TenantStaffEmailDomain) REQUIRE d.domain IS UNIQUE;
// TENANT-001 gets the domain Auth accepts today: GOOGLE_STAFF_DOMAIN is not set in the gitops overlays (hostinger/prod,
// lab/staging), so Auth uses its default `iiec.school` (auth-services src/config/config.rs), the same domain as
// `hostedDomain` in both Staff SSO client catalogs. Filled only while TENANT-001 has no domain, and only when no other
// tenant owns it. Later edits through the platform API are never overwritten.
MATCH (t:Tenant {tenant_id:'TENANT-001'}) WHERE NOT EXISTS { MATCH (t)-[:STAFF_EMAIL_DOMAIN]->() }
MERGE (d:TenantStaffEmailDomain {domain:'iiec.school'})
WITH t, d WHERE NOT EXISTS { MATCH (d)<-[:STAFF_EMAIL_DOMAIN]-(:Tenant) }
MERGE (t)-[:STAFF_EMAIL_DOMAIN]->(d)
SET t.version=coalesce(t.version, 0)+1, t.updated_at=datetime()
