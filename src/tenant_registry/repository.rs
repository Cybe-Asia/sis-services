//! Graph reads and writes for the tenant registry. Every write locks the Tenant node first, so writes to one
//! tenant (and its schools) run one at a time; tenant-id, host and staff email domain uniqueness are also graph
//! constraints.
use super::model::{Brand, LegalLinks, ProfileInput, ReadAloudVoices, SchoolInput, StaffSignIn, Status, TenantInput};
use crate::handlers::auth_helper::AdminActor;
use crate::academic_staffing::repository::{refuse, unavailable, Failure};
use axum::http::StatusCode;
use neo4rs::{query, Graph, Query, Row, Txn};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) mod domain_requests;

pub async fn init(graph: &Graph) -> Result<(), neo4rs::Error> {
    for statement in include_str!("../../migrations/0010_tenant_registry.cypher")
        .split(';')
        .chain(include_str!("../../migrations/0011_tenant_brand_letterhead.cypher").split(';'))
        .chain(include_str!("../../migrations/0012_tenant_staff_email_domains.cypher").split(';'))
        .chain(include_str!("../../migrations/0013_tenant_onboarding.cypher").split(';'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        graph.run(query(statement)).await?;
    }
    Ok(())
}

pub(super) fn conflict(code: &str) -> Failure {
    refuse(StatusCode::CONFLICT, code, json!({}))
}
fn not_found() -> Failure {
    refuse(StatusCode::NOT_FOUND, "TENANT_NOT_FOUND", json!({}))
}

#[derive(Deserialize)]
struct SchoolRow {
    school_id: String,
    name: Option<String>,
    code: Option<String>,
    grade_from: Option<i64>,
    grade_to: Option<i64>,
    status: Option<String>,
    time_zone: Option<String>,
}

const VIEW: &str = "OPTIONAL MATCH (t)-[:SERVES_HOST]->(h:TenantHost) WITH t, h ORDER BY h.host \
WITH t, collect(h.host) AS hosts \
OPTIONAL MATCH (t)-[:STAFF_EMAIL_DOMAIN]->(d:TenantStaffEmailDomain) WITH t, hosts, d ORDER BY d.domain \
WITH t, hosts, collect(d.domain) AS domains \
OPTIONAL MATCH (s:School {tenant_id:t.tenant_id})-[:BELONGS_TO_TENANT]->(t) WITH t, hosts, domains, s ORDER BY s.school_id \
RETURN t.tenant_id AS tenant_id, t.name AS name, t.status AS status, t.plan AS plan, \
coalesce(t.entitlements, []) AS entitlements, t.display_name AS display_name, t.logo_url AS logo_url, \
t.primary_color AS primary_color, t.secondary_color AS secondary_color, t.accent_color AS accent_color, \
t.short_name AS short_name, coalesce(t.letterhead_lines, []) AS letterhead_lines, t.email_colour AS email_colour, \
t.contact_phone AS contact_phone, t.contact_email AS contact_email, \
coalesce(t.contact_address_lines, []) AS contact_address_lines, \
t.staff_sign_in_methods AS sign_in_methods, t.staff_sign_in_google_satisfies_mfa AS sign_in_google_mfa, \
t.staff_sign_in_mfa_grace_until AS sign_in_grace, \
coalesce(t.web_hosts, []) AS web_hosts, t.default_locale AS default_locale, \
t.read_aloud_voice_en AS read_aloud_voice_en, t.read_aloud_voice_id AS read_aloud_voice_id, t.student_guide_url AS student_guide_url, t.student_guide_alt AS student_guide_alt, t.region AS region, t.terms_url AS terms_url, t.privacy_url AS privacy_url, t.version AS version, hosts, domains, \
coalesce(t.apply_brand_to_apps, false) AS apply_brand_to_apps, \
collect(CASE WHEN s IS NULL THEN NULL ELSE {school_id:s.school_id, name:coalesce(s.school_name, s.name), \
code:s.school_code, grade_from:s.grade_from, grade_to:s.grade_to, status:s.status, time_zone:s.time_zone} END) AS schools";

/// The stored staff sign-in setting, or the tenant's default (ADR 0031): readers never see it missing.
fn staff_sign_in(row: &Row, tenant: &str) -> Result<StaffSignIn, Failure> {
    let methods = row.get::<Option<Vec<String>>>("sign_in_methods").map_err(unavailable)?;
    Ok(match methods {
        Some(methods) if !methods.is_empty() => StaffSignIn {
            methods,
            google_satisfies_mfa: row.get::<Option<bool>>("sign_in_google_mfa").map_err(unavailable)?.unwrap_or(false),
            mfa_grace_until: row.get::<Option<String>>("sign_in_grace").map_err(unavailable)?,
        },
        _ => StaffSignIn::default_for(tenant),
    })
}

fn view(row: &Row) -> Result<Value, Failure> {
    let text = |k: &str| row.get::<Option<String>>(k).map_err(unavailable);
    let schools: Vec<SchoolRow> = row.get("schools").map_err(unavailable)?;
    let tenant: String = row.get("tenant_id").map_err(unavailable)?;
    let sign_in = staff_sign_in(row, &tenant)?;
    let stored_region = text("region")?;
    let region = super::region::resolve(stored_region.as_deref());
    let (voices, voice_ids) = super::read_aloud_voices::view(
        text("read_aloud_voice_en")?.as_deref(),
        text("read_aloud_voice_id")?.as_deref(),
    );
    Ok(json!({
        "tenantId": tenant,
        "name": text("name")?,
        "status": text("status")?,
        "plan": text("plan")?,
        "entitlements": row.get::<Vec<String>>("entitlements").map_err(unavailable)?,
        "brand": {
            "displayName": text("display_name")?,
            "logoUrl": text("logo_url")?,
            "primaryColor": text("primary_color")?,
            "secondaryColor": text("secondary_color")?,
            "accentColor": text("accent_color")?,
            "shortName": text("short_name")?,
            "letterhead": {"lines": row.get::<Vec<String>>("letterhead_lines").map_err(unavailable)?},
            "emailColour": text("email_colour")?,
            "contact": {
                "phone": text("contact_phone")?,
                "email": text("contact_email")?,
                "addressLines": row.get::<Vec<String>>("contact_address_lines").map_err(unavailable)?,
            },
        },
        "hosts": row.get::<Vec<String>>("hosts").map_err(unavailable)?,
        "staffEmailDomains": row.get::<Vec<String>>("domains").map_err(unavailable)?,
        "staffSignIn": sign_in,
        "defaultLocale": text("default_locale")?,
        "applyBrandToApps": row.get::<bool>("apply_brand_to_apps").map_err(unavailable)?,
        "readAloudVoices": voices,
        "readAloudVoiceIds": voice_ids,
        "studentGuide": match (text("student_guide_url")?, text("student_guide_alt")?) {
            (Some(url), Some(alt)) => json!({"url": url, "alt": alt}),
            _ => Value::Null,
        },
        // Always resolved (unset = Indonesia), so readers need no defaults of their own; `key` null = unset.
        "legalLinks": match (text("terms_url")?, text("privacy_url")?) {
            (None, None) => Value::Null,
            (terms, privacy) => json!({"termsUrl": terms, "privacyUrl": privacy}),
        },
        "region": {"key": stored_region, "timeZone": region.time_zone, "currency": region.currency, "country": region.country},
        "webHosts": row.get::<Vec<String>>("web_hosts").map_err(unavailable)?.iter().filter_map(|p| web_host_json(p)).collect::<Vec<_>>(),
        "version": row.get::<i64>("version").map_err(unavailable)?,
        "schools": schools.into_iter().map(|s| json!({
            "schoolId": s.school_id, "name": s.name, "code": s.code,
            "gradeFrom": s.grade_from, "gradeTo": s.grade_to, "status": s.status,
            "timeZone": s.time_zone.clone().unwrap_or_else(|| region.time_zone.to_owned()),
            "ownTimeZone": s.time_zone,
        })).collect::<Vec<_>>(),
    }))
}

/// A stored pair is "<parent> <learning>" (one list property on the Tenant node, ADR 0030 Decision 5).
fn web_host_json(stored: &str) -> Option<Value> {
    let (parent, learning) = stored.split_once(' ')?;
    Some(json!({"parent": parent, "learning": learning}))
}

/// Every web host pair of a serving tenant (`trial`, `active`): the list the web apps cache to route tenant hosts.
pub async fn web_host_pairs(graph: &Graph) -> Result<Vec<Value>, Failure> {
    let q = query("MATCH (t:Tenant) WHERE t.status IN ['trial', 'active'] UNWIND coalesce(t.web_hosts, []) AS pair \
        RETURN t.tenant_id AS tenant_id, t.default_locale AS default_locale, pair ORDER BY tenant_id, pair");
    let mut rows = graph.execute(q).await.map_err(unavailable)?;
    let mut pairs = Vec::new();
    while let Some(row) = rows.next().await.map_err(unavailable)? {
        let tenant: String = row.get("tenant_id").map_err(unavailable)?;
        if let Some(mut pair) = web_host_json(&row.get::<String>("pair").map_err(unavailable)?) {
            pair["tenantId"] = json!(tenant);
            // The Learning web picks the language of its static Student pages by host (null = its own default).
            pair["defaultLocale"] = json!(row.get::<Option<String>>("default_locale").map_err(unavailable)?);
            pairs.push(pair);
        }
    }
    Ok(pairs)
}

/// Students with an active enrolment in an active section, per registered school of the tenant and in total (a
/// student counted once however many schools); `None` for an unknown tenant. Aggregates only, for the Console's
/// subscription screen (ADR 0034 §2).
pub async fn student_count(graph: &Graph, tenant: &str) -> Result<Option<(Vec<Value>, i64)>, Failure> {
    let q = query(
        "MATCH (t:Tenant {tenant_id:$tenant}) \
         OPTIONAL MATCH (sc:School {tenant_id:$tenant})-[:BELONGS_TO_TENANT]->(t) \
         OPTIONAL MATCH (s:Student)-[:ENROLLED_AS]->(:EnrolledStudent {status:'active',tenant_id:$tenant,school_id:sc.school_id})-[:ENROLLED_IN]->(:Section {status:'active'}) \
         WITH t, sc.school_id AS school, collect(DISTINCT s.studentId) AS ids \
         WITH t, collect(CASE WHEN school IS NULL THEN null ELSE {school:school, n:size(ids)} END) AS schools, collect(ids) AS lists \
         CALL { WITH lists UNWIND lists AS l UNWIND l AS id RETURN count(DISTINCT id) AS total } \
         RETURN [r IN schools | r.school] AS school_ids, [r IN schools | r.n] AS counts, total",
    )
    .param("tenant", tenant);
    let mut rows = graph.execute(q).await.map_err(unavailable)?;
    let Some(row) = rows.next().await.map_err(unavailable)? else { return Ok(None) };
    let ids: Vec<String> = row.get("school_ids").map_err(unavailable)?;
    let counts: Vec<i64> = row.get("counts").map_err(unavailable)?;
    let mut schools: Vec<Value> =
        ids.into_iter().zip(counts).map(|(id, n)| json!({"schoolId": id, "students": n})).collect();
    schools.sort_by(|a, b| a["schoolId"].as_str().cmp(&b["schoolId"].as_str()));
    Ok(Some((schools, row.get("total").map_err(unavailable)?)))
}

async fn one(graph: &Graph, q: Query) -> Result<Option<Value>, Failure> {
    let mut rows = graph.execute(q).await.map_err(unavailable)?;
    match rows.next().await.map_err(unavailable)? {
        Some(row) => view(&row).map(Some),
        None => Ok(None),
    }
}

pub async fn by_id(graph: &Graph, tenant: &str) -> Result<Option<Value>, Failure> {
    one(graph, query(&format!("MATCH (t:Tenant {{tenant_id:$tenant}}) {VIEW}")).param("tenant", tenant)).await
}

/// One page of tenants ordered by id, after `after`; the extra row tells whether another page follows.
pub async fn page(graph: &Graph, after: Option<&str>, limit: i64) -> Result<(Vec<Value>, Option<String>), Failure> {
    let q = format!("MATCH (t:Tenant) WHERE $after IS NULL OR t.tenant_id > $after WITH t ORDER BY t.tenant_id LIMIT $take {VIEW} ORDER BY tenant_id");
    let mut rows = graph
        .execute(query(&q).param("after", after.map(str::to_owned)).param("take", limit + 1))
        .await
        .map_err(unavailable)?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await.map_err(unavailable)? {
        items.push(view(&row)?);
    }
    let more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let next = more.then(|| items.last().and_then(|t| t["tenantId"].as_str()).map(str::to_owned)).flatten();
    Ok((items, next))
}

pub async fn by_host(graph: &Graph, host: &str) -> Result<Option<Value>, Failure> {
    let q = format!("MATCH (:TenantHost {{host:$host}})<-[:SERVES_HOST]-(t:Tenant) {VIEW}");
    one(graph, query(&q).param("host", host)).await
}

/// The tenant owning a staff email domain (Auth staff sign-in, ADR 0029).
pub async fn by_staff_email_domain(graph: &Graph, domain: &str) -> Result<Option<Value>, Failure> {
    let q = format!("MATCH (:TenantStaffEmailDomain {{domain:$domain}})<-[:STAFF_EMAIL_DOMAIN]-(t:Tenant) {VIEW}");
    one(graph, query(&q).param("domain", domain)).await
}

/// The brand fields both writes replace; pair with `brand_params`.
const BRAND_SET: &str = "t.display_name=$display_name, t.logo_url=$logo_url, t.primary_color=$primary, \
    t.secondary_color=$secondary, t.accent_color=$accent, t.short_name=$short_name, \
    t.letterhead_lines=$letterhead_lines, t.email_colour=$email_colour, t.contact_phone=$contact_phone, \
    t.contact_email=$contact_email, t.contact_address_lines=$contact_address_lines";

fn brand_params(q: Query, b: &Brand) -> Query {
    q.param("display_name", b.display_name.clone())
        .param("logo_url", b.logo_url.clone())
        .param("primary", b.primary_color.clone())
        .param("secondary", b.secondary_color.clone())
        .param("accent", b.accent_color.clone())
        .param("short_name", b.short_name.clone())
        .param("letterhead_lines", b.letterhead.lines.clone())
        .param("email_colour", b.email_colour.clone())
        .param("contact_phone", b.contact.phone.clone())
        .param("contact_email", b.contact.email.clone())
        .param("contact_address_lines", b.contact.address_lines.clone())
}

pub(super) async fn first(tx: &mut Txn, q: Query) -> Result<Option<Row>, Failure> {
    let mut rows = tx.execute(q).await.map_err(unavailable)?;
    let row = rows.next(&mut *tx).await.map_err(unavailable)?;
    while rows.next(&mut *tx).await.map_err(unavailable)?.is_some() {}
    Ok(row)
}

/// Runs `body` in one transaction; anything but `Ok` rolls back.
pub(super) async fn in_txn<T, F>(graph: &Graph, body: F) -> Result<T, Failure>
where
    F: for<'a> FnOnce(&'a mut Txn) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, Failure>> + Send + 'a>>,
{
    let mut tx = graph.start_txn().await.map_err(unavailable)?;
    match body(&mut tx).await {
        Ok(done) => tx.commit().await.map_err(unavailable).map(|()| done),
        Err(refused) => {
            let _ = tx.rollback().await;
            Err(refused)
        }
    }
}

