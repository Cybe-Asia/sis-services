//! Bulk import against a disposable graph, with two tenants (ADR 0029 Decision 11): a caller of tenant A gets
//! 404 on tenant B's import routes and records, and no row of A's files reaches B's schools, classes or students.
use super::*;
use neo4rs::{query, Graph};

const KEY: &str = "synthetic-import-staff-key-at-least-32-bytes";
const ISSUER: &str = "https://auth.import.example.test/staff-api";

struct Fixture {
    tag: String,
    ta: String,
    tb: String,
}
impl Fixture {
    fn school(&self, t: &str) -> String {
        format!("{}-S{t}", self.tag)
    }
    fn class(&self, t: &str) -> String {
        format!("{}-sec-{t}", self.tag)
    }
    fn headers(&self, who: &str) -> HeaderMap {
        let mut header = jsonwebtoken::Header::default();
        header.typ = Some("staff-api+jwt".into());
        let now = chrono::Utc::now().timestamp();
        let claims = json!({"sub": format!("{}-{who}-user", self.tag), "staff_member_id": format!("{}-{who}", self.tag),
            "scope": "staff_downstream", "iss": ISSUER, "aud": "digital-school-admin-api", "iat": now, "exp": now + 600});
        let token = jsonwebtoken::encode(&header, &claims, &jsonwebtoken::EncodingKey::from_secret(KEY.as_bytes())).unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {token}").parse().unwrap());
        h
    }
}

fn state(g: &Graph) -> AppState {
    AppState {
        graph: g.clone(),
        config: crate::config::config::AppConfig {
            jwt_secret: "synthetic-parent-key-at-least-32-bytes".into(),
            staff_downstream_jwt_secret: Some(KEY.into()),
            staff_downstream_jwt_issuer: Some(ISSUER.into()),
            ..Default::default()
        },
        http_client: reqwest::Client::new(),
    }
}

async fn post(s: &AppState, f: &Fixture, who: &str, tenant: &str, body: Value) -> Result<Value, (u16, Value)> {
    post_import(State(s.clone()), f.headers(who), Path(tenant.into()), Ok(Json(serde_json::from_value(body).unwrap())))
        .await
        .map(|Json(v)| v["data"].clone())
        .map_err(|(status, Json(v))| (status.as_u16(), v["error"].clone()))
}
fn body(kind: &str, dry: bool, key: Option<&str>, csv: &str) -> Value {
    json!({"kind": kind, "dryRun": dry, "idempotencyKey": key, "csv": csv})
}
fn codes(v: &Value) -> Vec<(i64, String)> {
    v["errors"].as_array().unwrap().iter().map(|e| (e["line"].as_i64().unwrap(), e["code"].as_str().unwrap().to_owned())).collect()
}
async fn count(g: &Graph, cypher: &str, f: &Fixture) -> i64 {
    let q = query(cypher).param("ta", f.ta.as_str()).param("tb", f.tb.as_str()).param("tag", f.tag.as_str());
    g.execute(q).await.unwrap().next().await.unwrap().unwrap().get::<i64>("n").unwrap()
}

