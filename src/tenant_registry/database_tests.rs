use super::*;
use neo4rs::{query, Graph};

const BOLT: &str = "127.0.0.1:3223";

fn state(g: &Graph) -> AppState {
    AppState {
        graph: g.clone(),
        config: AppConfig {
            tenant_registry_admin_token: Some("a".repeat(32)),
            tenant_registry_read_token: Some("r".repeat(32)),
            ..Default::default()
        },
        http_client: reqwest::Client::new(),
    }
}
fn token(t: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("x-internal-token", t.parse().unwrap());
    h
}
fn admin() -> HeaderMap {
    token(&"a".repeat(32))
}
fn read() -> HeaderMap {
    token(&"r".repeat(32))
}
fn tenant_body(v: Value) -> Result<Json<TenantInput>, JsonRejection> {
    Ok(Json(serde_json::from_value(v).unwrap()))
}
fn code(r: Result<Json<Value>, Failure>) -> (u16, String) {
    let (s, body) = r.unwrap_err();
    (s.as_u16(), body.0["error"]["code"].as_str().unwrap_or("").to_owned())
}
async fn snapshot(g: &Graph) -> Vec<String> {
    let mut rows = g
        .execute(query(
            "MATCH (n) WITH count(n) AS nodes MATCH ()-[r]->() WITH nodes, count(r) AS rels \
             MATCH (t:Tenant) WITH nodes, rels, t ORDER BY t.tenant_id \
             WITH nodes, rels, collect(t.tenant_id+'@'+t.version+'@'+toString(t.updated_at)) AS tenants \
             MATCH (s:School) WITH nodes, rels, tenants, s ORDER BY s.school_id \
             WITH nodes, rels, tenants, collect(s.school_id+'|'+coalesce(s.school_name,'')+'|'+coalesce(s.school_code,'')+'|'+coalesce(toString(s.grade_from),'')+'-'+coalesce(toString(s.grade_to),'')) AS schools \
             RETURN [toString(nodes), toString(rels)] + tenants + schools AS snap",
        ))
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap().get("snap").unwrap()
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn registry_migration_is_idempotent_and_the_platform_api_guards_its_writes() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert_eq!(uri, BOLT);
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
    g.run(query("MATCH(n) DETACH DELETE n")).await.unwrap();
    // Existing data as payment-services' seed and the staging clean-up left it; one IIHS carries the old `name`.
    g.run(query(
        "CREATE(:School {school_id:'SCH-IISS',tenant_id:'TENANT-001',school_code:'IISS',school_name:'International Islamic Secondary School',status:'active'}) \
         CREATE(:School {school_id:'SCH-IIHS',tenant_id:'TENANT-001',name:'International Islamic High School',status:'active'}) \
         CREATE(:School {school_id:'SCH-OTHER',tenant_id:'TENANT-OTHER',school_name:'Elsewhere'})",
    ))
    .await
    .unwrap();

    // Migration: TENANT-001 is registered with its schools, ids unchanged; a second run changes nothing.
    init(&g).await.unwrap();
    let first = snapshot(&g).await;
    init(&g).await.unwrap();
    assert_eq!(snapshot(&g).await, first);
    let s = state(&g);
    let Json(iiec) = get_tenant(State(s.clone()), read(), Path("TENANT-001".into())).await.unwrap();
    assert_eq!(iiec["name"], "IIEC");
    assert_eq!(iiec["status"], "active");
    assert_eq!(iiec["version"], 3, "0010 registers it, 0011 fills the letterhead fields, 0012 the staff domain");
    assert_eq!(iiec["staffEmailDomains"], json!(["iiec.school"]));
    assert_eq!(iiec["defaultLocale"], Value::Null, "IIEC keeps each web app's own default language");
    assert_eq!(iiec["studentGuide"], Value::Null, "IIEC keeps the web's built-in guide (Nadia)");
    assert_eq!(
        iiec["staffSignIn"],
        json!({"methods":["google"],"googleSatisfiesMfa":true,"mfaGraceUntil":null}),
        "no stored setting: the first tenant's default (ADR 0031)"
    );
    assert_eq!(iiec["brand"]["logoUrl"], "/brand/iiec-logo.png");
    assert_eq!(iiec["brand"]["shortName"], "IIEC");
    assert_eq!(iiec["brand"]["letterhead"], json!({"lines":["IIEC SCHOOL","Admissions Office"]}));
    assert_eq!(iiec["brand"]["emailColour"], Value::Null, "IIEC keeps each email template's own colour");
    assert_eq!(iiec["brand"]["contact"], json!({"phone":null,"email":null,"addressLines":[]}), "IIEC has no registry contact");
    assert_eq!(iiec["hosts"].as_array().unwrap().len(), 9);
    assert_eq!(
        iiec["schools"],
        json!([
            {"schoolId":"SCH-IIHS","name":"International Islamic High School","code":"IIHS","gradeFrom":10,"gradeTo":12,"status":"active",
             "timeZone":"Asia/Jakarta","ownTimeZone":null},
            {"schoolId":"SCH-IISS","name":"International Islamic Secondary School","code":"IISS","gradeFrom":7,"gradeTo":9,"status":"active",
             "timeZone":"Asia/Jakarta","ownTimeZone":null}
        ])
    );
    assert_eq!(
        iiec["region"],
        json!({"key":null,"timeZone":"Asia/Jakarta","currency":"IDR","country":"ID"}),
        "IIEC has no stored region and reads as Indonesia, exactly as before"
    );
    assert_eq!(iiec["legalLinks"], Value::Null, "IIEC keeps the product's legal wording");
    let find = |host: Option<&str>, domain: Option<&str>| {
        let q = Lookup { host: host.map(str::to_owned), staff_email_domain: domain.map(str::to_owned) };
        get_by_lookup(State(s.clone()), read(), Ok(Query(q)))
    };
    let lookup = |host: &str| find(Some(host), None);
    let by_domain = |domain: &str| find(None, Some(domain));
    assert_eq!(lookup("Parent.TWSI.school").await.unwrap()["tenantId"], "TENANT-001");
    assert_eq!(code(lookup("unknown.example.com").await), (404, "TENANT_NOT_FOUND".into()));
    assert_eq!(code(lookup("not a host").await), (400, "INVALID_INPUT".into()));
    // Staff email domain lookup (Auth staff sign-in): normalised, 404 when unknown, exactly one key.
    assert_eq!(by_domain("IIEC.school").await.unwrap().0, iiec);
    assert_eq!(code(by_domain("other.example.id").await), (404, "TENANT_NOT_FOUND".into()));
    assert_eq!(code(by_domain("@iiec.school").await), (400, "INVALID_INPUT".into()));
    assert_eq!(code(find(Some("parent.twsi.school"), Some("iiec.school")).await), (400, "INVALID_INPUT".into()));
    assert_eq!(code(find(None, None).await), (400, "INVALID_INPUT".into()));
    assert_eq!(code(get_by_lookup(State(s.clone()), token("x"), Ok(Query(Lookup { host: None, staff_email_domain: Some("iiec.school".into()) }))).await).0, 401);

    // Callers without the right token are refused, and nothing is written.
    let create = |headers: HeaderMap, v: Value| put_tenant(State(s.clone()), headers, Path("TENANT-002".into()), tenant_body(v));
    let new = json!({"expectedVersion":0,"name":"Yayasan Contoh","plan":"standard","entitlements":["learning"],"hosts":["contoh.example.id"],
        "staffEmailDomains":["contoh.example.id"]});
    // A domain another tenant owns is refused on create, and nothing is written.
    let mut iiec_domain = new.clone();
    iiec_domain["staffEmailDomains"] = json!(["contoh.example.id", "IIEC.school"]);
    let (status, body) = create(admin(), iiec_domain).await.unwrap_err();
    assert_eq!((status.as_u16(), body.0["error"]["code"].clone()), (409, json!("STAFF_EMAIL_DOMAIN_TAKEN")));
    assert_eq!(body.0["error"]["staffEmailDomain"], "iiec.school");
    assert!(repository::by_id(&g, "TENANT-002").await.unwrap().is_none());
    assert_eq!(code(by_domain("contoh.example.id").await).0, 404, "the refused create left no domain behind");
    assert_eq!(code(create(read(), new.clone()).await).0, 401);
    assert_eq!(code(create(HeaderMap::new(), new.clone()).await).0, 401);
    assert_eq!(code(get_tenant(State(s.clone()), token("x"), Path("TENANT-001".into())).await).0, 401);
    assert!(repository::by_id(&g, "TENANT-002").await.unwrap().is_none());

    // Create, then a second create and a stale update conflict.
    let Json(created) = create(admin(), new.clone()).await.unwrap();
    assert_eq!((created["status"].clone(), created["version"].clone()), (json!("trial"), json!(1)));
    assert_eq!(code(create(admin(), new.clone()).await), (409, "TENANT_EXISTS".into()));
    let stale = json!({"expectedVersion":5,"name":"X","staffEmailDomains":["contoh.example.id"]});
    assert_eq!(code(create(admin(), stale).await), (409, "VERSION_CONFLICT".into()));
    assert_eq!(code(put_tenant(State(s.clone()), admin(), Path("TENANT-404".into()), tenant_body(json!({"expectedVersion":1,"name":"X","staffEmailDomains":["x.example.id"]}))).await).0, 404);
    assert_eq!(code(put_tenant(State(s.clone()), admin(), Path("tenant-2".into()), tenant_body(new.clone())).await).0, 400);

    // Hosts are unique across tenants; a refused update leaves no orphan host behind.
    let steal = json!({"expectedVersion":1,"name":"Yayasan Contoh","hosts":["contoh.example.id","portal.twsi.school","fresh.example.id"],
        "staffEmailDomains":["contoh.example.id"]});
    assert_eq!(code(create(admin(), steal).await), (409, "HOST_TAKEN".into()));
    assert!(lookup("fresh.example.id").await.is_err());
    assert_eq!(created["brand"]["letterhead"], json!({"lines":[]}));
    assert_eq!(created["brand"]["shortName"], Value::Null);
    let brand = json!({"displayName":"Contoh","primaryColor":"#112233","shortName":"Contoh",
        "letterhead":{"lines":["YAYASAN CONTOH","Jl. Contoh 1"]},"emailColour":"#223344",
        "contact":{"phone":"+62 21 555 0101","email":"keuangan@contoh.example.id","addressLines":["Jl. Contoh No. 1"]}});
    assert_eq!(created["brand"]["contact"], json!({"phone":null,"email":null,"addressLines":[]}));
    assert_eq!(code(create(admin(), json!({"expectedVersion":1,"name":"X","brand":{"contact":{"email":"x@y.id?bcc=z@w.id"}},"staffEmailDomains":["contoh.example.id"]})).await).0, 400);
    assert_eq!(code(create(admin(), json!({"expectedVersion":1,"name":"X","brand":{"shortName":"A".repeat(33)},"staffEmailDomains":["contoh.example.id"]})).await).0, 400);
    let steal_domain = json!({"expectedVersion":1,"name":"Yayasan Contoh","staffEmailDomains":["guru.contoh.example.id","iiec.school"]});
    assert_eq!(code(create(admin(), steal_domain).await), (409, "STAFF_EMAIL_DOMAIN_TAKEN".into()));
    assert_eq!(code(by_domain("guru.contoh.example.id").await).0, 404, "a refused update leaves no orphan domain");
    let Json(updated) = create(admin(), json!({"expectedVersion":1,"name":"Yayasan Contoh Pendidikan","hosts":["app.contoh.example.id"],
        "brand":brand.clone(),"staffEmailDomains":["guru.contoh.example.id","contoh.example.id"]})).await.unwrap();
    assert_eq!(updated["staffEmailDomains"], json!(["contoh.example.id","guru.contoh.example.id"]));
    assert_eq!(by_domain("guru.contoh.example.id").await.unwrap()["tenantId"], "TENANT-002");
    assert_eq!(updated["version"], 2);
    assert_eq!(updated["brand"], json!({"displayName":"Contoh","logoUrl":null,"primaryColor":"#112233","secondaryColor":null,
        "accentColor":null,"shortName":"Contoh","letterhead":{"lines":["YAYASAN CONTOH","Jl. Contoh 1"]},"emailColour":"#223344",
        "contact":{"phone":"+62 21 555 0101","email":"keuangan@contoh.example.id","addressLines":["Jl. Contoh No. 1"]}}));
    assert_eq!(updated["hosts"], json!(["app.contoh.example.id"]));
    assert_eq!(updated["plan"], Value::Null);
    assert!(lookup("contoh.example.id").await.is_err(), "the dropped host is free again");
    // Dropping a domain frees it for another tenant.
    let Json(fewer) = create(admin(), json!({"expectedVersion":2,"name":"Yayasan Contoh Pendidikan","hosts":["app.contoh.example.id"],
        "brand":brand.clone(),"staffEmailDomains":["contoh.example.id"]})).await.unwrap();
    assert_eq!(fewer["staffEmailDomains"], json!(["contoh.example.id"]));
    assert_eq!(code(by_domain("guru.contoh.example.id").await).0, 404);

    // Schools: create, update, and ids that belong elsewhere are refused.
    let school = |t: &str, id: &str, v: Value| {
        put_school(State(s.clone()), admin(), Path((t.into(), id.into())), Ok(Json(serde_json::from_value(v).unwrap())))
    };
    let Json(with_school) = school("TENANT-002", "SCH-CONTOH", json!({"name":"SMP Contoh","code":"SMPC","gradeFrom":7,"gradeTo":9})).await.unwrap();
    assert_eq!(with_school["schools"][0]["status"], "active");
    let Json(renamed) = school("TENANT-002", "SCH-CONTOH", json!({"name":"SMP Contoh Satu","code":"SMPC","gradeFrom":7,"gradeTo":9})).await.unwrap();
    assert_eq!(renamed["schools"].as_array().unwrap().len(), 1);
    assert_eq!(renamed["schools"][0]["name"], "SMP Contoh Satu");
    assert_eq!(code(school("TENANT-002", "SCH-IISS", json!({"name":"Mine now"})).await), (409, "SCHOOL_ID_TAKEN".into()));
    assert_eq!(code(school("TENANT-002", "SCH-X", json!({"name":"X","gradeFrom":7})).await).0, 400);
    assert_eq!(code(school("TENANT-404", "SCH-X", json!({"name":"X"})).await).0, 404);

    // Status: allowed moves only; archived is final and freezes the tenant.
    let status = |to: &str| post_status(State(s.clone()), admin(), Path("TENANT-002".into()), Ok(Json(serde_json::from_value(json!({"status":to})).unwrap())));
    assert_eq!(code(status("suspended").await), (409, "ILLEGAL_TRANSITION".into()));
    assert_eq!(status("active").await.unwrap()["status"], "active");
    assert_eq!(code(status("trial").await), (409, "ILLEGAL_TRANSITION".into()));
    assert_eq!(code(status("archived").await), (409, "ILLEGAL_TRANSITION".into()));
    assert_eq!(status("suspended").await.unwrap()["status"], "suspended");
    assert_eq!(status("archived").await.unwrap()["status"], "archived");
    assert_eq!(code(status("active").await), (409, "ILLEGAL_TRANSITION".into()));
    assert_eq!(code(create(admin(), json!({"expectedVersion":7,"name":"X","staffEmailDomains":["contoh.example.id"]})).await), (409, "TENANT_ARCHIVED".into()));
    assert_eq!(code(school("TENANT-002", "SCH-CONTOH", json!({"name":"X"})).await), (409, "TENANT_ARCHIVED".into()));

    // Console list: platform token only, pages by tenant id, every tenant with its own schools only.
    let list = |h: HeaderMap, limit: Option<i64>, cursor: Option<&str>| {
        list_tenants(State(s.clone()), h, Ok(Query(PageQuery { limit, cursor: cursor.map(str::to_owned) })))
    };
    assert_eq!(code(list(read(), None, None).await).0, 401);
    assert_eq!(code(list(admin(), Some(0), None).await).0, 400);
    assert_eq!(code(list(admin(), Some(101), None).await).0, 400);
    assert_eq!(code(list(admin(), None, Some("bad cursor")).await).0, 400);
    let Json(first) = list(admin(), Some(1), None).await.unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["tenantId"], "TENANT-001");
    assert_eq!(first["items"][0]["schools"].as_array().unwrap().len(), 2);
    assert_eq!(first["nextCursor"], "TENANT-001");
    let Json(second) = list(admin(), Some(1), Some("TENANT-001")).await.unwrap();
    assert_eq!(second["items"][0]["tenantId"], "TENANT-002");
    assert_eq!(second["items"][0]["schools"], json!([{"schoolId":"SCH-CONTOH","name":"SMP Contoh Satu","code":"SMPC","gradeFrom":7,"gradeTo":9,"status":"active",
        "timeZone":"Asia/Jakarta","ownTimeZone":null}]));
    assert_eq!(second["nextCursor"], Value::Null);
    let Json(all) = list(admin(), None, None).await.unwrap();
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    assert_eq!(all["nextCursor"], Value::Null);

    // Two tenants created at once with the same domain: exactly one gets it.
    let racer = |id: &'static str| {
        put_tenant(State(s.clone()), admin(), Path(id.into()), tenant_body(json!({"expectedVersion":0,"name":id,"staffEmailDomains":["race.example.id"]})))
    };
    let (a, b) = tokio::join!(racer("TENANT-003"), racer("TENANT-004"));
    let won: Vec<_> = [&a, &b].iter().filter(|r| r.is_ok()).map(|r| r.as_ref().unwrap().0["tenantId"].clone()).collect();
    assert_eq!(won.len(), 1, "one create wins");
    let lost = if a.is_ok() { b } else { a };
    assert_eq!(code(lost), (409, "STAFF_EMAIL_DOMAIN_TAKEN".into()));
    assert_eq!(by_domain("race.example.id").await.unwrap()["tenantId"], won[0]);
    let mut owners = g.execute(query("MATCH (d:TenantStaffEmailDomain {domain:'race.example.id'})<-[:STAFF_EMAIL_DOMAIN]-(t) RETURN count(t) AS n")).await.unwrap();
    assert_eq!(owners.next().await.unwrap().unwrap().get::<i64>("n").unwrap(), 1);

    // An operator edit of TENANT-001 survives the next start-up.
    let Json(edited) = put_tenant(State(s.clone()), admin(), Path("TENANT-001".into()), tenant_body(json!({
        "expectedVersion":3,"name":"IIEC","hosts":["parent.twsi.school"],"staffEmailDomains":["staff.iiec.school"],
        "brand":{"displayName":"International Islamic Education Council","logoUrl":"/brand/iiec-logo.png"}}))).await.unwrap();
    init(&g).await.unwrap();
    let Json(after) = get_tenant(State(s.clone()), read(), Path("TENANT-001".into())).await.unwrap();
    assert_eq!(after, edited);
    assert_eq!(after["hosts"], json!(["parent.twsi.school"]));
    assert_eq!(after["staffEmailDomains"], json!(["staff.iiec.school"]), "0012 does not re-add iiec.school");
    assert_eq!((after["brand"]["shortName"].clone(), after["brand"]["emailColour"].clone()), (Value::Null, Value::Null), "a cleared field stays cleared");
    // A graph from before 0011 (no marker) with one field already set: only the empty ones are filled.
    g.run(query("MATCH (t:Tenant {tenant_id:'TENANT-001'}) REMOVE t.brand_text_filled_at, t.letterhead_lines SET t.short_name='IIEC Kustom'"))
        .await
        .unwrap();
    init(&g).await.unwrap();
    let Json(filled) = get_tenant(State(s.clone()), read(), Path("TENANT-001".into())).await.unwrap();
    assert_eq!(filled["brand"]["shortName"], "IIEC Kustom");
    assert_eq!(filled["brand"]["letterhead"]["lines"], json!(["IIEC SCHOOL","Admissions Office"]));
    assert_eq!(filled["version"], edited["version"].as_i64().unwrap() + 1);
    g.run(query("MATCH(n) DETACH DELETE n")).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn registry_migration_registers_a_tenant_node_an_older_seed_created() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert_eq!(uri, BOLT);
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
    g.run(query("MATCH(n) DETACH DELETE n")).await.unwrap();
    // As school-staging had it on 2026-12-03: created by an older seed, no version, name or hosts.
    g.run(query(
        "CREATE(:Tenant {tenant_id:'TENANT-001',tenant_code:'IIEC',tenant_name:'IIEC Foundation',status:'active',created_at:datetime('2026-04-27T08:54:08Z')}) \
         CREATE(:School {school_id:'SCH-IISS',tenant_id:'TENANT-001',status:'active'})",
    ))
    .await
    .unwrap();
    init(&g).await.unwrap();
    init(&g).await.unwrap();
    let Json(t) = get_tenant(State(state(&g)), read(), Path("TENANT-001".into())).await.unwrap();
    assert_eq!((t["name"].as_str(), t["status"].as_str()), (Some("IIEC"), Some("active")));
    assert_eq!(t["hosts"].as_array().unwrap().len(), 9);
    assert_eq!(t["staffEmailDomains"], json!(["iiec.school"]));
    assert_eq!(t["brand"]["shortName"], "IIEC");
    assert_eq!(t["brand"]["emailColour"], Value::Null);
    assert!(t["version"].as_i64().unwrap() >= 1, "a version, so the platform API can update it");
    g.run(query("MATCH(n) DETACH DELETE n")).await.unwrap();
}

