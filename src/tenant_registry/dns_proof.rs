//! Resolve only the server-generated TXT name. Never send the tenant, actor or proof to the resolver.
use reqwest::{redirect::Policy, Client};
use serde::Deserialize;
use std::{sync::OnceLock, time::Duration};

const PUBLIC_DNS: &str = "https://dns.google/resolve";
const TXT: u16 = 16;
const MAX: usize = 65536;

#[derive(Deserialize)]
struct Record {
    name: String,
    #[serde(rename = "type")]
    kind: u16,
    data: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    status: u16,
    #[serde(rename = "TC")]
    truncated: bool,
    question: Vec<Record>,
    #[serde(default)]
    answer: Vec<Record>,
}

fn matches(raw: &[u8], name: &str, expected: &str) -> Result<bool, ()> {
    let response: Answer = serde_json::from_slice(raw).map_err(|_| ())?;
    let is_txt = |rr: &Record| rr.kind == TXT && rr.name.trim_end_matches('.').eq_ignore_ascii_case(name);
    if response.truncated || response.question.len() != 1 || !is_txt(&response.question[0]) {
        return Err(());
    }
    match response.status {
        3 => Ok(false),
        0 => Ok(response.answer.iter().any(|rr| {
            is_txt(rr)
                && rr.data.as_deref().is_some_and(|v| {
                    v == expected || v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) == Some(expected)
                })
        })),
        _ => Err(()),
    }
}

pub(super) async fn verify(name: String, expected: String) -> Result<bool, ()> {
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            Client::builder()
                .https_only(true)
                .redirect(Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
        })
        .as_ref()
        .map_err(|_| ())?;
    let mut response = client
        .get(PUBLIC_DNS)
        .query(&[("name", name.as_str()), ("type", "TXT"), ("edns_client_subnet", "0.0.0.0/0")])
        .send()
        .await
        .map_err(|_| ())?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if bytes.len() + chunk.len() > MAX {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    matches(&bytes, &name, &expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn exact_txt_only() {
        let name = "_twsi-verify.school.example";
        let check = |status, tc, host: &str, kind, value: &str| {
            let raw = json!({"Status":status,"TC":tc,"Question":[{"name":name,"type":16}],
                "Answer":[{"name":host,"type":kind,"data":value}]});
            matches(raw.to_string().as_bytes(), name, "proof")
        };
        assert_eq!(check(0, false, name, 16, "proof"), Ok(true));
        assert_eq!(check(0, false, "_twsi-verify.school.example.", 16, "\"proof\""), Ok(true));
        assert_eq!(check(0, false, name, 16, "proof-more"), Ok(false));
        assert_eq!(check(0, false, name, 5, "proof"), Ok(false));
        assert_eq!(check(0, false, "other.example", 16, "proof"), Ok(false));
        assert_eq!(check(3, false, name, 16, "proof"), Ok(false));
        assert_eq!(check(2, false, name, 16, "proof"), Err(()));
        assert_eq!(check(0, true, name, 16, "proof"), Err(()));
    }
}

/// Optional connectivity check. The reserved example domain cannot activate any account.
#[tokio::test]
#[ignore = "requires public DNS over HTTPS"]
async fn public_resolver_smoke() {
    assert_eq!(verify("_twsi-verify.example.org".into(),"twsi-verification=synthetic".into()).await, Ok(false));
}
