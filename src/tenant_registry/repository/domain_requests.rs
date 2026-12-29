//! One pending proof per tenant. A pending name never reserves a domain or appears in Auth's lookup.
use super::*;
use crate::tenant_registry::model::host;
use uuid::Uuid;

const PREFIX: &str = "_twsi-verify.";
const LIMIT: i64 = 10;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Command {
    Start { domain: String },
    Verify { id: Uuid },
    Cancel { id: Uuid },
}

struct Pending {
    id: String,
    domain: String,
    proof: String,
    expires: i64,
}

impl Pending {
    fn name(&self) -> String {
        format!("{PREFIX}{}", self.domain)
    }
}

fn allowed(row: &Row, excluded: &[String]) -> Result<bool, Failure> {
    let email: String = row.get("owner_email").map_err(unavailable)?;
    Ok(!email.is_empty() && !excluded.contains(&email))
}

const PENDING: &str = "MATCH (t:Tenant {tenant_id:$tenant}) WHERE t.domain_expires > datetime.realtime().epochSeconds
    RETURN t.domain_request AS id, t.domain_name AS domain, t.domain_proof AS proof, t.domain_expires AS expires";

fn parse(row: Row) -> Result<Pending, Failure> {
    Ok(Pending {
        id: row.get("id").map_err(unavailable)?,
        domain: row.get("domain").map_err(unavailable)?,
        proof: row.get("proof").map_err(unavailable)?,
        expires: row.get("expires").map_err(unavailable)?,
    })
}

pub(crate) async fn view(graph: &Graph, actor: &AdminActor, tenant: &str, excluded: &[String]) -> Result<Value, Failure> {
    let mut owner = graph.execute(owner_check(actor, tenant)).await.map_err(unavailable)?;
    let row = owner.next().await.map_err(unavailable)?.ok_or_else(not_found)?;
    if !allowed(&row, excluded)? {
        return Ok(json!({"enabled":false}));
    }
    drop(owner);
    let mut rows = graph
        .execute(query(PENDING).param("tenant", tenant))
        .await
        .map_err(unavailable)?;
    let pending = rows.next().await.map_err(unavailable)?.map(parse).transpose()?;
    Ok(json!({"enabled":true, "pending":pending.map(|p|json!({
        "id":p.id, "domain":p.domain, "name":p.name(), "value":p.proof, "expiresAt":p.expires
    }))}))
}

#[derive(Clone)]
struct Owner {
    actor: AdminActor,
    tenant: String,
    excluded: Vec<String>,
}

impl Owner {
    async fn check(&self, tx: &mut Txn) -> Result<(), Failure> {
        let (_, status) = lock(tx, &self.tenant).await?.ok_or_else(not_found)?;
        let row = first(tx, owner_check(&self.actor, &self.tenant))
            .await?
            .ok_or_else(not_found)?;
        if !allowed(&row, &self.excluded)? {
            return Err(not_found());
        }
        if !matches!(status, Some(Status::Trial | Status::Active)) {
            return Err(conflict("TENANT_NOT_ACTIVE"));
        }
        Ok(())
    }

    async fn available(&self, tx: &mut Txn, name: &str) -> Result<(), Failure> {
        let row = first(
            tx,
            query(
                "MATCH (t:Tenant {tenant_id:$tenant})
            OPTIONAL MATCH (t)-[:STAFF_EMAIL_DOMAIN]->(d)
            RETURN count(d) AS n, EXISTS { MATCH (:TenantStaffEmailDomain {domain:$name}) } AS taken",
            )
            .param("tenant", self.tenant.as_str())
            .param("name", name),
        )
        .await?
        .ok_or_else(not_found)?;
        if row.get::<bool>("taken").map_err(unavailable)? {
            return Err(conflict("STAFF_EMAIL_DOMAIN_TAKEN"));
        }
        if row.get::<i64>("n").map_err(unavailable)? >= LIMIT {
            return Err(conflict("DOMAIN_LIMIT"));
        }
        Ok(())
    }

    fn write(&self, statement: &str) -> Query {
        query(statement)
            .param("tenant", self.tenant.as_str())
            .param("actor", self.actor.staff.as_str())
    }

