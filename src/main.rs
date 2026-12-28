// sis-service
//
// Owns the Student Information System side of the Digital School
// domain — post-enrolment concerns: Sections, Enrolments, Attendance,
// Grades. Sibling service to admission-services, which owns the
// admissions-funnel side (Lead, Application, ApplicantStudent, Test,
// Offer).
//
// Neo4j is shared between the two services; label ownership is
// documented in CLAUDE.md:
//
//   admission-services owns: Lead, Application, :Student
//                            (ApplicantStudent), TestSchedule,
//                            TestSession, TestResult, DocumentRequest,
//                            DocumentArtifact, DocumentReview, Offer,
//                            OfferAcceptance, AdmissionDecision.
//
//   sis-services owns:       Section, AttendanceRecord, GradeEntry,
//                            permanent EnrolledStudent creation through
//                            explicit paid-offer handover, its receipt/audit,
//                            and the :ENROLLED_IN placement. The existing
//                            handed_to_sis applicant stage mirrors that
//                            committed handover; legacy enrollment records
//                            remain unchanged.
//
// auth-services owns the credentials. Parent sessions use JWT_SECRET;
// Admin enrollment/billing use the distinct typed staff downstream key.

use axum::{routing::get, Router};
use serde_json::json;
use std::net::SocketAddr;
use tower_http::trace::TraceLayer;
use tracing::{info, Level};
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

mod academic_nomenclature;
mod academic_staffing;
mod academic_teachers;
mod authorization;
mod config;
mod billing_owner;
mod bulk_import;
mod enrollment_handover;
mod enrolment_history;
mod database;
mod handlers;
mod learning_access;
mod school_portal;
mod education_calendar;
mod school_articles;
mod school_broadcasts;
mod student_push;
mod tenant_registry;
mod tenancy;
mod school_rooms;
mod student_biodata;
mod extra_curricular;
mod models;
mod repositories;
mod routes;
mod utils;

use config::config::AppConfig;
use database::neo4j::init_neo4j;
use routes::sis_routes::sis_router;

#[derive(OpenApi)]
#[openapi(
    paths(health_check),
    components(schemas(utils::response::ApiResponse<String>))
)]
pub struct ApiDoc;

#[utoipa::path(
    get,
    path = "/api/v1/sis-service/health",
    responses((status = 200, description = "Service is healthy"))
)]
async fn health_check() -> impl axum::response::IntoResponse {
    axum::response::Json(json!({ "status": "ok", "service": "sis-service" }))
}

#[derive(Clone)]
pub struct AppState {
    pub graph: neo4rs::Graph,
    pub config: AppConfig,
    pub http_client: reqwest::Client,
}

fn load_env() {
    // Identical .env loading pattern to admission-services so ops
    // procedures port over. APP_ENV=production reads .env.production;
    // unset falls back to .env.local then plain .env.
    match std::env::var("APP_ENV") {
        Ok(env) if !env.trim().is_empty() => {
            let file = format!(".env.{}", env);
            dotenv::from_filename(file).ok();
        }
        _ => {
            dotenv::from_filename(".env.local").ok();
        }
    }
    dotenv::dotenv().ok();
}