/// Locks the tenant; returns its version and status, or `None` when it does not exist.
async fn lock(tx: &mut Txn, tenant: &str) -> Result<Option<(i64, Option<Status>)>, Failure> {
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) SET t.write_lock=coalesce(t.write_lock,0)+1 RETURN t.version AS version, t.status AS status")
        .param("tenant", tenant);
    let Some(row) = first(tx, q).await? else { return Ok(None) };
    let status: String = row.get("status").map_err(unavailable)?;
    Ok(Some((row.get("version").map_err(unavailable)?, Status::parse(&status))))
}

/// A value one tenant owns through its own unique node: hosts and staff email domains.
struct Owned {
    label: &'static str,
    key: &'static str,
    rel: &'static str,
}
const HOSTS: Owned = Owned { label: "TenantHost", key: "host", rel: "SERVES_HOST" };
const DOMAINS: Owned = Owned { label: "TenantStaffEmailDomain", key: "domain", rel: "STAFF_EMAIL_DOMAIN" };

/// MERGE on the unique node locks each value before it is checked, so concurrent writes cannot both claim it.
/// Returns the first value another tenant already owns.
async fn claim(tx: &mut Txn, tenant: &str, owned: Owned, values: &[String]) -> Result<Option<String>, Failure> {
    let Owned { label, key, rel } = owned;
    let q = query(&format!("UNWIND $values AS value MERGE (n:{label} {{{key}:value}}) WITH n \
        MATCH (n)<-[:{rel}]-(o:Tenant) WHERE o.tenant_id<>$tenant RETURN n.{key} AS value ORDER BY value"))
        .param("values", values.to_vec())
        .param("tenant", tenant);
    first(tx, q).await?.map(|row| row.get::<String>("value").map_err(unavailable)).transpose()
}

