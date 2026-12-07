//! ADR 0029 Decision 11 (T8): a caller of tenant A gets 403 or 404 on every tenant-B id it can name, in reads
//! and writes; an unscoped Owner of A reaches only A's schools; TENANT-001 (members without tenantIds) is unchanged.
//! Tagged nodes on a disposable graph; other tests' data is left alone.
use super::LEGACY_TENANT_ID;
use crate::handlers::auth_helper::AdminActor;
use crate::repositories::lead_repository::RepositoryError;
use crate::repositories::sis_repository as sis;
use crate::tenant_registry::{model::ProfileInput, repository as registry};
use neo4rs::{query, Graph};

struct Two {
    tag: String,
    a: String,
    b: String,
    tenant_b: String,
    sec_a: String,
    sec_b: String,
}

fn actor(t: &Two, who: &str) -> AdminActor {
    AdminActor {
        subject: format!("{}-{who}-user", t.tag),
        staff: format!("{}-{who}", t.tag),
        expires: chrono::Utc::now().timestamp() + 600,
    }
}
fn denied<T>(r: Result<T, RepositoryError>, what: &str) {
    match r {
        Err(RepositoryError::NotFound) => {}
        Err(RepositoryError::DbError(code)) if code == "FORBIDDEN" => {}
        Err(other) => panic!("{what}: expected 403/404, got {other}"),
        Ok(_) => panic!("{what}: expected 403/404, got a result"),
    }
}
fn input(t: &Two, school: &str, tenant: Option<&str>) -> sis::CreateSectionInput {
    sis::CreateSectionInput {
        school_id: school.into(),
        tenant_id: tenant.map(Into::into),
        name: format!("{} class", t.tag),
        year_group: "Grade 7".into(),
        academic_year: "2026/2027".into(),
    }
}
async fn owner_fragment(g: &Graph, staff: &str, school: &str, tenant: &str) -> bool {
    let q = query(&format!(
        "MATCH(p:StaffMember {{id:$id}}) WHERE {} RETURN p.id AS id",
        crate::school_portal::staff_capability::owner("p", "$school", "$tenant")
    ))
    .param("id", staff)
    .param("school", school)
    .param("tenant", tenant);
    g.execute(q).await.unwrap().next().await.unwrap().is_some()
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn tenant_a_callers_never_reach_tenant_b() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert!(uri.starts_with("127.0.0.1:"), "a disposable local graph only");
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
    let tag = format!("iso{}", uuid::Uuid::new_v4().simple());
    let t = Two {
        a: format!("{tag}-SA"),
        b: format!("{tag}-SB"),
        tenant_b: format!("TB-{}", &tag[3..15]).to_uppercase(),
        sec_a: format!("{tag}-sec-a"),
        sec_b: format!("{tag}-sec-b"),
        tag,
    };
    // Tenant A is TENANT-001 as it is today: its Owner has no tenantIds and no schoolIds.
    for (who, roles, schools, tenants) in [
        ("legacy-owner", vec!["owner"], vec![], vec![]),
        ("owner-b", vec!["owner"], vec![], vec![t.tenant_b.clone()]),
        ("admin-b", vec!["school_admin"], vec![t.b.clone()], vec![t.tenant_b.clone()]),
        ("admin-a", vec!["school_admin"], vec![t.a.clone()], vec![LEGACY_TENANT_ID.to_string()]),
    ] {
        let a = actor(&t, who);
        g.run(query("CREATE(:User {id:$subject,staffMemberId:$staff,iso:$tag})-[:STAFF_MEMBER]->(:StaffMember {id:$staff,membershipStatus:'ACTIVE',roles:$roles,schoolIds:$schools,tenantIds:$tenants,teamIds:[],iso:$tag})")
            .param("subject", a.subject).param("staff", a.staff).param("roles", roles).param("schools", schools).param("tenants", tenants).param("tag", t.tag.as_str()))
            .await
            .unwrap();
    }
    g.run(query("CREATE(:School {school_id:$a,tenant_id:$t1,iso:$tag}) CREATE(:School {school_id:$b,tenant_id:$tb,iso:$tag}) \
        CREATE(:Section {section_id:$sa,school_id:$a,tenant_id:$t1,name:'A',year_group:'Grade 7',academic_year:'2026/2027',status:'active',iso:$tag}) \
        CREATE(:Section {section_id:$sb,school_id:$b,tenant_id:$tb,name:'B',year_group:'Grade 7',academic_year:'2026/2027',status:'active',iso:$tag}) \
        CREATE(:Tenant {tenant_id:$tb,name:'Yayasan B',status:'active',version:1,iso:$tag})")
        .param("a", t.a.as_str()).param("b", t.b.as_str()).param("t1", LEGACY_TENANT_ID).param("tb", t.tenant_b.as_str())
        .param("sa", t.sec_a.as_str()).param("sb", t.sec_b.as_str()).param("tag", t.tag.as_str()))
        .await
        .unwrap();
    // The registry entry of TENANT-001 may already exist on this graph; only one made here is removed.
    g.run(query("MERGE(t:Tenant {tenant_id:$t1}) ON CREATE SET t.name='IIEC',t.status='active',t.version=1,t.iso=$tag")
        .param("t1", LEGACY_TENANT_ID).param("tag", t.tag.as_str()))
        .await
        .unwrap();

    checks(&g, &t).await;
    g.run(query("MATCH(n {iso:$tag}) DETACH DELETE n").param("tag", t.tag.as_str())).await.unwrap();
    g.run(query("MATCH(n:Section) WHERE n.name=$name DETACH DELETE n").param("name", format!("{} class", t.tag))).await.unwrap();
}

