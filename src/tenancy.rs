//! ADR 0029 Decision 4: a staff grant without schools covers every school of the member's own
//! tenant, never every tenant. Same rule as Auth `staff_directory/tenancy.rs` (T3).

// shortcut: members saved before ADR 0029 carry no tenantIds and belong to the first tenant. Delete
// with Auth's `LEGACY_TENANT_ID` once those members get tenantIds (Admission must accept them first).
pub(crate) const LEGACY_TENANT_ID: &str = "TENANT-001";

/// Cypher list of the tenants a member node `$alias` belongs to. A macro so `const` queries can
/// `concat!` it; `tests::macro_matches_constant` keeps the literal equal to `LEGACY_TENANT_ID`.
macro_rules! home_tenants {
    ($alias:literal) => {
        concat!(
            "CASE size(coalesce(",
            $alias,
            ".tenantIds,[])) WHEN 0 THEN ['TENANT-001'] ELSE ",
            $alias,
            ".tenantIds END"
        )
    };
}
/// Cypher: member `$alias` holds no school and `$tenant` (a Cypher expression) is its own tenant.
macro_rules! unscoped_in {
    ($alias:literal, $tenant:literal) => {
        concat!(
            "size(coalesce(",
            $alias,
            ".schoolIds,[]))=0 AND ",
            $tenant,
            " IN ",
            $crate::tenancy::home_tenants!($alias)
        )
    };
}
pub(crate) use {home_tenants, unscoped_in};

/// Whether `tenant` is one of a member's own tenants (its `tenantIds`, or the first tenant).
pub(crate) fn home_tenant(tenant_ids: &[String], tenant: &str) -> bool {
    if tenant_ids.is_empty() {
        tenant == LEGACY_TENANT_ID
    } else {
        tenant_ids.iter().any(|t| t == tenant)
    }
}

/// `unscoped_in!` for a query built at run time.
pub(crate) fn unscoped_for(alias: &str, tenant: &str) -> String {
    format!("size(coalesce({alias}.schoolIds,[]))=0 AND {tenant} IN CASE size(coalesce({alias}.tenantIds,[])) WHEN 0 THEN ['{LEGACY_TENANT_ID}'] ELSE {alias}.tenantIds END")
}

#[cfg(test)]
mod tests {
    #[test]
    fn macro_matches_constant() {
        assert_eq!(
            unscoped_in!("a", "$tenant"),
            super::unscoped_for("a", "$tenant")
        );
        assert!(home_tenants!("a").contains(&format!("['{}']", super::LEGACY_TENANT_ID)));
        // A .cypher file cannot use the macro; it must carry the same text.
        assert!(include_str!("enrollment_handover/current.cypher").contains(home_tenants!("actor")));
    }

    /// No query may treat a member without schools and tenants as a member of every tenant.
    #[test]
    fn no_query_reads_an_unscoped_member_as_global() {
        let global = regex_free_find("tenantIds,[]))=0");
        assert!(global.is_empty(), "global unscoped grant in {global:?}");
    }

    fn regex_free_find(needle: &str) -> Vec<String> {
        fn walk(dir: &std::path::Path, needle: &str, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, needle, out);
                } else if path.extension().is_some_and(|e| e == "rs" || e == "cypher")
                    && !path.to_string_lossy().contains("tests")
                    && !path.ends_with("tenancy.rs")
                    && std::fs::read_to_string(&path).unwrap().contains(needle)
                {
                    out.push(path.display().to_string());
                }
            }
        }
        let mut out = Vec::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), needle, &mut out);
        out
    }
}

#[cfg(test)]
mod isolation_tests;