/// Creates the tenant (`expectedVersion` 0, status `trial`) or replaces its fields. Hosts must be free.
/// A change of `entitlements` writes a `TenantRegistryAudit` entry naming `actor` (the operator the Platform Console
/// names in `X-Platform-Actor`; `None` = the bare platform token) in the same transaction.
pub async fn save_tenant(graph: &Graph, tenant: &str, input: TenantInput, actor: Option<String>) -> Result<(), Failure> {
    let tenant = tenant.to_owned();
    in_txn(graph, move |tx| Box::pin(async move { write_tenant(tx, &tenant, &input, actor.as_deref()).await })).await
}

/// `save_tenant` inside the caller's transaction (tenant onboarding writes tenant and schools in one).
pub(super) async fn write_tenant(tx: &mut Txn, tenant: &str, input: &TenantInput, actor: Option<&str>) -> Result<(), Failure> {
    let tenant = tenant.to_owned();
    let actor = actor.map(str::to_owned);
    if input.expected_version == 0 {
        // MERGE on the unique id locks it; version 0 means this transaction made it.
        let q = query("MERGE (t:Tenant {tenant_id:$tenant}) ON CREATE SET t.version=0, t.status='trial', t.created_at=datetime() RETURN t.version AS version")
            .param("tenant", tenant.as_str());
        let row = first(tx, q).await?.ok_or_else(|| unavailable(()))?;
        if row.get::<i64>("version").map_err(unavailable)? != 0 {
            return Err(conflict("TENANT_EXISTS"));
        }
    } else {
        let (version, status) = lock(tx, &tenant).await?.ok_or_else(not_found)?;
        if status == Some(Status::Archived) {
            return Err(conflict("TENANT_ARCHIVED"));
        }
        if version != input.expected_version {
            return Err(refuse(StatusCode::CONFLICT, "VERSION_CONFLICT", json!({"version": version})));
        }
    }
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) RETURN coalesce(t.entitlements, []) AS before")
        .param("tenant", tenant.as_str());
    let row = first(tx, q).await?.ok_or_else(|| unavailable(()))?;
    let before: Vec<String> = row.get("before").map_err(unavailable)?;
    let sorted = |list: &[String]| list.iter().cloned().collect::<std::collections::BTreeSet<_>>();
    if sorted(&before) != sorted(&input.entitlements) {
        let audit = query("CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'entitlements.changed', \
            before:$before, after:$after, actor:$actor, at:datetime()})")
            .param("tenant", tenant.as_str())
            .param("before", before)
            .param("after", input.entitlements.clone())
            .param("actor", actor.clone().unwrap_or_else(|| "platform-token".into()));
        tx.run(audit).await.map_err(unavailable)?;
    }
    if let Some(sign_in) = &input.staff_sign_in {
        save_staff_sign_in(tx, &tenant, sign_in, actor.as_deref()).await?;
    }
    if let Some(locale) = &input.default_locale {
        save_default_locale(tx, &tenant, locale.as_deref(), actor.as_deref()).await?;
    }
    if let Some(voices) = &input.read_aloud_voices {
        save_read_aloud_voices(tx, &tenant, voices.as_ref(), actor.as_deref().unwrap_or("platform-token")).await?;
    }
    if let Some(guide) = &input.student_guide {
        let q = query("MATCH (t:Tenant {tenant_id:$tenant}) SET t.student_guide_url=$url, t.student_guide_alt=$alt")
            .param("tenant", tenant.as_str())
            .param("url", guide.as_ref().map(|g| g.url.clone()))
            .param("alt", guide.as_ref().map(|g| g.alt.clone()));
        tx.run(q).await.map_err(unavailable)?;
    }
    if let Some(links) = &input.legal_links {
        let link = |f: fn(&LegalLinks) -> &Option<String>| links.as_ref().and_then(|l| f(l).clone());
        let q = query("MATCH (t:Tenant {tenant_id:$tenant}) SET t.terms_url=$terms, t.privacy_url=$privacy")
            .param("tenant", tenant.as_str())
            .param("terms", link(|l| &l.terms_url))
            .param("privacy", link(|l| &l.privacy_url));
        tx.run(q).await.map_err(unavailable)?;
    }
    if let Some(region) = &input.region {
        save_region(tx, &tenant, region.as_deref(), actor.as_deref()).await?;
    }
    if let Some(host) = claim(tx, &tenant, HOSTS, &input.hosts).await? {
        return Err(refuse(StatusCode::CONFLICT, "HOST_TAKEN", json!({"host": host})));
    }
    if let Some(domain) = claim(tx, &tenant, DOMAINS, &input.staff_email_domains).await? {
        return Err(refuse(StatusCode::CONFLICT, "STAFF_EMAIL_DOMAIN_TAKEN", json!({"staffEmailDomain": domain})));
    }
    let write = query(&format!("MATCH (t:Tenant {{tenant_id:$tenant}}) \
        SET t.name=$name, t.plan=$plan, t.entitlements=$entitlements, {BRAND_SET}, \
        t.apply_brand_to_apps=coalesce($apply_brand_to_apps, t.apply_brand_to_apps), \
        t.version=t.version+1, t.updated_at=datetime() \
        WITH t OPTIONAL MATCH (t)-[r:SERVES_HOST]->(old:TenantHost) WHERE NOT old.host IN $hosts DELETE r, old \
        WITH DISTINCT t UNWIND $hosts AS host MATCH (h:TenantHost {{host:host}}) MERGE (t)-[:SERVES_HOST]->(h)"));
    let write = brand_params(write, &input.brand)
        .param("tenant", tenant.as_str())
        .param("name", input.name.clone())
        .param("plan", input.plan.clone())
        .param("entitlements", input.entitlements.clone())
        .param("apply_brand_to_apps", input.apply_brand_to_apps)
        .param("hosts", input.hosts.clone());
    tx.run(write).await.map_err(unavailable)?;
    // Absent `webHosts` keeps the stored pairs; either way a pair whose host left `hosts` is dropped.
    let pairs = input.web_hosts.as_ref().map(|pairs| pairs.iter().map(|p| format!("{} {}", p.parent, p.learning)).collect::<Vec<_>>());
    let web = query("MATCH (t:Tenant {tenant_id:$tenant}) \
        SET t.web_hosts=[p IN coalesce($pairs, t.web_hosts, []) WHERE all(h IN split(p, ' ') WHERE h IN $hosts)]")
        .param("tenant", tenant.as_str())
        .param("pairs", pairs)
        .param("hosts", input.hosts.clone());
    tx.run(web).await.map_err(unavailable)?;
    let domains = query("MATCH (t:Tenant {tenant_id:$tenant}) \
        OPTIONAL MATCH (t)-[r:STAFF_EMAIL_DOMAIN]->(old:TenantStaffEmailDomain) WHERE NOT old.domain IN $domains DELETE r, old \
        WITH DISTINCT t UNWIND $domains AS domain MATCH (d:TenantStaffEmailDomain {domain:domain}) MERGE (t)-[:STAFF_EMAIL_DOMAIN]->(d)")
        .param("tenant", tenant.as_str())
        .param("domains", input.staff_email_domains.clone());
    tx.run(domains).await.map_err(unavailable)
}