#[tokio::main]
async fn main() {
    load_env();
    tracing_subscriber::registry()
        .with(fmt::layer())
        .with(EnvFilter::from_default_env().add_directive(Level::INFO.into()))
        .init();

    let cfg = AppConfig::from_env().expect("failed to load config");
    let graph: neo4rs::Graph = init_neo4j(&cfg)
        .await
        .expect("failed to connect to neo4j");
    if std::env::args().nth(1).as_deref()==Some("migrate-learning-access") {
        learning_access::migrate(&graph).await.expect("failed to initialize governed learning access schema");
        return;
    }
    // Nomenclature slice 5: codes beside the stored grade and academic year. A dry run unless `--apply`; the
    // report is one JSON line on stdout (docs/ACADEMIC_NOMENCLATURE.md).
    if std::env::args().nth(1).as_deref() == Some("normalise-nomenclature") {
        let apply = std::env::args().nth(2).as_deref() == Some("--apply");
        let report = academic_nomenclature::normalise::run(&graph, apply)
            .await
            .expect("nomenclature normalisation failed");
        println!("{}", serde_json::to_string(&report).expect("report"));
        return;
    }
    // Learning ADR 0017 slice 5: the years SIS already knows, recorded once. A dry run unless `--apply`; the report is
    // one JSON line on stdout (docs/LEARNING_STUDENT_HISTORY.md).
    if std::env::args().nth(1).as_deref() == Some("backfill-enrolment-history") {
        enrolment_history::init(&graph)
            .await
            .expect("failed to initialize enrolment history constraints");
        let apply = std::env::args().nth(2).as_deref() == Some("--apply");
        let report = enrolment_history::backfill::run(&graph, apply)
            .await
            .expect("enrolment history backfill failed");
        println!("{}", serde_json::to_string(&report).expect("report"));
        return;
    }
    // Tahfiz clips kept as WebM or Ogg, which iOS cannot play, are stored again as AAC. A dry run (count only) unless
    // `--apply`; the report is one JSON line on stdout (docs/RECITATION_SUBMISSIONS.md).
    if std::env::args().nth(1).as_deref() == Some("transcode-recitations") {
        let apply = std::env::args().nth(2).as_deref() == Some("--apply");
        let store = school_articles::cover::store(&cfg).expect("the object store is not configured");
        let report = extra_curricular::recitation::repository::backfill(&graph, store, apply)
            .await
            .expect("recitation transcode backfill failed");
        println!("{}", serde_json::to_string(&report).expect("report"));
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--migrate-enrollment-handover") {
        enrollment_handover::migrate(&graph)
            .await
            .expect("failed to initialize enrollment handover schema");
        return;
    }

    // Index setup for labels owned by this service.
    // Lead/Student indexes are owned by admission-services; don't
    // double-declare them here or we'll get constraint conflicts.
    tenant_registry::init(&graph).await.expect("failed to initialize the tenant registry");
    repositories::sis_repository::init_section_indexes(&graph)
        .await
        .expect("failed to initialize section indexes");
    school_portal::repository::init(&graph)
        .await
        .expect("failed to initialize school portal indexes");

    education_calendar::repository::init(&graph).await.expect("failed to initialize education calendar indexes");
    school_rooms::init(&graph).await.expect("failed to initialize school room indexes");
    academic_staffing::init(&graph).await.expect("failed to initialize subject plan and teaching assignment constraints");
    authorization::init(&graph).await.expect("failed to initialize the authorization catalogue and constraints");
    academic_nomenclature::init(&graph).await.expect("failed to initialize school nomenclature constraints");
    enrolment_history::init(&graph).await.expect("failed to initialize enrolment history constraints");
    student_biodata::init(&graph).await.expect("failed to initialize student biodata constraints");
    bulk_import::init(&graph).await.expect("failed to initialize the bulk import constraint");
    school_articles::repository::init(&graph).await.expect("failed to initialize school article indexes");
    school_broadcasts::repository::init(&graph).await.expect("failed to initialize the school broadcast constraint");
    student_push::repository::init(&graph).await.expect("failed to initialize the student push constraint");
    extra_curricular::repository::init(&graph).await.expect("extracurricular schema initialization failed");
    // Children placed before entry and graduation years were stored get them from their section; a failure only
    // leaves those years empty for now.
    match enrollment_handover::school_years::backfill(&graph).await {
        Ok(count) => tracing::info!(count, "enrolled students given entry and graduation years"),
        Err(error) => tracing::warn!(%error, "entry and graduation years were not filled"),
    }

    // Recordings past their retention date are removed on a timer; nothing else in this process schedules work.
    extra_curricular::recitation::start_retention(graph.clone(), &cfg);

    let state = AppState {
        graph,
        config: cfg.clone(),
        http_client: reqwest::Client::new(),
    };
    student_push::corrections::start(state.clone());
    let app = Router::new()
        .route("/api/v1/sis-service/health", get(health_check))
        .merge(sis_router())
        .merge(billing_owner::router())
        .merge(enrollment_handover::router())
        .merge(learning_access::router())
        .merge(school_portal::router())
        .merge(education_calendar::router())
        .merge(school_articles::router())
        .merge(school_broadcasts::router())
        .merge(student_push::router())
        .merge(tenant_registry::router())
        .merge(school_rooms::router())
        .merge(student_biodata::router())
        .merge(bulk_import::router())
        .merge(repositories::sis_repository::transfers::router())
        .merge(academic_teachers::router())
        .merge(academic_staffing::router())
        .merge(academic_nomenclature::router())
        .merge(authorization::router())
        .merge(extra_curricular::router())
        .merge(
            SwaggerUi::new("/api/v1/sis-service/swagger-ui")
                .url("/api/v1/sis-service/api-docs/openapi.json", ApiDoc::openapi()),
        )
        .with_state(state.clone())
        .layer(TraceLayer::new_for_http().make_span_with(|request: &axum::http::Request<axum::body::Body>| tracing::info_span!("sis_request",method=%request.method())));

    let addr: SocketAddr = format!("0.0.0.0:{}", cfg.server_port)
        .parse()
        .expect("invalid server port");
    info!("starting sis-service on {}", addr);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind the server port");
    axum::serve(listener, app).await.expect("server stopped with an error");
}
