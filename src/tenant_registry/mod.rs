//! Tenant and school registry (ADR 0029 Decision 2, `docs/TENANT_REGISTRY.md`). The platform API creates and
//! changes tenants and their schools; other services read a tenant by id or by request host.
use crate::academic_staffing::repository::{refuse, Failure};
use crate::config::config::AppConfig;
use crate::school_portal::auth::internal_token;
use crate::AppState;
use axum::{
    body::Bytes,
    extract::{rejection::BytesRejection, rejection::JsonRejection, rejection::QueryRejection, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

mod dns_proof;
pub mod logo;
pub mod model;
pub mod onboarding;
pub mod read_aloud_voices;
pub mod region;
pub mod repository;

use model::{registry_id, ProfileInput, SchoolInput, StatusInput, TenantInput};
pub use repository::init;

fn invalid() -> Failure {
    refuse(StatusCode::BAD_REQUEST, "INVALID_INPUT", json!({}))
}
fn not_found() -> Failure {
    refuse(StatusCode::NOT_FOUND, "TENANT_NOT_FOUND", json!({}))
}

// shortcut: platform writes take the shared TENANT_REGISTRY_ADMIN_TOKEN service token. T3 added the platform
// operator role (Auth `PlatformOperator`) but no Staff SSO audience for the Platform Console, and an Admin staff
// credential must never reach platform routes (ADR 0005, 0029 Decision 5). T4 registers the Console audience; then
// accept its credential here with a live `PlatformOperator {status:'ACTIVE'}` check instead of this token.
fn platform(config: &AppConfig, h: &HeaderMap) -> Result<(), Failure> {
    internal_token(config.tenant_registry_admin_token.as_deref(), h)
}
/// Reads take the read token other services hold, or the platform token.
fn reader(config: &AppConfig, h: &HeaderMap) -> Result<(), Failure> {
    internal_token(config.tenant_registry_read_token.as_deref(), h).or_else(|refused| {
        platform(config, h).map_err(|other| if other.0 == StatusCode::UNAUTHORIZED { other } else { refused })
    })
}

fn tenant_id(id: &str) -> Result<(), Failure> {
    registry_id(id).then_some(()).ok_or_else(invalid)
}

async fn found(state: &AppState, tenant: &str) -> Result<Json<Value>, Failure> {
    repository::by_id(&state.graph, tenant).await?.map(Json).ok_or_else(not_found)
}

async fn get_tenant(State(state): State<AppState>, h: HeaderMap, Path(tenant): Path<String>) -> Result<Json<Value>, Failure> {
    reader(&state.config, &h)?;
    tenant_id(&tenant)?;
    found(&state, &tenant).await
}

/// Every serving tenant's Parent/Learning host pairs (ADR 0030 Decision 5); web apps cache the whole list, so an
/// unknown host costs them no lookup.
async fn get_web_hosts(State(state): State<AppState>, h: HeaderMap) -> Result<Json<Value>, Failure> {
    reader(&state.config, &h)?;
    Ok(Json(json!({"pairs": repository::web_host_pairs(&state.graph).await?})))
}

/// Exactly one of `host` (request host) or `staffEmailDomain` (Auth staff sign-in).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Lookup {
    host: Option<String>,
    staff_email_domain: Option<String>,
}

/// An unknown host or domain is a 404: the caller refuses the request (ADR 0029 Decision 3).
async fn get_by_lookup(
    State(state): State<AppState>,
    h: HeaderMap,
    q: Result<Query<Lookup>, QueryRejection>,
) -> Result<Json<Value>, Failure> {
    reader(&state.config, &h)?;
    let Query(q) = q.map_err(|_| invalid())?;
    let found = match (q.host, q.staff_email_domain) {
        (Some(host), None) => repository::by_host(&state.graph, &model::host(&host).ok_or_else(invalid)?).await?,
        (None, Some(domain)) => {
            repository::by_staff_email_domain(&state.graph, &model::host(&domain).ok_or_else(invalid)?).await?
        }
        _ => return Err(invalid()),
    };
    found.map(Json).ok_or_else(not_found)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageQuery {
    limit: Option<i64>,
    cursor: Option<String>,
}

/// Platform Console list: tenants by id, `limit` 1–100 (default 25), `cursor` = the last id of the previous page.
async fn list_tenants(
    State(state): State<AppState>,
    h: HeaderMap,
    q: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    let Query(q) = q.map_err(|_| invalid())?;
    let limit = q.limit.unwrap_or(25);
    let cursor = q.cursor.filter(|c| !c.is_empty());
    if !(1..=100).contains(&limit) || cursor.as_deref().is_some_and(|c| !registry_id(c)) {
        return Err(invalid());
    }
    let (items, next) = repository::page(&state.graph, cursor.as_deref(), limit).await?;
    Ok(Json(json!({"items": items, "nextCursor": next})))
}

async fn put_tenant(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Json<TenantInput>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    let Json(input) = body.map_err(|_| invalid())?;
    let actor = platform_actor(&h)?;
    let input = input.validated().ok_or_else(invalid)?;
    repository::save_tenant(&state.graph, &tenant, input, actor).await?;
    found(&state, &tenant).await
}

/// Who made a platform write: the operator the Console's server session names; the platform token is the trust here.
fn platform_actor(h: &HeaderMap) -> Result<Option<String>, Failure> {
    let actor = h.get("x-platform-actor").and_then(|v| v.to_str().ok()).map(str::trim).filter(|a| !a.is_empty());
    if actor.is_some_and(|a| a.chars().count() > 200 || a.chars().any(char::is_control)) {
        return Err(invalid());
    }
    Ok(actor.map(str::to_owned))
}

fn onboarding_not_found() -> Failure {
    refuse(StatusCode::NOT_FOUND, "ONBOARDING_NOT_FOUND", json!({}))
}

/// One-step onboarding (ADR 0033): tenant, schools and the record in one transaction. A replay of the same body
/// answers 200 with `replayed: true` and writes nothing.
async fn put_onboarding(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    let Json(body) = body.map_err(|_| invalid())?;
    let actor = platform_actor(&h)?;
    // serde_json keeps object keys sorted, so this string is the same for the same request. The Owner is compared on
    // its own: until it is recorded, a retry may correct it.
    let mut fixed = body.clone();
    if let Some(fields) = fixed.as_object_mut() {
        fields.remove("owner");
    }
    let request = fixed.to_string();
    let input: onboarding::OnboardingInput = serde_json::from_value(body).map_err(|_| invalid())?;
    let input = input.validated().ok_or_else(invalid)?;
    let replayed = onboarding::onboard(&state.graph, &tenant, input, request, actor).await?;
    let record = onboarding::get(&state.graph, &tenant).await?.ok_or_else(onboarding_not_found)?;
    let Json(tenant) = found(&state, &tenant).await?;
    Ok(Json(json!({"replayed": replayed, "onboarding": record, "tenant": tenant})))
}

/// Active students of the tenant now, per school and in total (ADR 0034 B1); aggregates only, no personal data.
async fn get_student_count(State(state): State<AppState>, h: HeaderMap, Path(tenant): Path<String>) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    let (schools, total) = repository::student_count(&state.graph, &tenant).await?.ok_or_else(not_found)?;
    Ok(Json(json!({"tenantId": tenant, "countedAt": chrono::Utc::now().to_rfc3339(), "total": total, "schools": schools})))
}

async fn get_onboarding(State(state): State<AppState>, h: HeaderMap, Path(tenant): Path<String>) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    onboarding::get(&state.graph, &tenant).await?.map(Json).ok_or_else(onboarding_not_found)
}