/// ADR 0029 Decision 9: a change of `entitlements` is audited with the operator; an unknown key or a bad actor is
/// refused; a save that keeps the list writes no entry. Touches only its own tenant, so any disposable graph works.
#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn an_entitlements_change_is_audited_with_its_operator() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    let password = std::env::var("SCHOOL_PORTAL_TEST_PASSWORD").unwrap_or("parent-otp-fixture-password".into());
    let g = Graph::new(uri, "neo4j", password).await.unwrap();
    let s = state(&g);
    let k = uuid::Uuid::new_v4().simple().to_string()[..12].to_uppercase();
    let tenant = format!("TENANT-E{k}");
    let domain = format!("e{}.example.id", k.to_lowercase());
    let put = |actor: Option<&str>, v: Value| {
        let mut h = admin();
        if let Some(actor) = actor {
            h.insert("x-platform-actor", HeaderValue::from_str(actor).unwrap());
        }
        put_tenant(State(s.clone()), h, Path(tenant.clone()), tenant_body(v))
    };
    let body = |version: i64, modules: Value| {
        json!({"expectedVersion": version, "name": "Yayasan E", "entitlements": modules, "staffEmailDomains": [domain]})
    };
    let audits = || async {
        let mut rows = g
            .execute(
                query("MATCH (a:TenantRegistryAudit {tenant_id:$t}) RETURN a.before AS b, a.after AS f, a.actor AS who ORDER BY a.at")
                    .param("t", tenant.as_str()),
            )
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            out.push((row.get::<Vec<String>>("b").unwrap(), row.get::<Vec<String>>("f").unwrap(), row.get::<String>("who").unwrap()));
        }
        out
    };
    let Json(created) = put(None, body(0, json!([]))).await.unwrap();
    assert!(audits().await.is_empty(), "creating with every module changes nothing");
    let Json(limited) = put(Some("op@cybe.tech"), body(created["version"].as_i64().unwrap(), json!(["shop", "admissions"]))).await.unwrap();
    assert_eq!(audits().await, [(vec![], vec!["shop".into(), "admissions".into()], "op@cybe.tech".into())]);
    // Same list in another order: no new entry.
    let Json(same) = put(Some("op@cybe.tech"), body(limited["version"].as_i64().unwrap(), json!(["admissions", "shop"]))).await.unwrap();
    assert_eq!(audits().await.len(), 1);
    // Unknown keys and an over-long actor are refused, and nothing is written.
    let version = same["version"].as_i64().unwrap();
    assert_eq!(code(put(Some("op@cybe.tech"), body(version, json!(["payments"]))).await), (400, "INVALID_INPUT".into()));
    assert_eq!(code(put(Some(&"o".repeat(201)), body(version, json!([]))).await), (400, "INVALID_INPUT".into()));
    // Back to every module, through the bare platform token.
    let _ = put(None, body(version, json!([]))).await.unwrap();
    let all = audits().await;
    assert_eq!(all.len(), 2);
    assert_eq!(all[1], (vec!["admissions".into(), "shop".into()], vec![], "platform-token".into()));

    // ADR 0031 staff sign-in: another tenant defaults to password + MFA; a platform write stores it and audits
    // a change once; a write without it keeps it.
    let current = |v: &Value| v["version"].as_i64().unwrap();
    let Json(now) = get_tenant(State(s.clone()), read(), Path(tenant.clone())).await.unwrap();
    assert_eq!(now["staffSignIn"], json!({"methods":["password"],"googleSatisfiesMfa":false,"mfaGraceUntil":null}));
    let mut with_sign_in = body(current(&now), json!([]));
    with_sign_in["staffSignIn"] = json!({"methods":["password","google"],"googleSatisfiesMfa":false,"mfaGraceUntil":"2027-01-31"});
    let Json(saved) = put(Some("op@cybe.tech"), with_sign_in.clone()).await.unwrap();
    let expected = json!({"methods":["google","password"],"googleSatisfiesMfa":false,"mfaGraceUntil":"2027-01-31"});
    assert_eq!(saved["staffSignIn"], expected);
    with_sign_in["expectedVersion"] = json!(current(&saved));
    let Json(again) = put(Some("op@cybe.tech"), with_sign_in).await.unwrap();
    let Json(kept) = put(None, body(current(&again), json!([]))).await.unwrap();
    assert_eq!(kept["staffSignIn"], expected, "absent keeps the stored setting");
    let mut rows = g
        .execute(
            query("MATCH (a:TenantRegistryAudit {tenant_id:$t, action:'staff_sign_in.changed'}) RETURN count(a) AS n, collect(a.actor) AS who")
                .param("t", tenant.as_str()),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    assert_eq!(row.get::<i64>("n").unwrap(), 1, "an unchanged setting writes no entry");
    assert_eq!(row.get::<Vec<String>>("who").unwrap(), vec!["op@cybe.tech".to_string()]);

    // Default UI language: unset reads null; `en` is stored and audited; absent keeps it; null clears it.
    assert_eq!(kept["defaultLocale"], Value::Null);
    let mut with_locale = body(current(&kept), json!([]));
    with_locale["defaultLocale"] = json!("en");
    let Json(english) = put(Some("op@cybe.tech"), with_locale).await.unwrap();
    assert_eq!(english["defaultLocale"], "en");
    let Json(still) = put(None, body(current(&english), json!([]))).await.unwrap();
    assert_eq!(still["defaultLocale"], "en", "absent keeps the stored language");
    let mut cleared = body(current(&still), json!([]));
    cleared["defaultLocale"] = Value::Null;
    let Json(cleared) = put(Some("op@cybe.tech"), cleared).await.unwrap();
    assert_eq!(cleared["defaultLocale"], Value::Null, "null clears it");
    let mut rows = g
        .execute(
            query("MATCH (a:TenantRegistryAudit {tenant_id:$t, action:'default_locale.changed'}) \
                RETURN a.before_locale AS b, a.after_locale AS f ORDER BY a.at")
                .param("t", tenant.as_str()),
        )
        .await
        .unwrap();
    let mut changes = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        changes.push((row.get::<String>("b").unwrap(), row.get::<String>("f").unwrap()));
    }
    assert_eq!(changes, [("".to_string(), "en".to_string()), ("en".to_string(), "".to_string())]);

    // Read-aloud voices: unset reads null (learning-api's own voices); a pick is stored, resolved to its ElevenLabs
    // voice for learning-api's internal read and audited; absent keeps it; null clears it; an unlisted key is refused.
    assert_eq!(cleared["readAloudVoices"], json!({"en": null, "id": null}));
    assert_eq!(cleared["readAloudVoiceIds"], json!({"en": null, "id": null}));
    let mut canadian = body(current(&cleared), json!([]));
    canadian["readAloudVoices"] = json!({"en": "en-ca-victoria"});
    let Json(picked) = put(Some("op@cybe.tech"), canadian).await.unwrap();
    assert_eq!(picked["readAloudVoices"], json!({"en": "en-ca-victoria", "id": null}));
    let Json(internal) = get_tenant(State(state(&g)), read(), Path(tenant.clone())).await.unwrap();
    assert_eq!(internal["readAloudVoiceIds"], json!({"en": "emq3mMl0jOrvzLdzqQkH", "id": null}));
    let Json(kept_voices) = put(None, body(current(&picked), json!([]))).await.unwrap();
    assert_eq!(kept_voices["readAloudVoices"]["en"], "en-ca-victoria", "absent keeps the picks");
    let mut wrong = body(current(&kept_voices), json!([]));
    wrong["readAloudVoices"] = json!({"en": "id-aita"});
    assert_eq!(put(None, wrong).await.unwrap_err().0.as_u16(), 400);
    let mut no_voices = body(current(&kept_voices), json!([]));
    no_voices["readAloudVoices"] = Value::Null;
    let Json(no_voices) = put(Some("op@cybe.tech"), no_voices).await.unwrap();
    assert_eq!(no_voices["readAloudVoices"], json!({"en": null, "id": null}), "null clears them");
    let mut rows = g
        .execute(
            query("MATCH (a:TenantRegistryAudit {tenant_id:$t, action:'read_aloud_voices.changed'}) \
                RETURN a.before AS b, a.after AS f, a.actor AS who ORDER BY a.at")
                .param("t", tenant.as_str()),
        )
        .await
        .unwrap();
    let mut changes = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        changes.push((row.get::<Vec<String>>("b").unwrap(), row.get::<Vec<String>>("f").unwrap(), row.get::<String>("who").unwrap()));
    }
    let (none, ca) = (vec![String::new(), String::new()], vec!["en-ca-victoria".to_string(), String::new()]);
    assert_eq!(changes, [(none.clone(), ca.clone(), "op@cybe.tech".into()), (ca, none, "op@cybe.tech".into())]);
    // Student sign-in guide: stored, kept when absent, cleared by null.
    assert_eq!(cleared["studentGuide"], Value::Null);
    let guide = json!({"url": "https://cdn.example.id/guide.png", "alt": "Max, the school guide"});
    let mut with_guide = body(current(&no_voices), json!([]));
    with_guide["studentGuide"] = guide.clone();
    let Json(guided) = put(None, with_guide).await.unwrap();
    assert_eq!(guided["studentGuide"], guide);
    let Json(kept_guide) = put(None, body(current(&guided), json!([]))).await.unwrap();
    assert_eq!(kept_guide["studentGuide"], guide, "absent keeps the guide");
    let mut no_guide = body(current(&kept_guide), json!([]));
    no_guide["studentGuide"] = Value::Null;
    let Json(no_guide) = put(None, no_guide).await.unwrap();
    assert_eq!(no_guide["studentGuide"], Value::Null, "null clears it");

    // Region: stored, kept when absent, cleared to Indonesia by null; a school's own zone wins over the tenant's.
    let mut ontario = body(current(&no_guide), json!([]));
    ontario["region"] = json!("CA-ON");
    let Json(ontario) = put(Some("op@cybe.tech"), ontario).await.unwrap();
    assert_eq!(ontario["region"], json!({"key":"CA-ON","timeZone":"America/Toronto","currency":"CAD","country":"CA"}));
    let Json(kept_region) = put(None, body(current(&ontario), json!([]))).await.unwrap();
    assert_eq!(kept_region["region"]["key"], "CA-ON", "absent keeps the region");
    let school = |id: &str, v: Value| {
        put_school(State(s.clone()), admin(), Path((tenant.clone(), id.into())), Ok(Json(serde_json::from_value(v).unwrap())))
    };
    let Json(zoned) = school(&format!("SCH-E{k}"), json!({"name":"Toronto campus"})).await.unwrap();
    assert_eq!(zoned["schools"][0]["timeZone"], "America/Toronto", "a school follows its tenant's zone");
    let Json(zoned) = school(&format!("SCH-E{k}"), json!({"name":"Jakarta campus","timeZone":"Asia/Jakarta"})).await.unwrap();
    assert_eq!((zoned["schools"][0]["timeZone"].as_str(), zoned["schools"][0]["ownTimeZone"].as_str()), (Some("Asia/Jakarta"), Some("Asia/Jakarta")));
    let mut no_region = body(current(&zoned), json!([]));
    no_region["region"] = Value::Null;
    let Json(no_region) = put(None, no_region).await.unwrap();
    assert_eq!(no_region["region"], json!({"key":null,"timeZone":"Asia/Jakarta","currency":"IDR","country":"ID"}));
    let mut rows = g
        .execute(query("MATCH (a:TenantRegistryAudit {tenant_id:$t, action:'region.changed'}) RETURN count(a) AS n").param("t", tenant.as_str()))
        .await
        .unwrap();
    assert_eq!(rows.next().await.unwrap().unwrap().get::<i64>("n").unwrap(), 2, "set and clear are audited; keeping it is not");

    // Legal links: stored, kept when absent, cleared by null.
    let mut with_links = body(current(&no_region), json!([]));
    with_links["legalLinks"] = json!({"termsUrl": "https://braemar.example/terms"});
    let Json(linked) = put(None, with_links).await.unwrap();
    assert_eq!(linked["legalLinks"], json!({"termsUrl": "https://braemar.example/terms", "privacyUrl": null}));
    let Json(kept_links) = put(None, body(current(&linked), json!([]))).await.unwrap();
    assert_eq!(kept_links["legalLinks"]["termsUrl"], "https://braemar.example/terms", "absent keeps them");
    let mut no_links = body(current(&kept_links), json!([]));
    no_links["legalLinks"] = Value::Null;
    assert_eq!(put(None, no_links).await.unwrap().0["legalLinks"], Value::Null, "null clears them");
    g.run(
        query("MATCH (n) WHERE n.tenant_id = $t OR n.domain = $d DETACH DELETE n")
            .param("t", tenant.as_str())
            .param("d", domain.as_str()),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn web_host_pairs_follow_the_hosts_and_only_serving_tenants_list_them() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    let password = std::env::var("SCHOOL_PORTAL_TEST_PASSWORD").unwrap_or("parent-otp-fixture-password".into());
    let g = Graph::new(uri, "neo4j", password).await.unwrap();
    let s = state(&g);
    let k = uuid::Uuid::new_v4().simple().to_string()[..12].to_lowercase();
    let tenant = format!("TENANT-W{}", k.to_uppercase());
    let (parent, learning, spare) = (format!("p{k}.twsi.school"), format!("l{k}.twsi.school"), format!("s{k}.twsi.school"));
    let domain = format!("w{k}.example.id");
    let put = |v: Value| put_tenant(State(s.clone()), admin(), Path(tenant.clone()), tenant_body(v));
    let body = |version: Value, hosts: Value, pairs: Option<Value>| {
        let mut b = json!({"expectedVersion": version, "name": "Yayasan W", "staffEmailDomains": [domain], "hosts": hosts});
        if let Some(pairs) = pairs {
            b["webHosts"] = pairs;
        }
        b
    };
    let listed = || async {
        let Json(all) = get_web_hosts(State(s.clone()), read()).await.unwrap();
        all["pairs"].as_array().unwrap().iter().filter(|p| p["tenantId"] == tenant.as_str()).cloned().collect::<Vec<_>>()
    };
    let pair = json!({"parent": parent, "learning": learning});

    // A pair naming a host the tenant does not serve is refused.
    let refused = body(json!(0), json!([parent]), Some(json!([pair])));
    assert_eq!(code(put(refused).await), (400, "INVALID_INPUT".into()));
    let Json(created) = put(body(json!(0), json!([parent, learning, spare]), Some(json!([pair])))).await.unwrap();
    assert_eq!(created["webHosts"], json!([pair]));
    assert_eq!(listed().await, vec![json!({"tenantId": tenant, "parent": parent, "learning": learning, "defaultLocale": null})]);
    // The read token alone does not list them to an unknown caller.
    assert_eq!(code(get_web_hosts(State(s.clone()), token(&"x".repeat(32))).await).0, 401);

    // Absent `webHosts` keeps the pair; dropping one of its hosts drops the pair.
    let Json(kept) = put(body(created["version"].clone(), json!([parent, learning]), None)).await.unwrap();
    assert_eq!(kept["webHosts"], json!([pair]));
    let Json(dropped) = put(body(kept["version"].clone(), json!([parent, spare]), None)).await.unwrap();
    assert_eq!(dropped["webHosts"], json!([]));
    assert!(listed().await.is_empty());

    // A suspended tenant's pairs leave the list and come back when it serves again.
    let mut english = body(dropped["version"].clone(), json!([parent, learning]), Some(json!([pair])));
    english["defaultLocale"] = json!("en");
    let Json(back) = put(english).await.unwrap();
    assert_eq!(listed().await[0]["defaultLocale"], "en", "each pair carries its tenant's default language");
    let status = |to: &str| post_status(State(s.clone()), admin(), Path(tenant.clone()), Ok(Json(serde_json::from_value(json!({"status": to})).unwrap())));
    status("active").await.unwrap();
    assert_eq!(listed().await.len(), 1);
    status("suspended").await.unwrap();
    assert!(listed().await.is_empty(), "a suspended tenant serves no host");
    assert_eq!(back["webHosts"], json!([pair]));
    g.run(
        query("MATCH (n) WHERE n.tenant_id = $t OR n.domain = $d OR n.host IN $h DETACH DELETE n")
            .param("t", tenant.as_str())
            .param("d", domain.as_str())
            .param("h", vec![parent.clone(), learning.clone(), spare.clone()]),
    )
    .await
    .unwrap();
}