async fn checks(g: &Graph, t: &Two) {
    let (legacy, owner_b, admin_b, admin_a) =
        (actor(t, "legacy-owner"), actor(t, "owner-b"), actor(t, "admin-b"), actor(t, "admin-a"));

    // Writes by id or school of the other tenant: refused, and the tenant is never taken from the caller's word.
    denied(sis::create_section(g, &owner_b, &input(t, &t.a, None)).await, "owner B creates in A");
    denied(sis::create_section(g, &owner_b, &input(t, &t.a, Some(&t.tenant_b))).await, "owner B names its tenant for A's school");
    denied(sis::create_section(g, &admin_b, &input(t, &t.a, None)).await, "admin B creates in A");
    denied(sis::create_section(g, &legacy, &input(t, &t.b, None)).await, "TENANT-001 Owner creates in B");
    denied(sis::create_section(g, &admin_a, &input(t, &t.b, Some(LEGACY_TENANT_ID))).await, "admin A names A for B's school");
    denied(sis::set_section_status(g, &owner_b, &t.sec_a, "archived").await, "owner B archives A's class");
    denied(sis::set_section_status(g, &legacy, &t.sec_b, "archived").await, "TENANT-001 Owner archives B's class");
    // Reads by id.
    denied(sis::find_section_by_id(g, &owner_b, &t.sec_a).await, "owner B reads A's class");
    denied(sis::find_section_by_id(g, &legacy, &t.sec_b).await, "TENANT-001 Owner reads B's class");
    denied(sis::list_section_members(g, &admin_b, &t.sec_a).await, "admin B lists A's class");

    // Each unscoped Owner reaches its own tenant: the class is created there, and lists show only its own.
    let made_b = sis::create_section(g, &owner_b, &input(t, &t.b, None)).await.unwrap();
    assert_eq!((made_b.tenantId.as_str(), made_b.schoolId.as_str()), (t.tenant_b.as_str(), t.b.as_str()));
    let made_a = sis::create_section(g, &legacy, &input(t, &t.a, None)).await.unwrap();
    assert_eq!(made_a.tenantId, LEGACY_TENANT_ID, "TENANT-001 unchanged");
    let mine = |rows: Vec<crate::models::section_model::Section>| {
        let mut ids: Vec<String> = rows.into_iter().filter(|s| s.schoolId == t.a || s.schoolId == t.b).map(|s| s.tenantId).collect();
        ids.dedup();
        ids
    };
    let all = sis::ListSectionFilters::default();
    assert_eq!(mine(sis::list_sections(g, &owner_b, &all).await.unwrap()), vec![t.tenant_b.clone()]);
    assert_eq!(mine(sis::list_sections(g, &legacy, &all).await.unwrap()), vec![LEGACY_TENANT_ID.to_string()]);
    assert!(sis::find_section_by_id(g, &legacy, &t.sec_a).await.is_ok());
    assert!(sis::find_section_by_id(g, &owner_b, &t.sec_b).await.is_ok());

    // The shared Owner fragment most school-portal routes use.
    for (who, school, tenant, expected) in [
        ("legacy-owner", &t.a, LEGACY_TENANT_ID, true),
        ("legacy-owner", &t.b, t.tenant_b.as_str(), false),
        ("owner-b", &t.b, t.tenant_b.as_str(), true),
        ("owner-b", &t.a, LEGACY_TENANT_ID, false),
        // A pair that mixes the two tenants matches no School node.
        ("owner-b", &t.a, t.tenant_b.as_str(), false),
    ] {
        let staff = format!("{}-{who}", t.tag);
        assert_eq!(owner_fragment(g, &staff, school, tenant).await, expected, "{who} {school} {tenant}");
    }

    // Tenant profile: only the tenant's own tenant-wide Owner, and never status, plan or entitlements.
    let profile = |version: i64| ProfileInput {
        expected_version: version,
        name: "Yayasan B Baru".into(),
        brand: serde_json::from_value(serde_json::json!({"shortName":"YB","letterhead":{"lines":["YAYASAN B"]},"emailColour":"#0a0b0c"}))
            .unwrap(),
        read_aloud_voices: None,
    };
    assert!(registry::owner_profile(g, &legacy, &t.tenant_b).await.unwrap().is_none());
    assert!(registry::owner_profile(g, &admin_b, &t.tenant_b).await.unwrap().is_none(), "school-scoped staff");
    assert!(registry::owner_profile(g, &owner_b, LEGACY_TENANT_ID).await.unwrap().is_none());
    assert!(registry::owner_profile(g, &legacy, LEGACY_TENANT_ID).await.unwrap().is_some());
    let code = |r: Result<(), crate::academic_staffing::repository::Failure>| r.unwrap_err().0.as_u16();
    assert_eq!(code(registry::save_profile(g, &owner_b, LEGACY_TENANT_ID, profile(1)).await), 404);
    assert_eq!(code(registry::save_profile(g, &legacy, &t.tenant_b, profile(1)).await), 404);
    assert_eq!(code(registry::save_profile(g, &admin_b, &t.tenant_b, profile(1)).await), 404);
    assert_eq!(code(registry::save_profile(g, &owner_b, &t.tenant_b, profile(7)).await), 409);
    registry::save_profile(g, &owner_b, &t.tenant_b, profile(1)).await.unwrap();
    let saved = registry::owner_profile(g, &owner_b, &t.tenant_b).await.unwrap().unwrap();
    assert_eq!((saved["name"].as_str(), saved["version"].as_i64(), saved["status"].as_str()), (Some("Yayasan B Baru"), Some(2), Some("active")));
    assert_eq!(saved["brand"]["shortName"], "YB");
    assert_eq!(saved["brand"]["letterhead"]["lines"], serde_json::json!(["YAYASAN B"]));
    assert_eq!(saved["brand"]["emailColour"], "#0a0b0c");
    // Logo upload audit: the same Owner rule, so another tenant's Owner and school-scoped staff get 404.
    assert_eq!(code(registry::record_logo(g, &owner_b, LEGACY_TENANT_ID, "logo-1").await), 404);
    assert_eq!(code(registry::record_logo(g, &legacy, &t.tenant_b, "logo-1").await), 404);
    assert_eq!(code(registry::record_logo(g, &admin_b, &t.tenant_b, "logo-1").await), 404);
    registry::record_logo(g, &owner_b, &t.tenant_b, "logo-1").await.unwrap();
    g.run(query("MATCH(t:Tenant {tenant_id:$tb}) SET t.status='suspended'").param("tb", t.tenant_b.as_str())).await.unwrap();
    assert_eq!(code(registry::save_profile(g, &owner_b, &t.tenant_b, profile(2)).await), 409, "suspended is read-only");
    assert_eq!(code(registry::record_logo(g, &owner_b, &t.tenant_b, "logo-2").await), 409);
    let mut rows = g
        .execute(query("MATCH(l:TenantLogo)-[:LOGO_OF]->(:Tenant {tenant_id:$tb}) RETURN l.uploaded_by_staff_member_id AS by")
            .param("tb", t.tenant_b.as_str()))
        .await
        .unwrap();
    let row = rows.next().await.unwrap().expect("one audit entry");
    assert_eq!(row.get::<String>("by").unwrap(), owner_b.staff);
    assert!(rows.next().await.unwrap().is_none());
    g.run(query("MATCH(l:TenantLogo {tenant_id:$tb}) DETACH DELETE l").param("tb", t.tenant_b.as_str())).await.unwrap();
}