/// Replaces the staff sign-in setting; a change is audited with its before and after (ADR 0031).
async fn save_staff_sign_in(tx: &mut Txn, tenant: &str, sign_in: &StaffSignIn, actor: Option<&str>) -> Result<(), Failure> {
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) \
        WITH t, coalesce(t.staff_sign_in_methods, []) AS methods, coalesce(t.staff_sign_in_google_satisfies_mfa, false) AS google_mfa, \
          coalesce(t.staff_sign_in_mfa_grace_until, '') AS grace \
        SET t.staff_sign_in_methods=$methods, t.staff_sign_in_google_satisfies_mfa=$google_mfa, t.staff_sign_in_mfa_grace_until=$grace \
        WITH t, methods, google_mfa, grace WHERE methods <> $methods OR google_mfa <> $google_mfa OR grace <> coalesce($grace, '') \
        CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'staff_sign_in.changed', \
          before_methods:methods, before_google_satisfies_mfa:google_mfa, before_mfa_grace_until:grace, \
          after_methods:$methods, after_google_satisfies_mfa:$google_mfa, after_mfa_grace_until:coalesce($grace, ''), actor:$actor, at:datetime()})")
        .param("tenant", tenant)
        .param("methods", sign_in.methods.clone())
        .param("google_mfa", sign_in.google_satisfies_mfa)
        .param("grace", sign_in.mfa_grace_until.clone())
        .param("actor", actor.unwrap_or("platform-token"));
    tx.run(q).await.map_err(unavailable)
}