#[tokio::test]
#[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
async fn imports_stay_inside_the_callers_tenant_and_schools() {
    let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
    assert!(uri.starts_with("127.0.0.1:"), "a disposable local graph only");
    let password = std::env::var("SCHOOL_PORTAL_TEST_PASSWORD").unwrap_or_else(|_| "parent-otp-fixture-password".into());
    let g = Graph::new(uri, "neo4j", &password).await.unwrap();
    init(&g).await.unwrap();
    let tag = format!("imp{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let f = Fixture { ta: format!("TA-{}", tag[3..].to_uppercase()), tb: format!("TB-{}", tag[3..].to_uppercase()), tag };
    for (who, roles, schools, tenants) in [
        ("owner-a", vec!["owner"], vec![], vec![f.ta.clone()]),
        ("admin-b", vec!["school_admin"], vec![f.school("b")], vec![f.tb.clone()]),
        ("teacher-a", vec!["teacher"], vec![f.school("a")], vec![f.ta.clone()]),
    ] {
        g.run(query("CREATE(:User {id:$subject,staffMemberId:$staff,imp:$tag})-[:STAFF_MEMBER]->(:StaffMember {id:$staff,membershipStatus:'ACTIVE',roles:$roles,schoolIds:$schools,tenantIds:$tenants,teamIds:[],imp:$tag})")
            .param("subject", format!("{}-{who}-user", f.tag)).param("staff", format!("{}-{who}", f.tag))
            .param("roles", roles).param("schools", schools).param("tenants", tenants).param("tag", f.tag.as_str()))
            .await
            .unwrap();
    }
    g.run(query("UNWIND [[$ta,$sa,$ca],[$tb,$sb,$cb]] AS x \
        CREATE(t:Tenant {tenant_id:x[0],name:x[0],status:'active',version:1,imp:$tag}) \
        CREATE(s:School {school_id:x[1],tenant_id:x[0],school_name:x[1],status:'active',imp:$tag})-[:BELONGS_TO_TENANT]->(t) \
        CREATE(:Section {section_id:x[2],school_id:x[1],tenant_id:x[0],name:'7A',year_group:'Grade 7',academic_year:'2026/2027',academic_year_code:'2026/2027',status:'active',imp:$tag}) \
        WITH x WHERE x[0]=$tb MATCH(sec:Section {section_id:x[2]}) \
        CREATE(st:Student {studentId:$child,fullName:'Anak B',nisn:'9900000001',imp:$tag})-[:ENROLLED_AS]->(:EnrolledStudent {student_id:$child+'-p',applicant_student_id:$child,status:'active',school_id:x[1],tenant_id:x[0],imp:$tag})-[:ENROLLED_IN]->(sec)")
        .param("ta", f.ta.as_str()).param("tb", f.tb.as_str()).param("sa", f.school("a")).param("sb", f.school("b"))
        .param("ca", f.class("a")).param("cb", f.class("b")).param("child", format!("{}-child-b", f.tag)).param("tag", f.tag.as_str()))
        .await
        .unwrap();
    let s = state(&g);
    let (sa, sb, ca, cb) = (f.school("a"), f.school("b"), f.class("a"), f.class("b"));

    // Dry run: per-row errors, nothing written. Tenant B's school is not A's to fill.
    let classes = format!("schoolId,name,yearGroup,academicYear\n{sa},7B,Grade 7,2026/2027\n{sb},7C,Grade 7,2026/2027\n{sa},7A,Grade 7,2026/2027\n{sa},7b,Grade 7,2026/2027\n");
    let dry = post(&s, &f, "owner-a", &f.ta, body("classes", true, None, &classes)).await.unwrap();
    assert_eq!((dry["total"].clone(), dry["valid"].clone()), (json!(4), json!(1)));
    assert_eq!(codes(&dry), vec![(3, "SCHOOL_NOT_ALLOWED".into()), (4, "CLASS_EXISTS".into()), (5, "DUPLICATE_ROW".into())]);
    // A commit with errors writes nothing and answers them.
    let (status, refused) = post(&s, &f, "owner-a", &f.ta, body("classes", false, Some("k1"), &classes)).await.unwrap_err();
    assert_eq!((status, refused["code"].as_str().unwrap()), (422, "IMPORT_INVALID"));
    assert_eq!(count(&g, "MATCH(s:Section {tenant_id:$ta}) RETURN count(s) AS n", &f).await, 1);

    // Tenant B's administrator and A's teacher reach nothing of A, and A's Owner nothing of B: 404, not 403.
    let one_class = format!("schoolId,name,yearGroup,academicYear\n{sa},7B,Grade 7,2026/2027\n");
    for (who, tenant) in [("admin-b", f.ta.as_str()), ("teacher-a", f.ta.as_str()), ("owner-a", f.tb.as_str()), ("owner-a", "TENANT-NOPE")] {
        let (status, e) = post(&s, &f, who, tenant, body("classes", true, None, &one_class)).await.unwrap_err();
        assert_eq!((status, e["code"].as_str().unwrap()), (404, "TENANT_NOT_FOUND"), "{who} on {tenant}");
    }

    // Commit; a retry with the same key replays the record and writes nothing more.
    let done = post(&s, &f, "owner-a", &f.ta, body("classes", false, Some("k1"), &one_class)).await.unwrap();
    assert_eq!((done["status"].as_str(), done["created"].as_i64(), done["schoolIds"].clone()), (Some("completed"), Some(1), json!([sa])));
    let new_class = done["createdIds"][0]["classId"].as_str().unwrap().to_owned();
    let again = post_import(State(s.clone()), f.headers("owner-a"), Path(f.ta.clone()), Ok(Json(serde_json::from_value(body("classes", false, Some("k1"), &one_class)).unwrap()))).await.unwrap().0;
    assert_eq!((again["replayed"].clone(), again["data"]["importId"].clone()), (json!(true), done["importId"].clone()));
    assert_eq!(count(&g, "MATCH(s:Section {tenant_id:$ta}) RETURN count(s) AS n", &f).await, 2);

    // Students: into A's own classes only, with their NISN unique across tenants.
    let students = format!("schoolId,classId,fullName,dateOfBirth,gender,nisn\n{sa},{new_class},Siti Aminah,2013-04-02,female,9900000002\n{sa},{cb},Budi,2013-01-01,,\n{sb},{cb},Cici,2013-01-01,,\n{sa},{ca},Dodi,2013-01-01,male,9900000001\n");
    let dry = post(&s, &f, "owner-a", &f.ta, body("students", true, None, &students)).await.unwrap();
    assert_eq!(codes(&dry), vec![(3, "CLASS_NOT_FOUND".into()), (4, "SCHOOL_NOT_ALLOWED".into()), (5, "NISN_IN_USE".into())]);
    let one_student = format!("schoolId,classId,fullName,dateOfBirth,gender,nisn\n{sa},{new_class},Siti Aminah,2013-04-02,female,9900000002\n");
    let done = post(&s, &f, "owner-a", &f.ta, body("students", false, Some("k2"), &one_student)).await.unwrap();
    assert_eq!(done["status"], "completed", "{done}");
    let retry = post(&s, &f, "owner-a", &f.ta, body("students", false, Some("k2"), &one_student)).await.unwrap();
    assert_eq!(retry["createdIds"][0]["studentId"], done["createdIds"][0]["studentId"]);
    let changed = one_student.replace("Siti Aminah", "Other");
    assert_eq!(post(&s, &f, "owner-a", &f.ta, body("students", false, Some("k2"), &changed)).await.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(
        count(&g, "MATCH(s:Student {nisn:'9900000002'})-[:ENROLLED_AS]->(e:EnrolledStudent {status:'active',tenant_id:$ta})-[:ENROLLED_IN]->(:Section {tenant_id:$ta}) WHERE e.student_id STARTS WITH 'STU-' RETURN count(e) AS n", &f).await,
        1
    );

    let similar = format!("schoolId,classId,fullName,dateOfBirth\n{sa},{ca},SITI   Aminah,2013-04-02\n");
    let dry = post(&s, &f, "owner-a", &f.ta, body("students", true, None, &similar)).await.unwrap();
    assert_eq!(codes(&dry), vec![(2, "DUPLICATE_ROW".into())]);
    let within = format!("schoolId,classId,fullName,dateOfBirth\n{sa},{ca},Name  New,2013-04-02\n{sa},{ca},Name New,2013-04-02\n");
    let dry = post(&s, &f, "owner-a", &f.ta, body("students", true, None, &within)).await.unwrap();
    assert_eq!(codes(&dry), vec![(3, "DUPLICATE_ROW".into())]);

    // The handover's enrolment: same audit row (kind `bulk_import`) and enrolment-history year.
    assert_eq!(
        count(&g, "MATCH(s:Student {nisn:'9900000002'})-[:ENROLLED_AS]->(e:EnrolledStudent) MATCH(a:SISEnrollmentAudit {kind:'bulk_import',enrolled_student_id:e.student_id,tenant_id:$ta}) WHERE a.import_id=e.import_id AND e.student_number IS NOT NULL MATCH(:SISEnrolmentPeriod {student_id:s.studentId,tenant_id:$ta,source:'import'}) RETURN count(a) AS n", &f).await,
        1
    );

    // Guardians: by NISN or id, only of A's own students; B's student is unknown to A.
    let guardians = format!("studentId,studentNisn,fullName,relationship,phonePrimary,email\n,9900000002,Ibu Siti,mother,0812 1111 2222,ibu@example.test\n{}-child-b,,Ibu B,mother,0812 1111 3333,\n,9900000001,Ayah B,father,0812 1111 4444,\n", f.tag);
    let dry = post(&s, &f, "owner-a", &f.ta, body("guardians", true, None, &guardians)).await.unwrap();
    assert_eq!(codes(&dry), vec![(3, "STUDENT_NOT_FOUND".into()), (4, "STUDENT_NOT_FOUND".into())]);
    assert_eq!(dry["guardianRows"].as_array().unwrap().len(), 1);
    assert_eq!(dry["guardianRows"][0]["remaining"], 3);
    assert_eq!(dry["guardianRows"][0]["sectionId"], new_class);
    let one_guardian = "studentNisn,fullName,relationship,phonePrimary\n9900000002,Ibu Siti,mother,0812 1111 2222\n";
    let done = post(&s, &f, "owner-a", &f.ta, body("guardians", false, Some("k3"), one_guardian)).await.unwrap();
    assert_eq!(done["status"], "completed", "{done}");
    assert_eq!(count(&g, "MATCH(:Student {nisn:'9900000002'})-[:HAS_GUARDIAN]->(g:Guardian {tenant_id:$ta}) RETURN count(g) AS n", &f).await, 1);
    assert_eq!(count(&g, "MATCH(:Student {nisn:'9900000001'})-[:HAS_GUARDIAN]->(g) RETURN count(g) AS n", &f).await, 0);

    let again = post(&s, &f, "owner-a", &f.ta, body("guardians", true, None, one_guardian)).await.unwrap();
    assert_eq!(codes(&again), vec![(2, "DUPLICATE_ROW".into())]);
    assert_eq!(again["guardianRows"][0]["remaining"], 2);
    assert_eq!(again["guardianRows"][0]["sectionId"], new_class);

    // Staff are Auth's records: not an import kind here.
    let staff = format!("schoolId,email,fullName,role\n{sa},guru@example.test,Bu Rina,teacher\n");
    assert_eq!(post(&s, &f, "owner-a", &f.ta, body("staff", true, None, &staff)).await.unwrap_err().0, 400);

    // History: A's Owner sees A's three imports, newest first, page by page; B sees none of them.
    let page = |who: &str, tenant: &str, limit: i64, cursor: Option<String>| {
        list_imports(State(s.clone()), f.headers(who), Path(tenant.to_owned()), Ok(Query(PageQuery { limit: Some(limit), cursor })))
    };
    let Json(first) = page("owner-a", &f.ta, 2, None).await.unwrap();
    let items = first["data"]["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|i| i["kind"].as_str().unwrap()).collect::<Vec<_>>(), vec!["guardians", "students"]);
    let Json(second) = page("owner-a", &f.ta, 2, first["data"]["nextCursor"].as_str().map(str::to_owned)).await.unwrap();
    assert_eq!(second["data"]["items"][0]["kind"], "classes");
    assert_eq!(second["data"]["nextCursor"], Value::Null);
    let Json(of_b) = page("admin-b", &f.tb, 25, None).await.unwrap();
    assert_eq!(of_b["data"]["items"], json!([]));
    assert_eq!(page("admin-b", &f.ta, 25, None).await.unwrap_err().0, StatusCode::NOT_FOUND);
    let id = items[0]["importId"].as_str().unwrap().to_owned();
    let Json(detail) = get_import(State(s.clone()), f.headers("owner-a"), Path((f.ta.clone(), id.clone()))).await.unwrap();
    assert_eq!((detail["data"]["importedBy"].clone(), detail["data"]["errors"].clone()), (json!(format!("{}-owner-a", f.tag)), json!([])));
    for (who, tenant) in [("admin-b", f.ta.as_str()), ("admin-b", f.tb.as_str())] {
        assert_eq!(get_import(State(s.clone()), f.headers(who), Path((tenant.into(), id.clone()))).await.unwrap_err().0, StatusCode::NOT_FOUND);
    }

    // Nothing of tenant B changed.
    assert_eq!(count(&g, "MATCH(s:Section {tenant_id:$tb}) RETURN count(s) AS n", &f).await, 1);
    assert_eq!(count(&g, "MATCH(e:EnrolledStudent {tenant_id:$tb}) RETURN count(e) AS n", &f).await, 1);

    g.run(query("MATCH(s:Student)-[:ENROLLED_AS]->(e:EnrolledStudent) WHERE e.tenant_id IN [$ta,$tb] OPTIONAL MATCH(s)-[:HAS_GUARDIAN]->(gd) DETACH DELETE s,gd")
        .param("ta", f.ta.as_str()).param("tb", f.tb.as_str())).await.unwrap();
    g.run(query("MATCH(n) WHERE n.imp=$tag OR n.tenant_id IN [$ta,$tb] DETACH DELETE n")
        .param("ta", f.ta.as_str()).param("tb", f.tb.as_str()).param("tag", f.tag.as_str())).await.unwrap();
}