/// The Console reports the first Owner Auth created and invited (ADR 0033 §4).
async fn post_onboarding_owner(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Json<onboarding::OwnerStep>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    let Json(step) = body.map_err(|_| invalid())?;
    let actor = platform_actor(&h)?;
    onboarding::record_owner(&state.graph, &tenant, step.validated().ok_or_else(invalid)?, actor).await?;
    onboarding::get(&state.graph, &tenant).await?.map(Json).ok_or_else(onboarding_not_found)
}

async fn post_status(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Json<StatusInput>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    let Json(input) = body.map_err(|_| invalid())?;
    repository::set_status(&state.graph, &tenant, input.status).await?;
    found(&state, &tenant).await
}

async fn put_school(
    State(state): State<AppState>,
    h: HeaderMap,
    Path((tenant, school)): Path<(String, String)>,
    body: Result<Json<SchoolInput>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    platform(&state.config, &h)?;
    tenant_id(&tenant)?;
    tenant_id(&school)?;
    let Json(input) = body.map_err(|_| invalid())?;
    repository::save_school(&state.graph, &tenant, &school, input.validated().ok_or_else(invalid)?).await?;
    found(&state, &tenant).await
}

pub(crate) async fn staff(state: &AppState, h: &HeaderMap) -> Result<crate::handlers::auth_helper::AdminActor, Failure> {
    crate::handlers::auth_helper::require_staff(state, h)
        .await
        .map_err(|(status, _)| refuse(status, if status == StatusCode::UNAUTHORIZED { "UNAUTHORIZED" } else { "DEPENDENCY_UNAVAILABLE" }, json!({})))
}