/// ADR 0029 Decision 15: the same email is a TENANT-001 parent and a tenant-B parent. The Parent
/// rule (`PARENT`) reaches a lead's Students only through the User of the lead's own tenant, even
/// across a stray `HAS_APPLICATION` edge from the other tenant's User.
#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn same_email_parent_of_another_tenant_never_reaches_the_lead() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert!(uri.starts_with("127.0.0.1:"), "a disposable local graph only");
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
    let tag = format!("iso{}", uuid::Uuid::new_v4().simple());
    g.run(query("CREATE(one:User {id:$tag+'-one',email:$tag+'@example.test',role:'parent',iso:$tag})-[:HAS_APPLICATION]->(l:Lead {lead_id:$tag+'-lead',email:$tag+'@example.test',status:'verified',iso:$tag})-[:HAS_STUDENT]->(:Student {studentId:$tag+'-child',iso:$tag}) CREATE(two:User {id:$tag+'-two',email:$tag+'@example.test',parentEmail:$tag+'@example.test',tenantId:'TB-'+$tag,role:'parent',iso:$tag})-[:HAS_APPLICATION]->(l)").param("tag", tag.as_str())).await.unwrap();
    let parents = |sub: String| {
        let g = g.clone();
        async move {
            let mut rows = g
                .execute(query(&format!("{} RETURN collect(DISTINCT u.id) AS ids", crate::school_portal::repository::PARENT)).param("sub", sub))
                .await
                .unwrap();
            rows.next().await.unwrap().unwrap().get::<Vec<String>>("ids").unwrap()
        }
    };
    assert_eq!(parents(format!("{tag}-lead")).await, vec![format!("{tag}-one")]);
    assert!(parents(format!("{tag}-two")).await.is_empty());
    assert_eq!(parents(format!("{tag}-one")).await, vec![format!("{tag}-one")]);
    g.run(query("MATCH(n {iso:$tag}) DETACH DELETE n").param("tag", tag.as_str())).await.unwrap();
}

