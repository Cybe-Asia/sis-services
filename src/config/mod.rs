pub mod config;

pub(crate) fn kibo_roster() -> (Option<String>, String) {
    (
        std::env::var("KIBO_ROSTER_TOKEN").ok(),
        std::env::var("KIBO_ROSTER_SCOPES").unwrap_or_default(),
    )
}