    async fn begin(&self, tx: &mut Txn, domain: String) -> Result<(), Failure> {
        let domain = host(&domain)
            .filter(|v| v.len() + PREFIX.len() <= 253)
            .ok_or_else(crate::tenant_registry::invalid)?;
        self.available(tx, &domain).await?;
        let statement = self
            .write(
                "MATCH (t:Tenant {tenant_id:$tenant})
            WHERE coalesce(t.domain_expires,0) <= datetime.realtime().epochSeconds
            SET t.domain_request=$id, t.domain_name=$domain, t.domain_proof=$proof,
                t.domain_expires=datetime.realtime().epochSeconds+86400
            CREATE (:TenantRegistryAudit {tenant_id:$tenant, action:'staff_domain.requested',
                actor:$actor, domain:$domain, at:datetime()}) RETURN t.domain_request AS id",
            )
            .param("id", Uuid::new_v4().to_string())
            .param("domain", domain)
            .param("proof", format!("twsi-verification={}", Uuid::new_v4().simple()));
        first(tx, statement).await?.ok_or_else(stale)?;
        Ok(())
    }

    async fn lookup(&self, tx: &mut Txn, id: Uuid) -> Result<Pending, Failure> {
        let row = first(tx, self.write(PENDING)).await?.ok_or_else(stale)?;
        let p = parse(row)?;
        if p.id != id.to_string() {
            return Err(stale());
        }
        self.available(tx, &p.domain).await?;
        let q = self.write(
            "MATCH (t:Tenant {tenant_id:$tenant})
           WHERE coalesce(t.domain_retry,0) <= datetime.realtime().epochSeconds
           SET t.domain_retry=datetime.realtime().epochSeconds+15 RETURN t.domain_retry AS next_check",
        );
        first(tx, q).await?.ok_or_else(|| conflict("DNS_WAIT"))?;
        Ok(p)
    }

    async fn finish(&self, tx: &mut Txn, id: &str, verified: Option<&Pending>) -> Result<(), Failure> {
        if let Some(p) = verified {
            self.available(tx, &p.domain).await?;
            if claim(tx, &self.tenant, DOMAINS, std::slice::from_ref(&p.domain))
                .await?
                .is_some()
            {
                return Err(conflict("STAFF_EMAIL_DOMAIN_TAKEN"));
            }
            let attach = self
                .write(
                    "MATCH (t:Tenant {tenant_id:$tenant}),(d:TenantStaffEmailDomain {domain:$domain})
                WHERE t.domain_request=$id AND t.domain_name=$domain AND t.domain_proof=$proof
                  AND t.domain_expires>datetime.realtime().epochSeconds
                CREATE (t)-[:STAFF_EMAIL_DOMAIN]->(d)
                SET t.version=t.version+1, t.updated_at=datetime() RETURN t.version AS version",
                )
                .param("id", id)
                .param("proof", p.proof.as_str())
                .param("domain", p.domain.as_str());
            first(tx, attach).await?.ok_or_else(stale)?;
        }
        let q = self.write("MATCH (t:Tenant {tenant_id:$tenant}) WHERE t.domain_request=$id
             CREATE (:TenantRegistryAudit {tenant_id:$tenant, action:$action, actor:$actor, domain:t.domain_name, at:datetime()})
             REMOVE t.domain_request, t.domain_proof, t.domain_name, t.domain_expires
             RETURN t.version AS version")
            .param("id",id).param("action",if verified.is_some() {"staff_domain.verified"} else {"staff_domain.cancelled"});
        first(tx, q).await?.ok_or_else(stale)?;
        Ok(())
    }
}

fn stale() -> Failure {
    conflict("DOMAIN_REQUEST_CHANGED")
}

pub(crate) async fn apply<F, Fut>(
    graph: &Graph,
    actor: &AdminActor,
    tenant: &str,
    excluded: &[String],
    command: Command,
    verify: F,
) -> Result<(), Failure>
where
    F: FnOnce(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<bool, ()>>,
{
    let owner = Owner {
        actor: actor.clone(),
        tenant: tenant.to_owned(),
        excluded: excluded.to_vec(),
    };
    let check = owner.clone();
    let pending = in_txn(graph, move |tx| {
        Box::pin(async move {
            check.check(tx).await?;
            match command {
                Command::Start { domain } => check.begin(tx, domain).await?,
                Command::Cancel { id } => check.finish(tx, &id.to_string(), None).await?,
                Command::Verify { id } => return check.lookup(tx, id).await.map(Some),
            }
            Ok(None)
        })
    })
    .await?;
    let Some(p) = pending else { return Ok(()) };
    // Never hold the graph lock over the network. Check current authority and proof again after DNS.
    match verify(p.name(), p.proof.clone()).await {
        Ok(false) => return Err(conflict("DNS_NOT_FOUND")),
        Err(()) => return Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "DNS_UNAVAILABLE", json!({}))),
        Ok(true) => {}
    }
    in_txn(graph, move |tx| {
        Box::pin(async move {
            owner.check(tx).await?;
            owner.finish(tx, &p.id, Some(&p)).await
        })
    })
    .await
}
