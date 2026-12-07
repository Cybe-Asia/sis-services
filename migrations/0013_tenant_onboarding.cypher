// One-step tenant onboarding (ADR 0033): one TenantOnboarding per tenant id, the key that makes a retry safe.
CREATE CONSTRAINT tenant_onboarding_tenant_unique IF NOT EXISTS
  FOR (o:TenantOnboarding) REQUIRE o.tenant_id IS UNIQUE