/// Replaces (or with `None` clears) the default UI language; a change is audited with its before and after.
async fn save_default_locale(tx: &mut Txn, tenant: &str, locale: Option<&str>, actor: Option<&str>) -> Result<(), Failure> {
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) WITH t, coalesce(t.default_locale, '') AS before \
        SET t.default_locale=$locale \
        WITH before WHERE before <> coalesce($locale, '') \
        CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'default_locale.changed', \
          before_locale:before, after_locale:coalesce($locale, ''), actor:$actor, at:datetime()})")
        .param("tenant", tenant)
        .param("locale", locale.map(str::to_owned))
        .param("actor", actor.unwrap_or("platform-token"));
    tx.run(q).await.map_err(unavailable)
}

/// Replaces (or with `None` clears) the region; a change is audited, since it moves school days and the currency.
async fn save_region(tx: &mut Txn, tenant: &str, region: Option<&str>, actor: Option<&str>) -> Result<(), Failure> {
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) WITH t, coalesce(t.region, '') AS before \
        SET t.region=$region \
        WITH before WHERE before <> coalesce($region, '') \
        CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'region.changed', \
          before_region:before, after_region:coalesce($region, ''), actor:$actor, at:datetime()})")
        .param("tenant", tenant)
        .param("region", region.map(str::to_owned))
        .param("actor", actor.unwrap_or("platform-token"));
    tx.run(q).await.map_err(unavailable)
}

