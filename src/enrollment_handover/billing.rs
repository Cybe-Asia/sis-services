use super::{
    auth::Actor,
    repository::{directory, Error},
};
use neo4rs::Graph;
use serde_json::{json, Value};

/// The payer as staff know them: many parent accounts have no `fullName` (staging: all of them), so fall back to the
/// sign-up name, then the email. Empty only when the account has none of them.
const PAYER_NAME: &str = "coalesce(u.fullName,u.name,u.email,'')";
/// School nodes carry `school_name` (payment seed, registry); `name` is the older property.
const SCHOOL_NAME: &str = "coalesce(school.name,school.school_name,school.school_code,school.school_id)";
pub async fn billing_candidates(
    graph: &Graph,
    actor: &Actor,
    school: &str,
    tenant: &str,
) -> Result<Value, Error> {
    let mut allowed=graph.execute(directory(actor,vec!["owner".into(),"finance_admin".into(),"finance_approver".into()],"AND school.school_id=$school AND school.tenant_id=$tenant RETURN school.school_id AS id").param("school",school).param("tenant",tenant)).await.map_err(|_|Error::Unavailable)?;
    if allowed
        .next()
        .await
        .map_err(|_| Error::Unavailable)?
        .is_none()
    {
        return Err(Error::Denied);
    }
    if allowed
        .next()
        .await
        .map_err(|_| Error::Unavailable)?
        .is_some()
    {
        return Err(Error::Denied);
    }
    let family = include_str!("../billing_owner/current_family.cypher")
        .replace("(u:User {id:$payer})", "(u:User)")
        .replace("(s:Student {studentId:$student})", "(s:Student)")
        .replace(
            "(other_user:User {id:$payer})",
            "(other_user:User {id:u.id})",
        )
        .replace(
            "(other_student:Student {studentId:$student})",
            "(other_student:Student {studentId:s.studentId})",
        );
    let body=format!("{family} WHERE e.school_id=$school AND e.tenant_id=$tenant RETURN u.id AS payer,s.studentId AS student,e.student_id AS permanent,s.fullName AS name,{PAYER_NAME} AS parent,sec.section_id AS section,sec.name AS section_name ORDER BY student,payer LIMIT 201");
    let mut rows = graph
        .execute(directory(actor,vec!["owner".into(),"finance_admin".into(),"finance_approver".into()],&format!("AND school.school_id=$school AND school.tenant_id=$tenant CALL {{ {body} }} RETURN payer,student,permanent,name,parent,section,section_name")).param("school", school).param("tenant", tenant))
        .await
        .map_err(|_| Error::Unavailable)?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next().await.map_err(|_| Error::Unavailable)? {
        if candidates.len() == 200 {
            return Err(Error::Unavailable);
        }
        candidates.push(json!({"payerUserId":row.get::<String>("payer").map_err(|_|Error::Unavailable)?,"studentId":row.get::<String>("student").map_err(|_|Error::Unavailable)?,"enrolledStudentId":row.get::<String>("permanent").map_err(|_|Error::Unavailable)?,"studentName":row.get::<String>("name").map_err(|_|Error::Unavailable)?,"payerName":row.get::<String>("parent").map_err(|_|Error::Unavailable)?,"schoolId":school,"tenantId":tenant,"sectionId":row.get::<String>("section").map_err(|_|Error::Unavailable)?,"sectionName":row.get::<String>("section_name").map_err(|_|Error::Unavailable)?}));
    }
    Ok(json!({"contractVersion":1,"schoolId":school,"tenantId":tenant,"candidates":candidates}))
}

pub async fn families(graph: &Graph, actor: &Actor) -> Result<Value, Error> {
    let query = format!("RETURN school.school_id AS school,school.tenant_id AS tenant,{SCHOOL_NAME} AS name ORDER BY school,tenant LIMIT 65");
    let mut rows=graph.execute(directory(actor,vec!["owner".into(),"finance_admin".into(),"finance_approver".into()],&query)).await.map_err(|_|Error::Unavailable)?;
    let mut scopes = Vec::new();
    while let Some(row) = rows.next().await.map_err(|_| Error::Unavailable)? {
        if scopes.len() == 64 {
            return Err(Error::Unavailable);
        }
        scopes.push((
            row.get::<String>("school")
                .map_err(|_| Error::Unavailable)?,
            row.get::<String>("tenant")
                .map_err(|_| Error::Unavailable)?,
            row.get::<String>("name").map_err(|_| Error::Unavailable)?,
        ));
    }
    if scopes.is_empty() {
        return Err(Error::Denied);
    }
    let mut families = Vec::new();
    for (school, tenant, name) in scopes {
        let payload = billing_candidates(graph, actor, &school, &tenant).await?;
        for row in payload["candidates"].as_array().ok_or(Error::Unavailable)? {
            if families.len() == 200 {
                return Err(Error::Unavailable);
            }
            let mut row = row.clone();
            row["schoolName"] = json!(name);
            families.push(row);
        }
    }
    Ok(json!(families))
}

#[cfg(test)]
mod tests {
    use super::{PAYER_NAME, SCHOOL_NAME};
    use neo4rs::{query, Graph};

    #[tokio::test]
    #[ignore = "requires disposable SCHOOL_PORTAL_TEST_BOLT graph"]
    async fn payer_and_school_names_fall_back_to_what_the_nodes_carry() {
        let uri = std::env::var("SCHOOL_PORTAL_TEST_BOLT").unwrap();
        assert_eq!(uri, "127.0.0.1:3223");
        let g = Graph::new(uri, "neo4j", "parent-otp-fixture-password").await.unwrap();
        let tag = format!("billing-names-{}", std::process::id());
        g.run(query(
            "CREATE (:User {t:$t,k:1,fullName:'Ibu Full',name:'Ibu Name',email:'a@x.test'}), \
             (:User {t:$t,k:2,name:'Ibu Name',email:'b@x.test'}), (:User {t:$t,k:3,email:'c@x.test'}), (:User {t:$t,k:4}), \
             (:School {t:$t,k:1,school_id:'SCH-A',school_name:'SMA A',name:'Old A'}), \
             (:School {t:$t,k:2,school_id:'SCH-B',school_name:'SMP B'}), (:School {t:$t,k:3,school_id:'SCH-C',school_code:'C'}), \
             (:School {t:$t,k:4,school_id:'SCH-D'})",
        ).param("t", tag.as_str())).await.unwrap();
        let names = |label: &str, expr: &str| {
            let alias = if label == "User" { "u" } else { "school" };
            format!("MATCH ({alias}:{label} {{t:$t}}) RETURN {expr} AS name ORDER BY {alias}.k")
        };
        for (label, expr, expected) in [
            ("User", PAYER_NAME, vec!["Ibu Full", "Ibu Name", "c@x.test", ""]),
            ("School", SCHOOL_NAME, vec!["Old A", "SMP B", "C", "SCH-D"]),
        ] {
            let mut rows = g.execute(query(&names(label, expr)).param("t", tag.as_str())).await.unwrap();
            let mut got = Vec::new();
            while let Some(row) = rows.next().await.unwrap() {
                got.push(row.get::<String>("name").unwrap());
            }
            assert_eq!(got, expected, "{label}");
        }
        g.run(query("MATCH (n {t:$t}) DETACH DELETE n").param("t", tag.as_str())).await.unwrap();
    }
}