/// The tenant's own profile and brand, for its tenant-wide Owner (ADR 0029 Decision 6; Admin screen in T6).
async fn get_profile(State(state): State<AppState>, h: HeaderMap, Path(tenant): Path<String>) -> Result<Json<Value>, Failure> {
    let actor = staff(&state, &h).await?;
    tenant_id(&tenant)?;
    owner_view(&state, &actor, &tenant).await
}

async fn put_profile(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Json<ProfileInput>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    let actor = staff(&state, &h).await?;
    tenant_id(&tenant)?;
    let Json(input) = body.map_err(|_| invalid())?;
    repository::save_profile(&state.graph, &actor, &tenant, input.validated().ok_or_else(invalid)?).await?;
    owner_view(&state, &actor, &tenant).await
}

async fn owner_view(state: &AppState, actor: &crate::handlers::auth_helper::AdminActor, tenant: &str) -> Result<Json<Value>, Failure> {
    let mut view = repository::owner_profile(&state.graph, actor, tenant).await?.ok_or_else(not_found)?;
    if let Some(excluded) = state.config.domain_demo_staff.as_deref() {
        view["domainManagement"] = repository::domain_requests::view(&state.graph, actor, tenant, excluded).await?;
    }
    Ok(Json(view))
}

async fn change_domain(
    State(state): State<AppState>, h: HeaderMap, Path(tenant): Path<String>,
    body: Result<Json<repository::domain_requests::Command>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    let actor = staff(&state, &h).await?;
    tenant_id(&tenant)?;
    let excluded = state.config.domain_demo_staff.as_ref().ok_or_else(not_found)?;
    let Json(command) = body.map_err(|_| invalid())?;
    repository::domain_requests::apply(&state.graph, &actor, &tenant, excluded, command, dns_proof::verify).await?;
    owner_view(&state, &actor, &tenant).await
}

fn logo_refused(status: StatusCode, code: &str) -> Failure {
    refuse(status, code, json!({}))
}

/// The tenant's Owner uploads a logo (body = the picture, `Content-Type` PNG, WebP or JPEG; SVG answers 415). Answers
/// `{"logoUrl"}` for the Owner to save as `brand.logoUrl`; another tenant's id answers 404 like an unknown one.
async fn upload_logo(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(tenant): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Failure> {
    let actor = staff(&state, &h).await?;
    tenant_id(&tenant)?;
    let kind = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    if !logo::UPLOAD_TYPES.contains(&kind.as_str()) {
        return Err(logo_refused(StatusCode::UNSUPPORTED_MEDIA_TYPE, "LOGO_TYPE_NOT_ALLOWED"));
    }
    let source = body.map_err(|_| logo_refused(StatusCode::PAYLOAD_TOO_LARGE, "LOGO_TOO_LARGE"))?;
    // Owner first, so nobody else can write to the store or learn anything about the tenant.
    repository::owner_profile(&state.graph, &actor, &tenant).await?.ok_or_else(not_found)?;
    let store = crate::school_articles::cover::store(&state.config);
    let (Some(store), Some(origin)) = (store, state.config.tenant_logo_public_origin.as_deref()) else {
        return Err(logo_refused(StatusCode::SERVICE_UNAVAILABLE, "LOGO_STORAGE_UNAVAILABLE"));
    };
    let stored = tokio::task::spawn_blocking(move || logo::normalize(&source))
        .await
        .map_err(|_| logo_refused(StatusCode::SERVICE_UNAVAILABLE, "LOGO_STORAGE_UNAVAILABLE"))?
        .ok_or_else(|| logo_refused(StatusCode::BAD_REQUEST, "INVALID_LOGO"))?;
    let id = logo::new_id();
    store
        .put_as(&logo::object_key(&tenant, &id), stored, "image/png")
        .await
        .map_err(|_| logo_refused(StatusCode::SERVICE_UNAVAILABLE, "LOGO_STORAGE_UNAVAILABLE"))?;
    repository::record_logo(&state.graph, &actor, &tenant, &id).await?;
    tracing::info!(tenant = %tenant, staff = %actor.staff, logo = %id, "tenant logo uploaded");
    Ok(Json(json!({"logoUrl": logo::public_url(origin, &tenant, &id)})))
}

/// A stored logo, public (it appears on sign-in pages and in emails). Each upload has its own id, so it never changes.
async fn get_logo(State(state): State<AppState>, Path((tenant, file)): Path<(String, String)>) -> Result<Response, Failure> {
    let missing = || logo_refused(StatusCode::NOT_FOUND, "LOGO_NOT_FOUND");
    let id = logo::id_of(&file).filter(|_| registry_id(&tenant)).ok_or_else(missing)?;
    let store = crate::school_articles::cover::store(&state.config)
        .ok_or_else(|| logo_refused(StatusCode::SERVICE_UNAVAILABLE, "LOGO_STORAGE_UNAVAILABLE"))?;
    let bytes = store.get_bounded(&logo::object_key(&tenant, id), logo::STORED_MAX_BYTES).await.map_err(|_| missing())?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable")),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        bytes,
    )
        .into_response())
}