/// Replaces (or with `None` clears) the read-aloud voice picks; a change is audited with its before and after keys.
async fn save_read_aloud_voices(tx: &mut Txn, tenant: &str, voices: Option<&ReadAloudVoices>, actor: &str) -> Result<(), Failure> {
    let pick = |f: fn(&ReadAloudVoices) -> &Option<String>| voices.and_then(|v| f(v).clone());
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) \
        WITH t, [coalesce(t.read_aloud_voice_en, ''), coalesce(t.read_aloud_voice_id, '')] AS before \
        SET t.read_aloud_voice_en=$en, t.read_aloud_voice_id=$id \
        WITH before, [coalesce($en, ''), coalesce($id, '')] AS after WHERE before <> after \
        CREATE (:TenantRegistryAudit {id:randomUUID(), tenant_id:$tenant, action:'read_aloud_voices.changed', \
          before:before, after:after, actor:$actor, at:datetime()})")
        .param("tenant", tenant)
        .param("en", pick(|v| &v.en))
        .param("id", pick(|v| &v.id))
        .param("actor", actor);
    tx.run(q).await.map_err(unavailable)
}

/// Moves the tenant to `to` when the ADR allows it; asking for the current status again is a no-op.
pub async fn set_status(graph: &Graph, tenant: &str, to: Status) -> Result<(), Failure> {
    let tenant = tenant.to_owned();
    in_txn(graph, move |tx| {
        Box::pin(async move {
            let (_, from) = lock(tx, &tenant).await?.ok_or_else(not_found)?;
            let from = from.ok_or_else(|| unavailable(()))?;
            if from == to {
                return Ok(());
            }
            if !from.can_move_to(to) {
                return Err(refuse(StatusCode::CONFLICT, "ILLEGAL_TRANSITION", json!({"from": from, "to": to})));
            }
            let q = query("MATCH (t:Tenant {tenant_id:$tenant}) SET t.status=$to, t.status_changed_at=datetime(), t.version=t.version+1, t.updated_at=datetime()")
                .param("tenant", tenant.as_str())
                .param("to", to.as_str());
            tx.run(q).await.map_err(unavailable)
        })
    })
    .await
}

