use super::*;
use outbox::{Job, Outcome};
use std::time::Duration;

/// One process-owned worker, with leased jobs recoverable after SIGTERM.
pub(crate) fn start(s: AppState) {
    tokio::spawn(async move {
        loop {
            match outbox::lease(&s.graph).await {
                Ok(jobs) if !jobs.is_empty() => {
                    let mut tasks = tokio::task::JoinSet::new();
                    for job in jobs {
                        let state = s.clone();
                        tasks.spawn(async move {
                            let outcome = match tokio::time::timeout(
                                Duration::from_secs(40),
                                deliver(&state, &job),
                            )
                            .await
                            {
                                Ok(Ok(result)) => result,
                                _ => Outcome::Retry,
                            };
                            if outbox::finish(&state.graph, &job.lease, outcome)
                                .await
                                .is_err()
                            {
                                tracing::warn!("grade push outcome pending");
                            }
                        });
                    }
                    while let Some(finished) = tasks.join_next().await {
                        if finished.is_err() {
                            tracing::warn!("grade push task interrupted");
                        }
                    }
                    continue;
                }
                Err(_) => tracing::warn!("grade push queue unavailable"),
                _ => (),
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

async fn deliver(s: &AppState, job: &Job) -> Result<Outcome, outbox::Error> {
    let q = &job.scope;
    let zone = ZoneOf::School {
        tenant: &q.tenant_id,
        school: &q.school_id,
    }
    .read(&s.graph)
    .await?;
    if quiet(local_now(zone).hour()) {
        return Ok(Outcome::Skip);
    }
    let student = &job.delivery.target.student_id;
    let readers = outbox::readers(&s.graph, q, &job.class, std::slice::from_ref(student)).await?;
    let Some(reader) = readers
        .get(student)
        .into_iter()
        .flatten()
        .find(|r| r.id == job.delivery.recipient && r.notify)
    else {
        return Ok(Outcome::Skip);
    };
    let (Some(origin), Some(token)) = (
        &s.config.notification_service_url,
        &s.config.notification_internal_token,
    ) else {
        return Ok(Outcome::Retry);
    };
    let response = s
        .http_client
        .post(format!("{}/api/push/v1/send", origin.trim_end_matches('/')))
        .header("X-Internal-Token", token)
        .json(
            &job.delivery
                .payload(&job.class, &q.tenant_id, &reader.locale),
        )
        .timeout(Duration::from_secs(25))
        .send()
        .await?;
    if !response.status().is_success() {
        return Ok(Outcome::Retry);
    }
    let reply = response.json::<Value>().await?;
    Ok(match reply["data"]["sent"].as_u64() {
        Some(0) => Outcome::NoDevice,
        Some(_) => Outcome::Sent,
        None => Outcome::Retry,
    })
}