/// ADR 0035 ownership gaps (2026-12-07): locks, Parent replies and Parent audits written for tenant A and
/// tenant B under the same ids carry their own tenant, B's Parent reads and answers nothing of A's, and the
/// prepared backfill gives keyless rows of either tenant back their owner.
#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn derived_rows_carry_their_tenant() {
    use crate::school_portal::model::{ParentPreferences, Rsvp};
    use crate::school_portal::repository as portal;
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert!(
        uri.starts_with("127.0.0.1:"),
        "a disposable local graph only"
    );
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password")
        .await
        .unwrap();
    let tag = format!("iso{}", uuid::Uuid::new_v4().simple());
    let tenant_b = format!("TB-{}", &tag[3..15]).to_uppercase();
    let school = format!("{tag}-school");
    let tenants = [LEGACY_TENANT_ID.to_string(), tenant_b.clone()];

    // The same school id locked by both tenants: two lock rows, each with its own tenant and school.
    for tenant in &tenants {
        let mut tx = g.start_txn().await.unwrap();
        assert!(crate::learning_access::timetable::repository::lock_school(
            &mut tx, &school, tenant
        )
        .await
        .is_ok());
        tx.commit().await.unwrap();
    }
    let mut rows = g
        .execute(query("MATCH(l:EducationCalendarLock) WHERE l.school_id=$school RETURN l.tenant_id AS tenant,l.key AS key").param("school", school.as_str()))
        .await
        .unwrap();
    let mut locks = vec![];
    while let Some(row) = rows.next().await.unwrap() {
        locks.push((
            row.get::<String>("tenant").unwrap(),
            row.get::<String>("key").unwrap(),
        ));
    }
    locks.sort();
    let mut expected_locks: Vec<_> = tenants
        .iter()
        .map(|t| (t.clone(), format!("{t}|{school}")))
        .collect();
    expected_locks.sort();
    assert_eq!(locks, expected_locks);

    // One Parent per tenant (A = TENANT-001 without tenant properties, as today); each class received an
    // announcement with the same id that asks for approval.
    let payload = r#"{"kind":"announcement","id":"ann-1","title":"Trip","body":"Permission","note":"","priority":"normal","approval":true,"due_date":null,"due_time":null}"#;
    for (side, tenant) in [("a", None), ("b", Some(tenant_b.as_str()))] {
        g.run(query("CREATE(u:User {id:$tag+'-u'+$side,email:$tag+$side+'@example.test',role:'parent',iso:$tag})-[:HAS_APPLICATION]->(l:Lead {lead_id:$tag+'-l'+$side,email:$tag+$side+'@example.test',status:'verified',iso:$tag})-[:HAS_STUDENT]->(s:Student {studentId:$tag+'-k'+$side,iso:$tag})-[:ENROLLED_AS]->(:EnrolledStudent {status:'active',school_id:$school,tenant_id:$owner,iso:$tag})-[:ENROLLED_IN]->(sec:Section {section_id:$tag+'-sec'+$side,status:'active',school_id:$school,tenant_id:$owner,iso:$tag}) \
            CREATE(:SchoolPublishedRecord {key:sec.section_id+'|announcement|ann-1',kind:'announcement',student_id:'',payload:$payload,created_at:datetime(),iso:$tag})-[:FOR_SECTION]->(sec) \
            FOREACH(t IN CASE WHEN $legacy THEN [] ELSE [$owner] END | SET u.tenantId=t,l.tenant_id=t)")
            .param("tag", tag.as_str()).param("side", side).param("school", school.as_str()).param("owner", tenant.unwrap_or(LEGACY_TENANT_ID)).param("legacy", tenant.is_none()).param("payload", payload))
            .await
            .unwrap();
    }
    let (ua, ub, ka, kb) = (
        format!("{tag}-ua"),
        format!("{tag}-ub"),
        format!("{tag}-ka"),
        format!("{tag}-kb"),
    );
    let answer = |student: &str, response: &str| Rsvp {
        student_id: student.into(),
        response: response.into(),
    };
    assert!(portal::rsvp(&g, &ua, "ann-1", &answer(&ka, "approved"))
        .await
        .unwrap());
    assert!(portal::rsvp(&g, &ub, "ann-1", &answer(&kb, "rejected"))
        .await
        .unwrap());
    // B's Parent naming A's child answers nothing.
    assert!(!portal::rsvp(&g, &ub, "ann-1", &answer(&ka, "rejected"))
        .await
        .unwrap());
    assert!(portal::mark_read(&g, &ub, "ann-1").await.unwrap());
    let prefs = ParentPreferences {
        version: 0,
        locale: "en".into(),
        theme: "system".into(),
        notifications: true,
        notification_categories: None,
    };
    assert!(portal::preferences(&g, &ua, &prefs).await.unwrap());
    assert!(portal::preferences(&g, &ub, &prefs).await.unwrap());

    let owned = |g: Graph, tag: String| async move {
        let mut rows = g
            .execute(query("MATCH(r:SchoolRsvp) WHERE r.key STARTS WITH $tag RETURN r.key AS key,r.tenant_id AS tenant,r.school_id AS school,r.record_key AS record ORDER BY key").param("tag", tag.as_str()))
            .await
            .unwrap();
        let mut out = vec![];
        while let Some(r) = rows.next().await.unwrap() {
            out.push([
                r.get::<String>("key").unwrap(),
                r.get::<String>("tenant").unwrap(),
                r.get::<String>("school").unwrap(),
                r.get::<String>("record").unwrap(),
            ]);
        }
        let mut audits = g
            .execute(query("MATCH(a:SchoolPortalAudit {kind:'preferences'}) WHERE a.actor_id STARTS WITH $tag RETURN a.tenant_id AS tenant ORDER BY a.actor_id").param("tag", tag.as_str()))
            .await
            .unwrap();
        let mut audit = vec![];
        while let Some(r) = audits.next().await.unwrap() {
            audit.push(r.get::<String>("tenant").unwrap());
        }
        (out, audit)
    };
    let expected = (
        vec![
            [
                format!("{ua}|{ka}|{tag}-seca|announcement|ann-1"),
                LEGACY_TENANT_ID.to_string(),
                school.clone(),
                format!("{tag}-seca|announcement|ann-1"),
            ],
            [
                format!("{ub}|{kb}|{tag}-secb|announcement|ann-1"),
                tenant_b.clone(),
                school.clone(),
                format!("{tag}-secb|announcement|ann-1"),
            ],
        ],
        tenants.to_vec(),
    );
    assert_eq!(owned(g.clone(), tag.clone()).await, expected);

    let shown = |g: Graph, sub: String| async move {
        let snapshot = portal::parent_snapshot(&g, &sub).await.unwrap();
        snapshot["announcements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["studentId"].as_str().unwrap().to_string(),
                    a["response"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shown(g.clone(), ua.clone()).await,
        vec![(ka.clone(), "approved".to_string())]
    );
    assert_eq!(
        shown(g.clone(), ub.clone()).await,
        vec![(kb.clone(), "rejected".to_string())]
    );

    // Rows written before the fix have no tenant: A's still count as TENANT-001, B's stay hidden from B
    // until the prepared backfill gives them back their tenant.
    g.run(query("MATCH(n) WHERE (n:SchoolRsvp AND n.key STARTS WITH $tag) OR (n:EducationCalendarLock AND n.school_id=$school) OR (n:SchoolPortalAudit AND n.actor_id STARTS WITH $tag) REMOVE n.tenant_id,n.school_id,n.record_key")
        .param("tag", tag.as_str()).param("school", school.as_str()))
        .await
        .unwrap();
    assert_eq!(
        shown(g.clone(), ua.clone()).await,
        vec![(ka.clone(), "approved".to_string())]
    );
    assert_eq!(
        shown(g.clone(), ub.clone()).await,
        vec![(kb.clone(), String::new())]
    );
    let backfill = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/tenant-backfill/20261207-tenant-ownership-gaps.apply.cypher"
    ))
    .unwrap();
    let statements: String = backfill
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for _ in 0..2 {
        // Twice: the second run changes nothing.
        for statement in statements
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            g.run(query(statement)).await.unwrap();
        }
    }
    assert_eq!(owned(g.clone(), tag.clone()).await, expected);
    assert_eq!(
        shown(g.clone(), ub.clone()).await,
        vec![(kb.clone(), "rejected".to_string())]
    );
    let mut locks = g
        .execute(query("MATCH(l:EducationCalendarLock) WHERE l.key ENDS WITH '|'+$school RETURN collect(l.tenant_id+'|'+l.school_id=l.key) AS ok").param("school", school.as_str()))
        .await
        .unwrap();
    assert_eq!(
        locks
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<Vec<bool>>("ok")
            .unwrap(),
        vec![true, true]
    );
    drop(locks);

    g.run(query("MATCH(n) WHERE n.iso=$tag OR (n:SchoolRsvp AND n.key STARTS WITH $tag) OR (n:EducationCalendarLock AND n.key ENDS WITH '|'+$school) OR (n:SchoolPortalAudit AND n.actor_id STARTS WITH $tag) DETACH DELETE n")
        .param("tag", tag.as_str()).param("school", school.as_str()))
        .await
        .unwrap();
}