/// Creates or updates a school of the tenant. A school id already used under another tenant, or held by
/// duplicate School nodes, is refused rather than merged.
pub async fn save_school(graph: &Graph, tenant: &str, school: &str, input: SchoolInput) -> Result<(), Failure> {
    let (tenant, school) = (tenant.to_owned(), school.to_owned());
    in_txn(graph, move |tx| Box::pin(async move { write_school(tx, &tenant, &school, &input).await })).await
}

/// `save_school` inside the caller's transaction.
pub(super) async fn write_school(tx: &mut Txn, tenant: &str, school: &str, input: &SchoolInput) -> Result<(), Failure> {
    let (tenant, school) = (tenant.to_owned(), school.to_owned());
    let (_, status) = lock(tx, &tenant).await?.ok_or_else(not_found)?;
    if status == Some(Status::Archived) {
        return Err(conflict("TENANT_ARCHIVED"));
    }
    let q = query("OPTIONAL MATCH (s:School {school_id:$school}) \
        RETURN count(CASE WHEN s.tenant_id=$tenant THEN 1 END) AS mine, count(CASE WHEN s.tenant_id<>$tenant THEN 1 END) AS other")
        .param("school", school.as_str())
        .param("tenant", tenant.as_str());
    let row = first(tx, q).await?.ok_or_else(|| unavailable(()))?;
    if row.get::<i64>("other").map_err(unavailable)? > 0 {
        return Err(conflict("SCHOOL_ID_TAKEN"));
    }
    if row.get::<i64>("mine").map_err(unavailable)? > 1 {
        return Err(conflict("DUPLICATE_SCHOOL"));
    }
    let q = query("MATCH (t:Tenant {tenant_id:$tenant}) \
        MERGE (s:School {tenant_id:$tenant, school_id:$school}) ON CREATE SET s.status='active', s.created_at=datetime() \
        SET s.school_name=$name, s.school_code=$code, s.grade_from=$from, s.grade_to=$to, s.time_zone=$zone, \
          s.updated_at=datetime() \
        MERGE (s)-[:BELONGS_TO_TENANT]->(t)")
        .param("tenant", tenant.as_str())
        .param("school", school.as_str())
        .param("name", input.name.clone())
        .param("code", input.code.clone())
        .param("from", input.grade_from)
        .param("to", input.grade_to)
        .param("zone", input.time_zone.clone());
    tx.run(q).await.map_err(unavailable)
}

