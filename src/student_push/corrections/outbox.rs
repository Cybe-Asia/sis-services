//! The StudentPush constraint deduplicates a whole correction. Pending jobs
//! are created in that same transaction, leased in small batches and deleted
//! once done. Only aggregate counters survive on the parent claim.
use super::*;
use crate::school_portal::repository::PARENT_ELIGIBLE;
use neo4rs::{query, Graph};
pub(super) type Error = Box<dyn std::error::Error + Send + Sync>;

pub(super) async fn readers(
    graph: &Graph,
    q: &Scope,
    class: &str,
    students: &[String],
) -> Result<HashMap<String, Vec<Recipient>>, Error> {
    let mut readers: HashMap<String, Vec<Recipient>> = HashMap::new();
    for (student, recipient) in repository::linked_recipients(
        graph,
        class,
        &q.school_id,
        &q.tenant_id,
        Some(students),
        GRADES,
    )
    .await?
    {
        readers.entry(student).or_default().push(recipient);
    }
    let mut rows = graph
        .execute(
            query(&format!(
                "MATCH{} WHERE sec.section_id=$class AND s.studentId IN $students
         MATCH(u:User)-[:HAS_APPLICATION]->(l:Lead)-[:HAS_STUDENT]->(s)
         WHERE {PARENT_ELIGIBLE} AND coalesce(u.tenantId,'TENANT-001')=$tenant
         RETURN DISTINCT s.studentId AS student,'parent:' + u.id AS id, coalesce(u.school_locale,'en') AS locale,
         coalesce(u.school_notifications,true) AS notify",
                repository::ENROLLED
            ))
            .param("tenant", q.tenant_id.as_str())
            .param("school", q.school_id.as_str())
            .param("students", students.to_vec())
            .param("class", class),
        )
        .await?;
    while let Some(row) = rows.next().await? {
        readers
            .entry(row.get("student")?)
            .or_default()
            .push(Recipient {
                id: row.get("id")?,
                user: None,
                locale: row.get("locale")?,
                notify: row.get("notify")?,
            });
    }
    Ok(readers)
}

pub(super) async fn enqueue(
    graph: &Graph,
    key: &str,
    q: &Scope,
    class: &str,
    day: &str,
    jobs: Vec<String>,
    skipped: i64,
) -> Result<Claim, Error> {
    let nonce = uuid::Uuid::new_v4().to_string();
    let mut rows=graph.execute(query(
        "OPTIONAL MATCH(o:StudentPush {class_id:$class,school_id:$school,tenant_id:$tenant,day:$day})
         WITH count(o) AS today OPTIONAL MATCH(e:StudentPush {key:$key})
         WITH today,e WHERE e IS NOT NULL OR today<$cap
         MERGE(p:StudentPush {key:$key})
         ON CREATE SET p.claim=$nonce,p.kind=$kind,p.class_id=$class,p.school_id=$school,
             p.tenant_id=$tenant,p.day=$day,p.created_at=datetime(),p.skipped=$skipped,
             p.pending=size($jobs),p.recipients=size($jobs)+$skipped,p.push_failed=0,p.pushed=0,p.no_device=0,
             p.status=CASE WHEN size($jobs)>0 THEN 'sending' ELSE 'sent' END
         WITH p,p.claim=$nonce AS fresh
         FOREACH (job IN CASE WHEN fresh THEN $jobs ELSE [] END |
             CREATE (p)-[:PENDING]->(:GradePushPending {payload:job,due:timestamp(),tries:0}))
         RETURN fresh")
        .param("class",class).param("tenant",q.tenant_id.as_str()).param("school",q.school_id.as_str())
        .param("day",day).param("cap",DAILY_CAP).param("key",key).param("nonce",nonce)
        .param("kind",EVENT_KIND).param("jobs",jobs).param("skipped",skipped)).await?;
    let claim = match rows.next().await? {
        None => Claim::Capped,
        Some(row) if row.get::<bool>("fresh")? => Claim::Fresh,
        Some(_) => Claim::Duplicate,
    };
    while rows.next().await?.is_some() {}
    Ok(claim)
}

pub(super) struct Job {
    pub scope: Scope,
    pub class: String,
    pub delivery: Delivery,
    pub lease: String,
}
pub(super) async fn lease(graph: &Graph) -> Result<Vec<Job>, Error> {
    // Compare again under the write lock. A crashed replica loses its lease after two minutes.
    let mut rows = graph
        .execute(query(
            "MATCH (j:GradePushPending) WHERE j.due<=timestamp()
         WITH j ORDER BY j.due,elementId(j) LIMIT 8
         SET j.lock=true REMOVE j.lock
         WITH j WHERE j.due<=timestamp()
         MATCH (p:StudentPush)-[:PENDING]->(j)
         SET j.lease=randomUUID(), j.due=timestamp()+120000, j.tries=j.tries+1
         RETURN p.tenant_id AS tenant,p.school_id AS school,p.class_id AS class,
         j.lease AS lease, j.payload AS payload",
        ))
        .await?;
    let mut jobs = Vec::new();
    while let Some(row) = rows.next().await? {
        jobs.push(Job {
            scope: Scope {
                school_id: row.get("school")?,
                tenant_id: row.get("tenant")?,
            },
            class: row.get("class")?,
            lease: row.get("lease")?,
            delivery: serde_json::from_str(&row.get::<String>("payload")?)?,
        });
    }
    Ok(jobs)
}

pub(super) enum Outcome {
    Sent,
    NoDevice,
    Skip,
    Retry,
}
pub(super) async fn finish(graph: &Graph, lease: &str, result: Outcome) -> Result<(), Error> {
    let outcome = match result {
        Outcome::Sent => "sent",
        Outcome::NoDevice => "no_device",
        Outcome::Skip => "skip",
        Outcome::Retry => "retry",
    };
    graph
        .run(
            query(
                "MATCH(p:StudentPush)-[r:PENDING]->(j:GradePushPending {lease:$lease})
         SET p.lock=true REMOVE p.lock
         WITH p,r,j,($result='retry' AND j.tries<4) AS retry
         FOREACH (_ IN CASE WHEN retry THEN [1] ELSE [] END |
             SET j.due=timestamp()+15000*j.tries*j.tries REMOVE j.lease)
         FOREACH (_ IN CASE WHEN retry THEN [] ELSE [1] END |
             SET p.pushed=p.pushed+CASE WHEN $result='sent' THEN 1 ELSE 0 END,
                 p.no_device=p.no_device+CASE WHEN $result='no_device' THEN 1 ELSE 0 END,
                 p.skipped=p.skipped+CASE WHEN $result='skip' THEN 1 ELSE 0 END,
                 p.push_failed=p.push_failed+CASE WHEN $result='retry' THEN 1 ELSE 0 END,
                 p.pending=p.pending-1
             DELETE r,j)
         FOREACH (_ IN CASE WHEN p.pending=0 THEN [1] ELSE [] END |
             SET p.status='sent',p.finished_at=datetime())",
            )
            .param("result", outcome)
            .param("lease", lease),
        )
        .await?;
    Ok(())
}