/// ADR 0033 + ADR 0029 Decision 11: a tenant made by one-step onboarding is complete, a retry duplicates nothing,
/// a refused onboarding leaves nothing behind, it can never take TENANT-001's hosts, staff domain or school ids, and
/// nothing the new tenant (or its Owner) reads returns TENANT-001 data, nor the other way round.
#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn onboarding_is_one_retry_safe_write_and_the_new_tenant_sees_nothing_of_tenant_001() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    let password = std::env::var("SCHOOL_PORTAL_TEST_PASSWORD").unwrap_or("parent-otp-fixture-password".into());
    let g = Graph::new(uri, "neo4j", password).await.unwrap();
    let s = state(&g);
    let k = uuid::Uuid::new_v4().simple().to_string()[..10].to_lowercase();
    let big = k.to_uppercase();
    // TENANT-001 as the migration registers it, with one school of its own.
    let iiec_school = format!("SCH-I{big}");
    g.run(query("CREATE (:School {school_id:$id, tenant_id:'TENANT-001', school_name:'IIEC test school', status:'active'})").param("id", iiec_school.clone()))
        .await
        .unwrap();
    init(&g).await.unwrap();
    let Json(iiec) = get_tenant(State(s.clone()), read(), Path("TENANT-001".into())).await.unwrap();
    let iiec_host = iiec["hosts"][0].as_str().unwrap().to_owned();
    let iiec_domain = iiec["staffEmailDomains"][0].as_str().unwrap().to_owned();

    let tenant = format!("TENANT-N{big}");
    let (parent, learning, domain) = (format!("p{k}.twsi.school"), format!("l{k}.twsi.school"), format!("n{k}.example.id"));
    let (school_a, school_b) = (format!("SCH-NA{big}"), format!("SCH-NB{big}"));
    let body = |id_school: &str, hosts: Value, domains: Value, owner: &str| {
        json!({
            "tenant": {"expectedVersion": 0, "name": "Yayasan Baru", "entitlements": ["admissions", "learning"],
                       "brand": {"displayName": "Sekolah Baru", "shortName": "Baru"},
                       "hosts": hosts, "webHosts": [{"parent": parent, "learning": learning}], "staffEmailDomains": domains},
            "schools": [{"schoolId": id_school, "name": "SMP Baru", "code": "SMPB", "gradeFrom": 7, "gradeTo": 9},
                        {"schoolId": school_b, "name": "SMA Baru", "gradeFrom": 10, "gradeTo": 12}],
            "owner": {"email": owner, "displayName": "Ibu Owner"},
            "starterContent": "empty",
        })
    };
    let onboard = |tenant: String, v: Value| {
        let mut h = admin();
        h.insert("x-platform-actor", HeaderValue::from_static("operator@cybe.test"));
        put_onboarding(State(s.clone()), h, Path(tenant), Ok(Json(v)))
    };
    let owner_email = format!("owner@{domain}");
    let good = body(&school_a, json!([parent, learning]), json!([domain]), &owner_email);

    // Refusals leave nothing behind: the whole transaction rolls back, onboarding record included.
    let before = snapshot(&g).await;
    let refusals = [
        (body(&school_a, json!([parent, learning, iiec_host]), json!([domain]), &owner_email), "HOST_TAKEN"),
        (body(&school_a, json!([parent, learning]), json!([iiec_domain]), &format!("owner@{iiec_domain}")), "STAFF_EMAIL_DOMAIN_TAKEN"),
        (body(&iiec_school, json!([parent, learning]), json!([domain]), &owner_email), "SCHOOL_ID_TAKEN"),
    ];
    for (refused, expected) in refusals {
        assert_eq!(code(onboard(tenant.clone(), refused).await), (409, expected.into()));
        assert_eq!(snapshot(&g).await, before, "{expected} left something behind");
    }
    // An existing tenant is never onboarded over (nor gets an onboarding record).
    assert_eq!(code(onboard("TENANT-001".into(), good.clone()).await), (409, "TENANT_EXISTS".into()));
    assert_eq!(snapshot(&g).await, before);
    // Body checks: unknown field (a password) and an Owner outside the tenant's domains.
    let mut with_password = good.clone();
    with_password["owner"]["password"] = json!("secret");
    assert_eq!(code(onboard(tenant.clone(), with_password).await), (400, "INVALID_INPUT".into()));
    let outsider = body(&school_a, json!([parent, learning]), json!([domain]), &format!("owner@{iiec_domain}"));
    assert_eq!(code(onboard(tenant.clone(), outsider).await), (400, "INVALID_INPUT".into()));

    // One write: tenant (trial), both schools, the record and its audit entry.
    let Json(made) = onboard(tenant.clone(), good.clone()).await.unwrap();
    assert_eq!(made["replayed"], false);
    assert_eq!(made["tenant"]["status"], "trial");
    assert_eq!(made["tenant"]["version"], 1);
    assert_eq!(made["tenant"]["webHosts"], json!([{"parent": parent, "learning": learning}]));
    let schools: Vec<&str> = made["tenant"]["schools"].as_array().unwrap().iter().map(|s| s["schoolId"].as_str().unwrap()).collect();
    assert_eq!(schools, [school_a.as_str(), school_b.as_str()]);
    assert_eq!(made["onboarding"]["status"], "registry_created");
    assert_eq!(made["onboarding"]["owner"]["email"], owner_email.as_str());
    assert_eq!(made["onboarding"]["owner"]["staffMemberId"], Value::Null);
    let mut rows = g
        .execute(query("MATCH (a:TenantRegistryAudit {tenant_id:$t, action:'tenant.onboarded'}) RETURN a.actor AS actor, a.schools AS schools").param("t", tenant.clone()))
        .await
        .unwrap();
    let audit = rows.next().await.unwrap().unwrap();
    assert_eq!(audit.get::<String>("actor").unwrap(), "operator@cybe.test");
    assert_eq!(audit.get::<Vec<String>>("schools").unwrap(), [school_a.clone(), school_b.clone()]);
    assert!(rows.next().await.unwrap().is_none(), "one audit entry");

    // A retry of the same request is a replay: nothing written. Another request for the id is refused.
    let after = snapshot(&g).await;
    let Json(again) = onboard(tenant.clone(), good.clone()).await.unwrap();
    assert_eq!(again["replayed"], true);
    assert_eq!(snapshot(&g).await, after);
    let mut changed = good.clone();
    changed["tenant"]["name"] = json!("Yayasan Lain");
    assert_eq!(code(onboard(tenant.clone(), changed).await), (409, "ONBOARDING_CONFLICT".into()));
    // Until the Owner is recorded, a retry may correct the Owner (Auth refused the first email); audited.
    let corrected_email = format!("kepala@{domain}");
    let mut corrected = good.clone();
    corrected["owner"]["email"] = json!(corrected_email);
    let Json(fixed) = onboard(tenant.clone(), corrected.clone()).await.unwrap();
    assert_eq!((fixed["replayed"].as_bool(), fixed["onboarding"]["owner"]["email"].as_str()), (Some(true), Some(corrected_email.as_str())));
    assert_eq!(fixed["tenant"]["version"], 1, "the tenant itself is untouched");
    let mut rows = g
        .execute(query("MATCH (a:TenantRegistryAudit {tenant_id:$t, action:'onboarding.owner_changed'}) RETURN a.after_owner_email AS after").param("t", tenant.clone()))
        .await
        .unwrap();
    assert_eq!(rows.next().await.unwrap().unwrap().get::<String>("after").unwrap(), corrected_email);
    let good = corrected;

    // The Owner step: recorded once; the same Owner again is a no-op, another Owner is refused.
    let owner_staff = format!("staff_n{k}");
    let step = |id: &str| {
        let v = json!({"staffMemberId": id, "deliveryStatus": "link_requested"});
        post_onboarding_owner(State(s.clone()), admin(), Path(tenant.clone()), Ok(Json(serde_json::from_value(v).unwrap())))
    };
    let Json(recorded) = step(&owner_staff).await.unwrap();
    assert_eq!(recorded["status"], "owner_invited");
    assert_eq!(recorded["owner"]["staffMemberId"], owner_staff.as_str());
    step(&owner_staff).await.unwrap();
    assert_eq!(code(step("staff_someone_else").await), (409, "ONBOARDING_CONFLICT".into()));
    // Once recorded, the Owner can no longer be changed through onboarding; the same request still replays.
    let mut late = good.clone();
    late["owner"]["email"] = json!(format!("other@{domain}"));
    assert_eq!(code(onboard(tenant.clone(), late).await), (409, "ONBOARDING_CONFLICT".into()));
    assert_eq!(onboard(tenant.clone(), good.clone()).await.unwrap().0["replayed"], true);
    let missing = post_onboarding_owner(State(s.clone()), admin(), Path("TENANT-001".into()),
        Ok(Json(serde_json::from_value(json!({"staffMemberId": owner_staff, "deliveryStatus": "ready"})).unwrap()))).await;
    assert_eq!(code(missing), (404, "ONBOARDING_NOT_FOUND".into()));
    assert_eq!(code(get_onboarding(State(s.clone()), read(), Path(tenant.clone())).await), (401, "UNAUTHORIZED".into()), "platform token only");

    // Isolation: every read of the new tenant names only its own data, and TENANT-001's reads are unchanged.
    let lookup = |host: Option<&str>, domain: Option<&str>| {
        let q = Lookup { host: host.map(Into::into), staff_email_domain: domain.map(Into::into) };
        get_by_lookup(State(s.clone()), read(), Ok(Query(q)))
    };
    for found in [lookup(Some(&parent), None).await.unwrap().0, lookup(None, Some(&domain)).await.unwrap().0] {
        assert_eq!(found["tenantId"], tenant.as_str());
        let ids: Vec<&str> = found["schools"].as_array().unwrap().iter().map(|s| s["schoolId"].as_str().unwrap()).collect();
        assert!(!ids.contains(&iiec_school.as_str()), "no TENANT-001 school in the new tenant");
    }
    assert_eq!(lookup(Some(&iiec_host), None).await.unwrap().0["tenantId"], "TENANT-001");
    assert_eq!(lookup(None, Some(&iiec_domain)).await.unwrap().0["tenantId"], "TENANT-001");
    let Json(iiec_now) = get_tenant(State(s.clone()), read(), Path("TENANT-001".into())).await.unwrap();
    assert_eq!(iiec_now["version"], iiec["version"], "TENANT-001 untouched");
    let Json(pairs) = get_web_hosts(State(s.clone()), read()).await.unwrap();
    for pair in pairs["pairs"].as_array().unwrap() {
        let mine = pair["parent"] == parent.as_str() || pair["learning"] == learning.as_str();
        assert_eq!(mine, pair["tenantId"] == tenant.as_str(), "a pair belongs to exactly its tenant: {pair}");
    }

    // The new Owner (as Auth's Staff Directory writes it: tenantIds [new], no schools) reads only its tenant; a
    // TENANT-001 Owner (no tenantIds) never reads the new tenant.
    let staff = |id: &str, tenants: Vec<String>| {
        query("CREATE (u:User {id:$id+'-user', staffMemberId:$id})-[:STAFF_MEMBER]->(:StaffMember {id:$id, membershipStatus:'ACTIVE', \
               roles:['owner'], tenantIds:$tenants, schoolIds:[], teamIds:[]})")
            .param("id", id)
            .param("tenants", tenants)
    };
    let iiec_owner = format!("staff_i{k}");
    g.run(staff(&owner_staff, vec![tenant.clone()])).await.unwrap();
    g.run(staff(&iiec_owner, vec![])).await.unwrap();
    let who = |id: &str| crate::handlers::auth_helper::AdminActor {
        subject: format!("{id}-user"),
        staff: id.to_owned(),
        expires: chrono::Utc::now().timestamp() + 600,
    };
    let profile = |id: &str, t: &str| {
        let (actor, t) = (who(id), t.to_owned());
        let g = g.clone();
        async move { repository::owner_profile(&g, &actor, &t).await.unwrap() }
    };
    assert_eq!(profile(&owner_staff, &tenant).await.unwrap()["tenantId"], tenant.as_str());
    assert!(profile(&owner_staff, "TENANT-001").await.is_none(), "the new Owner never reads TENANT-001");
    assert!(profile(&iiec_owner, &tenant).await.is_none(), "an IIEC Owner never reads the new tenant");
    assert!(profile(&iiec_owner, "TENANT-001").await.is_some(), "positive control");
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn student_count_counts_active_enrolments_of_the_tenant_only() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    let password = std::env::var("SCHOOL_PORTAL_TEST_PASSWORD").unwrap_or("parent-otp-fixture-password".into());
    let g = Graph::new(uri, "neo4j", password).await.unwrap();
    let s = state(&g);
    let k = uuid::Uuid::new_v4().simple().to_string()[..8].to_uppercase();
    let (a, b) = (format!("TENANT-CA{k}"), format!("TENANT-CB{k}"));
    // Tenant A: schools A1, A2. s1 in A1; s2 in A1 and A2 (counted once in the total); s3 left (inactive
    // enrolment); s4 in a closed section. Tenant B: s5. A school of tenant A with nobody still lists 0.
    g.run(
        query(
            "CREATE (ta:Tenant {tenant_id:$a,status:'active'}), (tb:Tenant {tenant_id:$b,status:'active'}) \
             CREATE (a1:School {school_id:$a+'-1',tenant_id:$a})-[:BELONGS_TO_TENANT]->(ta) \
             CREATE (a2:School {school_id:$a+'-2',tenant_id:$a})-[:BELONGS_TO_TENANT]->(ta) \
             CREATE (:School {school_id:$a+'-3',tenant_id:$a})-[:BELONGS_TO_TENANT]->(ta) \
             CREATE (b1:School {school_id:$b+'-1',tenant_id:$b})-[:BELONGS_TO_TENANT]->(tb) \
             CREATE (open1:Section {status:'active',k:$a}), (open2:Section {status:'active',k:$a}), \
                    (closed:Section {status:'archived',k:$a}), (openb:Section {status:'active',k:$a}) \
             WITH * UNWIND [['s1',$a,$a+'-1','active',open1], ['s2',$a,$a+'-1','active',open1], ['s2',$a,$a+'-2','active',open2], \
                            ['s3',$a,$a+'-1','withdrawn',open1], ['s4',$a,$a+'-1','active',closed], ['s5',$b,$b+'-1','active',openb]] AS e \
             MERGE (st:Student {studentId:$a+e[0]}) SET st.k=$a \
             CREATE (st)-[:ENROLLED_AS]->(en:EnrolledStudent {student_id:$a+e[0]+e[2],status:e[3],tenant_id:e[1],school_id:e[2],k:$a}) \
             WITH en, e[4] AS sec CREATE (en)-[:ENROLLED_IN]->(sec)",
        )
        .param("a", a.as_str())
        .param("b", b.as_str()),
    )
    .await
    .unwrap();
    let count = |t: &str| get_student_count(State(s.clone()), admin(), Path(t.to_owned()));
    let Json(body) = count(&a).await.unwrap();
    assert_eq!(body["total"], 2);
    assert_eq!(
        body["schools"],
        json!([{"schoolId": format!("{a}-1"), "students": 2}, {"schoolId": format!("{a}-2"), "students": 1},
               {"schoolId": format!("{a}-3"), "students": 0}])
    );
    assert_eq!(count(&b).await.unwrap().0["total"], 1, "tenant B sees only its own student");
    assert_eq!(code(count(&format!("TENANT-CX{k}")).await), (404, "TENANT_NOT_FOUND".into()));
    let read_only = get_student_count(State(s.clone()), read(), Path(a.clone())).await;
    assert_eq!(read_only.unwrap_err().0.as_u16(), 401, "the read token is not a platform credential");
    g.run(
        query("MATCH (n) WHERE n.k=$a OR n.tenant_id IN [$a,$b] DETACH DELETE n")
            .param("a", a.as_str())
            .param("b", b.as_str()),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn apply_brand_to_apps_is_platform_only_off_by_default_and_kept_when_absent() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    let password = std::env::var("SCHOOL_PORTAL_TEST_PASSWORD").unwrap_or("parent-otp-fixture-password".into());
    let g = Graph::new(uri, "neo4j", password).await.unwrap();
    let s = state(&g);
    let k = uuid::Uuid::new_v4().simple().to_string()[..12].to_uppercase();
    let tenant = format!("TENANT-P{k}");
    let domain = format!("p{}.example.id", k.to_lowercase());
    let put = |v: Value| put_tenant(State(s.clone()), admin(), Path(tenant.clone()), tenant_body(v));
    let body = |version: i64, flag: Option<bool>| {
        let mut v = json!({"expectedVersion": version, "name": "Yayasan P", "staffEmailDomains": [domain],
            "brand": {"primaryColor": "#003768"}});
        if let Some(flag) = flag {
            v["applyBrandToApps"] = json!(flag);
        }
        v
    };
    let Json(created) = put(body(0, None)).await.unwrap();
    assert_eq!(created["applyBrandToApps"], false, "never set = off");
    let Json(on) = put(body(1, Some(true))).await.unwrap();
    assert_eq!(on["applyBrandToApps"], true);
    let Json(kept) = put(body(2, None)).await.unwrap();
    assert_eq!(kept["applyBrandToApps"], true, "an older Console that omits it keeps it");
    let Json(read_back) = get_tenant(State(s.clone()), read(), Path(tenant.clone())).await.unwrap();
    assert_eq!(read_back["applyBrandToApps"], true);
    assert_eq!(read_back["brand"]["primaryColor"], "#003768");
    let Json(off) = put(body(3, Some(false))).await.unwrap();
    assert_eq!(off["applyBrandToApps"], false);
    // The Owner's profile PUT carries `brand` only; the flag is not a brand field there.
    assert!(serde_json::from_value::<ProfileInput>(json!({"expectedVersion": 4, "name": "Yayasan P",
        "brand": {"applyBrandToApps": true}})).is_err());
    g.run(query("MATCH (t:Tenant {tenant_id:$t}) OPTIONAL MATCH (t)-[r]-(n) DETACH DELETE t, n").param("t", tenant.as_str()))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn a_school_clock_is_its_own_zone_else_its_tenant_region_else_jakarta() {
    use super::region::{zone, ZoneOf, JAKARTA};
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert_eq!(uri, BOLT);
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
    g.run(query("MATCH(n) DETACH DELETE n")).await.unwrap();
    g.run(query(
        "CREATE(:Tenant {tenant_id:'TENANT-001'}) CREATE(:School {school_id:'SCH-IISS',tenant_id:'TENANT-001'}) \
         CREATE(:Tenant {tenant_id:'TENANT-002',region:'CA-ON'}) \
         CREATE(:School {school_id:'SCH-BRA',tenant_id:'TENANT-002'}) \
         CREATE(:School {school_id:'SCH-BRA-JKT',tenant_id:'TENANT-002',time_zone:'Asia/Jakarta'}) \
         CREATE(:Section {section_id:'BRA-11A',school_id:'SCH-BRA',tenant_id:'TENANT-002'}) \
         CREATE(:Student {studentId:'ST-1'})-[:ENROLLED_AS]->(:EnrolledStudent {status:'active',school_id:'SCH-BRA',tenant_id:'TENANT-002'})",
    ))
    .await
    .unwrap();
    let toronto = zone("America/Toronto");
    let school = |tenant, school| ZoneOf::School { tenant, school };
    assert_eq!(school("TENANT-001", "SCH-IISS").read(&g).await.unwrap(), JAKARTA, "no region: Indonesia");
    assert_eq!(school("TENANT-002", "SCH-BRA").read(&g).await.unwrap(), toronto, "the tenant region's zone");
    assert_eq!(school("TENANT-002", "SCH-BRA-JKT").read(&g).await.unwrap(), JAKARTA, "the school's own zone wins");
    assert_eq!(school("TENANT-002", "SCH-NONE").read(&g).await.unwrap(), toronto, "an unknown school: its tenant");
    assert_eq!(school("TENANT-404", "SCH-NONE").read(&g).await.unwrap(), JAKARTA);
    assert_eq!(ZoneOf::Section("BRA-11A").read(&g).await.unwrap(), toronto);
    assert_eq!(ZoneOf::Student("ST-1").read(&g).await.unwrap(), toronto);
    assert_eq!(ZoneOf::Student("ST-404").read(&g).await.unwrap(), JAKARTA);
    g.run(query("MATCH(n) DETACH DELETE n")).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn staff_domain_lifecycle() {
    use super::repository::domain_requests::{apply, view, Command};
    use uuid::Uuid;
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert_eq!(uri, BOLT);
    let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
    init(&g).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let tenant = format!("TENANT-{}", suffix.to_uppercase());
    let domain = format!("school-{suffix}.example.org");
    let actor = crate::handlers::auth_helper::AdminActor {
        subject:format!("person-{suffix}"), staff:format!("owner-{suffix}"), expires:chrono::Utc::now().timestamp()+300,
    };
    g.run(query("CREATE (:Tenant {tenant_id:$t, version:1, name:'QA', status:'active', created_at:datetime(), updated_at:datetime()})
        CREATE (:User {id:$sub, staffMemberId:$actor})-[:STAFF_MEMBER]->(:StaffMember {id:$actor, primaryEmail:'owner@school.example',
        membershipStatus:'ACTIVE', roles:['owner'], tenantIds:[$t], schoolIds:[], teamIds:[]})")
        .param("t",tenant.as_str()).param("sub",actor.subject.as_str()).param("actor",actor.staff.as_str())).await.unwrap();
    let skip = |_:String,_:String| async { panic!("unexpected DNS") };
    let start = || Command::Start {domain:domain.to_uppercase()};
    let id = || async {
        let p=view(&g,&actor,&tenant,&[]).await.unwrap();
        Uuid::parse_str(p["pending"]["id"].as_str().unwrap()).unwrap()
    };
    assert!(apply(&g,&actor,"OTHER",&[],start(),skip).await.is_err());
    assert!(apply(&g,&actor,&tenant,&["owner@school.example".into()],start(),skip).await.is_err());
    assert!(apply(&g,&actor,&tenant,&[],Command::Start{domain:"*.bad".into()},skip).await.is_err());
    apply(&g,&actor,&tenant,&[],start(),skip).await.unwrap();
    assert!(repository::by_staff_email_domain(&g,&domain).await.unwrap().is_none());
    let first=id().await;
    assert!(apply(&g,&actor,&tenant,&[],start(),skip).await.is_err());
    apply(&g,&actor,&tenant,&[],Command::Cancel{id:first},skip).await.unwrap();
    apply(&g,&actor,&tenant,&[],start(),skip).await.unwrap();
    assert!(apply(&g,&actor,&tenant,&[],Command::Verify{id:first},skip).await.is_err());
    let second=id().await;
    g.run(query("MATCH (t:Tenant {tenant_id:$t}) SET t.domain_expires=0").param("t",tenant.as_str())).await.unwrap();
    assert!(apply(&g,&actor,&tenant,&[],Command::Verify{id:second},skip).await.is_err());
    apply(&g,&actor,&tenant,&[],start(),skip).await.unwrap();
    let last=id().await;
    let check=|| Command::Verify{id:last};
    assert!(apply(&g,&actor,&tenant,&[],check(),|_,_|async{Ok(false)}).await.is_err());
    assert!(repository::by_staff_email_domain(&g,&domain).await.unwrap().is_none());
    assert!(apply(&g,&actor,&tenant,&[],check(),skip).await.is_err());
    g.run(query("MATCH (t:Tenant {tenant_id:$t}) REMOVE t.domain_retry").param("t",tenant.as_str())).await.unwrap();
    let pending=view(&g,&actor,&tenant,&[]).await.unwrap();
    apply(&g,&actor,&tenant,&[],check(),|name,value|async move{
        Ok(name==pending["pending"]["name"] && value==pending["pending"]["value"])
    }).await.unwrap();
    let stored=repository::by_staff_email_domain(&g,&domain).await.unwrap().unwrap();
    assert_eq!(stored["tenantId"],tenant);
    assert_eq!(stored["version"],2);
    assert!(stored.get("domainManagement").is_none());
    assert!(apply(&g,&actor,&tenant,&[],check(),skip).await.is_err());
    assert!(apply(&g,&actor,&tenant,&[],start(),skip).await.is_err());
}