/// The caller is a tenant-wide Owner of `tenant`: an active Owner without teams or schools whose own tenant it
/// is (ADR 0029 Decision 4), on its current staff credential. School-scoped Owners and other tenants refuse.
const TENANT_OWNER: &str = concat!(
    "MATCH(u:User {id:$subject})-[link:STAFF_MEMBER]->(a:StaffMember {id:$actor,membershipStatus:'ACTIVE'}) \
     WHERE u.staffMemberId=a.id AND 'owner' IN coalesce(a.roles,[]) AND size(coalesce(a.teamIds,[]))=0 \
     AND datetime.realtime().epochSeconds<$expires AND ",
    crate::tenancy::unscoped_in!("a", "$tenant"),
    " AND NOT EXISTS {MATCH(other:StaffMember {id:a.id}) WHERE other<>a} \
     AND NOT EXISTS {MATCH(u)-[other:STAFF_MEMBER]->() WHERE other<>link} RETURN a.id AS id, toLower(trim(coalesce(a.primaryEmail,''))) AS owner_email"
);

fn owner_check(actor: &AdminActor, tenant: &str) -> Query {
    query(TENANT_OWNER)
        .param("subject", actor.subject.as_str())
        .param("actor", actor.staff.as_str())
        .param("expires", actor.expires)
        .param("tenant", tenant)
}

/// Records one logo upload (who, when, which stored object) as the audit entry, after the same Owner and status
/// checks as a profile save. The Owner then saves the URL as `brand.logoUrl` through the profile.
pub async fn record_logo(graph: &Graph, actor: &AdminActor, tenant: &str, logo: &str) -> Result<(), Failure> {
    let (tenant, logo) = (tenant.to_owned(), logo.to_owned());
    let actor = (actor.subject.clone(), actor.staff.clone(), actor.expires);
    in_txn(graph, move |tx| {
        Box::pin(async move {
            let actor = AdminActor { subject: actor.0, staff: actor.1, expires: actor.2 };
            let (_, status) = lock(tx, &tenant).await?.ok_or_else(not_found)?;
            first(tx, owner_check(&actor, &tenant)).await?.ok_or_else(not_found)?;
            if !matches!(status, Some(Status::Trial | Status::Active)) {
                return Err(conflict("TENANT_NOT_ACTIVE"));
            }
            let q = query("MATCH (t:Tenant {tenant_id:$tenant}) CREATE (:TenantLogo {logo_id:$logo, tenant_id:$tenant, \
                uploaded_by_staff_member_id:$actor, uploaded_at:datetime()})-[:LOGO_OF]->(t)")
                .param("tenant", tenant.as_str())
                .param("logo", logo.as_str())
                .param("actor", actor.staff.as_str());
            tx.run(q).await.map_err(unavailable)
        })
    })
    .await
}

/// The tenant as its own Owner reads it; `None` (404) for an unknown tenant or one the caller does not own,
/// so another tenant's id reveals nothing.
pub async fn owner_profile(graph: &Graph, actor: &AdminActor, tenant: &str) -> Result<Option<Value>, Failure> {
    let mut rows = graph.execute(owner_check(actor, tenant)).await.map_err(unavailable)?;
    if rows.next().await.map_err(unavailable)?.is_none() {
        return Ok(None);
    }
    by_id(graph, tenant).await
}

/// Name and brand only, by the tenant's own Owner, with optimistic concurrency. A suspended or archived
/// tenant is read-only here; the platform changes its status.
pub async fn save_profile(graph: &Graph, actor: &AdminActor, tenant: &str, input: ProfileInput) -> Result<(), Failure> {
    let (tenant, actor) = (tenant.to_owned(), (actor.subject.clone(), actor.staff.clone(), actor.expires));
    in_txn(graph, move |tx| {
        Box::pin(async move {
            let actor = AdminActor { subject: actor.0, staff: actor.1, expires: actor.2 };
            let (version, status) = lock(tx, &tenant).await?.ok_or_else(not_found)?;
            // Checked after the tenant lock, so a membership ended meanwhile refuses.
            first(tx, owner_check(&actor, &tenant)).await?.ok_or_else(not_found)?;
            if !matches!(status, Some(Status::Trial | Status::Active)) {
                return Err(conflict("TENANT_NOT_ACTIVE"));
            }
            if version != input.expected_version {
                return Err(refuse(StatusCode::CONFLICT, "VERSION_CONFLICT", json!({"version": version})));
            }
            let q = query(&format!("MATCH (t:Tenant {{tenant_id:$tenant}}) SET t.name=$name, {BRAND_SET}, \
                t.version=t.version+1, t.updated_at=datetime(), t.updated_by_staff_member_id=$actor"));
            let q = brand_params(q, &input.brand)
                .param("tenant", tenant.as_str())
                .param("name", input.name.clone())
                .param("actor", actor.staff.as_str());
            tx.run(q).await.map_err(unavailable)?;
            if let Some(voices) = &input.read_aloud_voices {
                save_read_aloud_voices(tx, &tenant, voices.as_ref(), &actor.staff).await?;
            }
            Ok(())
        })
    })
    .await
}