/// The read-aloud voices a school may pick (static and public, like the logos: no tenant data).
async fn get_read_aloud_voices() -> Json<Value> {
    Json(read_aloud_voices::catalogue())
}

pub fn router() -> Router<AppState> {
    let logos = Router::new()
        .route("/api/v1/sis-service/admin/tenants/:tenant_id/profile/logo", post(upload_logo))
        .layer(axum::extract::DefaultBodyLimit::max(logo::UPLOAD_MAX_BYTES));
    Router::new()
        .route("/api/v1/sis-service/tenant-logos/:tenant_id/:file", get(get_logo))
        .route("/api/v1/sis-service/read-aloud-voices", get(get_read_aloud_voices))
        .route("/api/v1/sis-service/platform/tenants", get(list_tenants))
        .route("/api/v1/sis-service/platform/tenants/:tenant_id", put(put_tenant))
        .route("/api/v1/sis-service/platform/tenants/:tenant_id/status", post(post_status))
        .route("/api/v1/sis-service/platform/tenants/:tenant_id/student-count", get(get_student_count))
        .route("/api/v1/sis-service/platform/tenants/:tenant_id/schools/:school_id", put(put_school))
        .route("/api/v1/sis-service/platform/tenant-onboardings/:tenant_id", put(put_onboarding).get(get_onboarding))
        .route("/api/v1/sis-service/platform/tenant-onboardings/:tenant_id/owner", post(post_onboarding_owner))
        .route("/api/v1/sis-service/internal/tenants", get(get_by_lookup))
        .route("/api/v1/sis-service/internal/tenants/web-hosts", get(get_web_hosts))
        .route("/api/v1/sis-service/internal/tenants/:tenant_id", get(get_tenant))
        .route("/api/v1/sis-service/admin/tenants/:tenant_id/staff-domains", post(change_domain))
        .route("/api/v1/sis-service/admin/tenants/:tenant_id/profile", get(get_profile).put(put_profile))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .merge(logos)
}

#[cfg(test)]
mod database_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> AppConfig {
        AppConfig {
            tenant_registry_admin_token: Some("a".repeat(32)),
            tenant_registry_read_token: Some("r".repeat(32)),
            ..Default::default()
        }
    }
    fn with(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-internal-token", token.parse().unwrap());
        h
    }

    #[test]
    fn writes_need_the_platform_token_and_reads_take_either() {
        let c = config();
        assert!(platform(&c, &with(&"a".repeat(32))).is_ok());
        assert_eq!(platform(&c, &with(&"r".repeat(32))).unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(platform(&c, &HeaderMap::new()).unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert!(reader(&c, &with(&"r".repeat(32))).is_ok());
        assert!(reader(&c, &with(&"a".repeat(32))).is_ok());
        assert_eq!(reader(&c, &with("wrong")).unwrap_err().0, StatusCode::UNAUTHORIZED);
        // Unconfigured tokens refuse everyone.
        let none = AppConfig::default();
        assert_eq!(platform(&none, &with(&"a".repeat(32))).unwrap_err().0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reader(&none, &with(&"r".repeat(32))).unwrap_err().0, StatusCode::SERVICE_UNAVAILABLE);
        let read_only = AppConfig { tenant_registry_admin_token: None, ..config() };
        assert_eq!(reader(&read_only, &with("wrong")).unwrap_err().0, StatusCode::UNAUTHORIZED);
    }
}
