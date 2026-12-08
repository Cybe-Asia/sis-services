//! Tenant registry inputs and their checks (ADR 0029 Decision 2). Pure: no graph, no HTTP.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Trial,
    Active,
    Suspended,
    Archived,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Trial => "trial",
            Status::Active => "active",
            Status::Suspended => "suspended",
            Status::Archived => "archived",
        }
    }
    pub fn parse(value: &str) -> Option<Status> {
        serde_json::from_value(serde_json::Value::String(value.into())).ok()
    }
    /// trial→active, active↔suspended, suspended→archived, trial→archived. Archived is final.
    pub fn can_move_to(self, to: Status) -> bool {
        use Status::*;
        matches!(
            (self, to),
            (Trial, Active) | (Active, Suspended) | (Suspended, Active) | (Suspended, Archived) | (Trial, Archived)
        )
    }
}

/// Module keys a tenant's `entitlements` may name (ADR 0029 Decision 9, `docs/TENANT_REGISTRY.md`). An empty list means
/// every module; a non-empty list enables only the listed ones, so an unknown key is refused rather than stored.
pub const MODULES: [&str; 8] = [
    "admissions",
    "school_billing",
    "shop",
    "messaging",
    "learning",
    "live_class",
    "ai_assistant",
    "student_check_in",
];

/// Tenant and school ids: upper-case letters, digits and hyphens, as `TENANT-001` and `SCH-IISS`.
pub fn registry_id(value: &str) -> bool {
    (3..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_uppercase()
        && value.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        && !value.ends_with('-')
}

/// A DNS host name without scheme, port or trailing dot, at least two labels. Lower-cased first.
pub fn host(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let labels: Vec<&str> = value.split('.').collect();
    let label_ok = |l: &&str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let tld_ok = labels.last().is_some_and(|t| t.bytes().any(|b| b.is_ascii_lowercase()));
    (value.len() <= 253 && labels.len() >= 2 && labels.iter().all(label_ok) && tld_ok).then_some(value)
}

fn text(value: &str, max: usize) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}
fn key(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_lowercase()
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
}
fn colour(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}
/// An `https://` URL or a path served by the web apps themselves (`/brand/…`).
fn logo(value: &str) -> bool {
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix('/').filter(|r| !r.starts_with('/')));
    value.len() <= 2048 && rest.is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_graphic()))
}

#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Brand {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub logo_url: Option<String>,
    #[serde(default)]
    pub primary_color: Option<String>,
    #[serde(default)]
    pub secondary_color: Option<String>,
    #[serde(default)]
    pub accent_color: Option<String>,
    /// Short name in email subjects and signatures (`IIEC`), 1–32 characters.
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub letterhead: Letterhead,
    /// Email ink and button colour; absent means consumers keep their own default.
    #[serde(default, rename = "emailColour")]
    pub email_colour: Option<String>,
    /// Payer contact printed on invoices and receipts and named in school emails.
    #[serde(default)]
    pub contact: Contact,
}

/// Every field optional: phone and email each 1–120 characters, up to 2 address lines of 1–120 characters.
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contact {
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub address_lines: Vec<String>,
}

/// A plain address (`name@domain`): it also becomes a `mailto:` link, where `?` or `&` would add headers.
fn email(value: &str) -> bool {
    let mut parts = value.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"@._%+-".contains(&b))
}

/// Text lines of the printed letterhead (offer letter PDF), top to bottom: up to 5 lines of 1–120 characters.
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Letterhead {
    #[serde(default)]
    pub lines: Vec<String>,
}

/// `PUT /platform/tenants/:id`: `expectedVersion` 0 creates the tenant, otherwise it must match.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TenantInput {
    pub expected_version: i64,
    pub name: String,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub entitlements: Vec<String>,
    #[serde(default)]
    pub brand: Brand,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Google Workspace domains of the tenant's staff emails, 1–10; Auth finds the tenant of a staff sign-in by them.
    pub staff_email_domains: Vec<String>,
    /// How staff sign in (ADR 0031). Absent keeps the stored setting, so an older Console cannot clear it.
    #[serde(default)]
    pub staff_sign_in: Option<StaffSignIn>,
    /// The tenant's Parent and Learning host pairs on the shared web pod (ADR 0030 Decision 5). Absent keeps the
    /// stored pairs, so an older Console cannot clear them.
    #[serde(default)]
    pub web_hosts: Option<Vec<WebHostPair>>,
    /// The UI language web apps show a user with no saved choice: `en` or `id`. Absent keeps the stored value;
    /// `null` clears it, so each app falls back to its own default (IIEC today).
    #[serde(default, deserialize_with = "present")]
    pub default_locale: Option<Option<String>>,
    /// The read-aloud voice per language (`read_aloud_voices` keys). Absent keeps the stored picks; `null` or an
    /// object replaces both (a language left out or null = learning-api's own voice).
    #[serde(default, deserialize_with = "present")]
    pub read_aloud_voices: Option<Option<ReadAloudVoices>>,
    /// Paint the brand colours into the Student, Teacher and Parent apps (batch 6). Platform-only: the Owner's
    /// profile PUT replaces `brand` and must not reset it. Absent keeps the stored value; never set = false, so
    /// TENANT-001 keeps the product look its apps have today.
    #[serde(default)]
    pub apply_brand_to_apps: Option<bool>,
    /// The guide character on the Student sign-in page. Absent keeps the stored one; `null` clears it, so the web
    /// shows the product's neutral guide (IIEC keeps its built-in Nadia either way).
    #[serde(default, deserialize_with = "present")]
    pub student_guide: Option<Option<StudentGuide>>,
    /// The tenant's region key (`region::REGIONS`): time zone, currency, country. Absent keeps it; `null` clears it
    /// back to Indonesia.
    #[serde(default, deserialize_with = "present")]
    pub region: Option<Option<String>>,
    /// The tenant's own Terms of Service and privacy notice for Parent sign-in. Absent keeps them; `null` clears
    /// them (the product's own wording again). Outside `brand`, so an Owner's profile save cannot clear them.
    #[serde(default, deserialize_with = "present")]
    pub legal_links: Option<Option<LegalLinks>>,
}

/// Two https addresses; either may be left out.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegalLinks {
    #[serde(default)]
    pub terms_url: Option<String>,
    #[serde(default)]
    pub privacy_url: Option<String>,
}

impl LegalLinks {
    fn validated(self) -> Option<LegalLinks> {
        let https = |v: Option<String>| match v.map(|u| u.trim().to_owned()).filter(|u| !u.is_empty()) {
            Some(u) => (u.len() <= 2048 && u.starts_with("https://") && logo(&u)).then_some(Some(u)),
            None => Some(None),
        };
        Some(LegalLinks { terms_url: https(self.terms_url)?, privacy_url: https(self.privacy_url)? })
    }
}

/// `readAloudVoices`: a key of `read_aloud_voices::VOICES` per language, or null for the platform voice.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ReadAloudVoices {
    pub en: Option<String>,
    pub id: Option<String>,
}

impl ReadAloudVoices {
    /// `null` means no picks; every pick must be a listed voice of its own language.
    fn validated(voices: Option<ReadAloudVoices>) -> Option<ReadAloudVoices> {
        let voices = voices.unwrap_or_default();
        let ok = |key: &Option<String>, locale| key.as_deref().is_none_or(|k| super::read_aloud_voices::find(k, locale).is_some());
        (ok(&voices.en, "en") && ok(&voices.id, "id")).then_some(voices)
    }
}

/// A picture (same-origin path or https URL, as a logo) and its alt text.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StudentGuide {
    pub url: String,
    pub alt: String,
}

impl StudentGuide {
    fn validated(self) -> Option<StudentGuide> {
        let url = self.url.trim().to_owned();
        logo(&url).then_some(())?;
        Some(StudentGuide { url, alt: text(&self.alt, 200)? })
    }
}

pub const LOCALES: [&str; 2] = ["en", "id"];

/// Tells a field sent as `null` (`Some(None)`) from one left out (`None`, via `#[serde(default)]`).
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A Parent host and the Learning host it pairs with; both must be in the tenant's `hosts`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WebHostPair {
    pub parent: String,
    pub learning: String,
}

pub const MAX_WEB_HOST_PAIRS: usize = 8;

/// Lower-cased pairs; `None` when a host is invalid, not in `hosts`, paired with itself or used twice.
fn web_host_pairs(pairs: Vec<WebHostPair>, hosts: &[String]) -> Option<Vec<WebHostPair>> {
    if pairs.len() > MAX_WEB_HOST_PAIRS {
        return None;
    }
    let mut seen = BTreeSet::new();
    pairs
        .into_iter()
        .map(|pair| {
            let (parent, learning) = (host(&pair.parent)?, host(&pair.learning)?);
            let listed = hosts.contains(&parent) && hosts.contains(&learning);
            (listed && seen.insert(parent.clone()) && seen.insert(learning.clone())).then_some(WebHostPair { parent, learning })
        })
        .collect()
}

/// ADR 0031 §2: the staff sign-in methods of a tenant and whether Google counts as MFA. Platform-only write.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StaffSignIn {
    /// A non-empty subset of `google`, `password`.
    pub methods: Vec<String>,
    /// True only after the tenant's Workspace admin enforces 2-step verification.
    pub google_satisfies_mfa: bool,
    /// ISO date (`2027-01-31`); only relaxes enrolment after a Google sign-in until then.
    #[serde(default)]
    pub mfa_grace_until: Option<String>,
}

pub const SIGN_IN_METHODS: [&str; 2] = ["google", "password"];

impl StaffSignIn {
    /// What a tenant without a stored setting gets: the first tenant keeps Google (today), others password + MFA.
    pub fn default_for(tenant: &str) -> StaffSignIn {
        if tenant == "TENANT-001" {
            StaffSignIn { methods: vec!["google".into()], google_satisfies_mfa: true, mfa_grace_until: None }
        } else {
            StaffSignIn { methods: vec!["password".into()], google_satisfies_mfa: false, mfa_grace_until: None }
        }
    }

    /// Methods sorted and unique; the grace date a real calendar date.
    pub fn validated(self) -> Option<StaffSignIn> {
        let methods: BTreeSet<String> = self.methods.iter().cloned().collect();
        if methods.is_empty()
            || methods.len() != self.methods.len()
            || !methods.iter().all(|m| SIGN_IN_METHODS.contains(&m.as_str()))
        {
            return None;
        }
        let grace = match self.mfa_grace_until {
            Some(d) => Some(chrono::NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok()?.format("%Y-%m-%d").to_string()),
            None => None,
        };
        Some(StaffSignIn { methods: methods.into_iter().collect(), google_satisfies_mfa: self.google_satisfies_mfa, mfa_grace_until: grace })
    }
}

impl TenantInput {
    /// Trimmed and lower-cased where that is the canonical form; `None` when any field is refused.
    pub fn validated(self) -> Option<TenantInput> {
        let name = text(&self.name, 200)?;
        let plan = match self.plan {
            Some(p) => Some(key(&p).then_some(p)?),
            None => None,
        };
        let unique = |items: &[String]| items.iter().collect::<BTreeSet<_>>().len() == items.len();
        if self.expected_version < 0
            || self.entitlements.len() > 64
            || !self.entitlements.iter().all(|e| MODULES.contains(&e.as_str()))
            || !unique(&self.entitlements)
            || self.hosts.len() > 32
        {
            return None;
        }
        let hosts = self.hosts.iter().map(|h| host(h)).collect::<Option<Vec<_>>>()?;
        // A domain is a DNS name like a host: `host` already refuses wildcards, IPs and a leading `@`.
        let domains = self.staff_email_domains.iter().map(|d| host(d)).collect::<Option<Vec<_>>>()?;
        if !unique(&hosts) || !(1..=10).contains(&domains.len()) || !unique(&domains) {
            return None;
        }
        Some(TenantInput {
            expected_version: self.expected_version,
            name,
            plan,
            entitlements: self.entitlements,
            brand: self.brand.validated()?,
            apply_brand_to_apps: self.apply_brand_to_apps,
            staff_email_domains: domains,
            staff_sign_in: match self.staff_sign_in {
                Some(sign_in) => Some(sign_in.validated()?),
                None => None,
            },
            web_hosts: match self.web_hosts {
                Some(pairs) => Some(web_host_pairs(pairs, &hosts)?),
                None => None,
            },
            default_locale: match self.default_locale {
                Some(Some(l)) => Some(Some(LOCALES.contains(&l.as_str()).then_some(l)?)),
                other => other,
            },
            read_aloud_voices: match self.read_aloud_voices {
                Some(voices) => Some(Some(ReadAloudVoices::validated(voices)?)),
                None => None,
            },
            student_guide: match self.student_guide {
                Some(Some(guide)) => Some(Some(guide.validated()?)),
                other => other,
            },
            region: match self.region {
                Some(Some(r)) => Some(Some(super::region::find(&r)?.key.to_owned())),
                other => other,
            },
            legal_links: match self.legal_links {
                Some(Some(links)) => Some(Some(links.validated()?)),
                other => other,
            },
            hosts,
        })
    }
}

impl Brand {
    pub fn validated(self) -> Option<Brand> {
        let display_name = match self.display_name {
            Some(d) => Some(text(&d, 200)?),
            None => None,
        };
        let short_name = match self.short_name {
            Some(s) => Some(text(&s, 32)?),
            None => None,
        };
        if self.letterhead.lines.len() > 5 {
            return None;
        }
        let lines = self.letterhead.lines.iter().map(|l| text(l, 120)).collect::<Option<Vec<_>>>()?;
        if self.contact.address_lines.len() > 2 {
            return None;
        }
        let contact = Contact {
            phone: match &self.contact.phone {
                Some(p) => Some(text(p, 120)?),
                None => None,
            },
            email: match &self.contact.email {
                Some(e) => Some(text(e, 120).filter(|e| email(e))?),
                None => None,
            },
            address_lines: self.contact.address_lines.iter().map(|l| text(l, 120)).collect::<Option<Vec<_>>>()?,
        };
        let colours_ok = [&self.primary_color, &self.secondary_color, &self.accent_color, &self.email_colour]
            .iter()
            .all(|c| c.as_deref().is_none_or(colour));
        (colours_ok && self.logo_url.as_deref().is_none_or(logo)).then_some(Brand {
            display_name,
            short_name,
            letterhead: Letterhead { lines },
            contact,
            ..self
        })
    }
}

/// `PUT /admin/tenants/:id/profile`: what a tenant's own Owner may change. Status, plan, entitlements, hosts
/// and staff email domains (they decide who can sign in) stay platform-only, so naming them is refused as an unknown field.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileInput {
    pub expected_version: i64,
    pub name: String,
    #[serde(default)]
    pub brand: Brand,
    /// The read-aloud voices, as on the platform API: the school picks how its lessons sound.
    #[serde(default, deserialize_with = "present")]
    pub read_aloud_voices: Option<Option<ReadAloudVoices>>,
}

impl ProfileInput {
    pub fn validated(self) -> Option<ProfileInput> {
        (self.expected_version > 0).then_some(())?;
        Some(ProfileInput {
            expected_version: self.expected_version,
            name: text(&self.name, 200)?,
            brand: self.brand.validated()?,
            read_aloud_voices: match self.read_aloud_voices {
                Some(voices) => Some(Some(ReadAloudVoices::validated(voices)?)),
                None => None,
            },
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusInput {
    pub status: Status,
}

/// `PUT /platform/tenants/:id/schools/:school`: creates the school or updates its fields. Ids never change.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SchoolInput {
    pub name: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub grade_from: Option<i64>,
    #[serde(default)]
    pub grade_to: Option<i64>,
    /// The school's own IANA zone when it differs from its tenant's region; left out = the tenant's zone.
    #[serde(default)]
    pub time_zone: Option<String>,
}

impl SchoolInput {
    pub fn validated(self) -> Option<SchoolInput> {
        let name = text(&self.name, 200)?;
        let code_ok = self.code.as_deref().is_none_or(|c| {
            (1..=16).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        });
        // Same bounds as learning-api's LEARNING_SCHOOLS grade range (1–13, from ≤ to); both or neither.
        let grades_ok = match (self.grade_from, self.grade_to) {
            (None, None) => true,
            (Some(from), Some(to)) => (1..=13).contains(&from) && (1..=13).contains(&to) && from <= to,
            _ => false,
        };
        let zone_ok = self.time_zone.as_deref().is_none_or(super::region::time_zone_ok);
        (code_ok && grades_ok && zone_ok).then_some(SchoolInput { name, ..self })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tenant(v: serde_json::Value) -> Option<TenantInput> {
        serde_json::from_value::<TenantInput>(v).ok()?.validated()
    }

    #[test]
    fn transitions_follow_the_adr_and_archived_is_final() {
        use Status::*;
        let all = [Trial, Active, Suspended, Archived];
        let allowed: Vec<_> = all
            .iter()
            .flat_map(|f| all.iter().map(move |t| (*f, *t)))
            .filter(|(f, t)| f.can_move_to(*t))
            .collect();
        assert_eq!(
            allowed,
            vec![(Trial, Active), (Trial, Archived), (Active, Suspended), (Suspended, Active), (Suspended, Archived)]
        );
        assert_eq!(Status::parse("suspended"), Some(Suspended));
        assert_eq!(Status::parse("deleted"), None);
    }

    #[test]
    fn ids_and_hosts_are_checked_at_the_boundary() {
        for ok in ["TENANT-001", "SCH-IISS", "ABC"] {
            assert!(registry_id(ok), "{ok}");
        }
        for bad in ["", "AB", "tenant-001", "TENANT-", "-X1", "TENANT 1", "TENANT_1", &"A".repeat(65)] {
            assert!(!registry_id(bad), "{bad}");
        }
        assert_eq!(host(" Parent.TWSI.school ").as_deref(), Some("parent.twsi.school"));
        for bad in ["localhost", "a..b", "-a.com", "a-.com", "a.com:443", "https://a.com", "a.com.", "10.0.0.1", "a_b.com", "*.a.com"] {
            assert_eq!(host(bad), None, "{bad}");
        }
    }

    #[test]
    fn tenant_input_refuses_bad_fields_and_normalises_hosts() {
        let ok = tenant(json!({"expectedVersion":0,"name":" IIEC ","plan":"standard","entitlements":["learning","shop","student_check_in"],
            "brand":{"displayName":"International Islamic Education Council","logoUrl":"/brand/iiec-logo.png","primaryColor":"#0b6e4f"},
            "hosts":["Parent.twsi.school"],"staffEmailDomains":[" IIEC.school "]}))
        .unwrap();
        assert_eq!(ok.name, "IIEC");
        assert_eq!(ok.hosts, vec!["parent.twsi.school"]);
        assert_eq!(ok.staff_email_domains, vec!["iiec.school"]);
        let ten: Vec<String> = (0..10).map(|i| format!("d{i}.example.id")).collect();
        assert!(tenant(json!({"expectedVersion":0,"name":"X","staffEmailDomains":ten})).is_some());
        for bad in [
            json!([]),
            json!((0..11).map(|i| format!("d{i}.example.id")).collect::<Vec<_>>()),
            json!(["a.example.id","A.example.id"]),
            json!(["*.example.id"]),
            json!(["@example.id"]),
            json!(["10.0.0.1"]),
            json!(["user@example.id"]),
            json!(["localhost"]),
            json!(["https://example.id"]),
        ] {
            assert!(tenant(json!({"expectedVersion":0,"name":"X","staffEmailDomains":bad})).is_none(), "{bad}");
        }
        assert!(tenant(json!({"expectedVersion":0,"name":"X"})).is_none(), "staffEmailDomains is required");
        for bad in [
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":""}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":-1,"name":"X"}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","unknown":1}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","plan":"Gold Plan"}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","entitlements":["shop","shop"]}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","entitlements":["payments"]}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","hosts":["a.com","A.com"]}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","hosts":["not a host"]}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","brand":{"primaryColor":"green"}}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","brand":{"logoUrl":"http://a.com/l.png"}}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","brand":{"logoUrl":"//evil.com/l.png"}}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X","brand":{"logoUrl":"javascript:alert(1)"}}),
            json!({"staffEmailDomains":["x.example.id"],"expectedVersion":0,"name":"X\u{0007}"}),
        ] {
            assert!(tenant(bad.clone()).is_none(), "{bad}");
        }
    }

    #[test]
    fn web_hosts_pair_listed_hosts_once_and_absent_keeps_the_stored_pairs() {
        let base = |pairs: serde_json::Value| {
            tenant(json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"],
                "hosts":["p.twsi.school","l.twsi.school","p2.twsi.school","l2.twsi.school"],"webHosts":pairs}))
        };
        let ok = base(json!([{"parent":" P.twsi.school","learning":"l.twsi.school"}])).unwrap();
        assert_eq!(ok.web_hosts, Some(vec![WebHostPair { parent: "p.twsi.school".into(), learning: "l.twsi.school".into() }]));
        assert_eq!(base(json!([])).unwrap().web_hosts, Some(vec![]));
        assert!(tenant(json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]})).unwrap().web_hosts.is_none());
        for bad in [
            json!([{"parent":"p.twsi.school","learning":"other.twsi.school"}]),
            json!([{"parent":"p.twsi.school","learning":"p.twsi.school"}]),
            json!([{"parent":"p.twsi.school","learning":"l.twsi.school"},{"parent":"p2.twsi.school","learning":"l.twsi.school"}]),
            json!([{"parent":"p.twsi.school","learning":"l.twsi.school","audience":"x"}]),
            json!([{"parent":"not a host","learning":"l.twsi.school"}]),
            json!((0..9).map(|_| json!({"parent":"p.twsi.school","learning":"l.twsi.school"})).collect::<Vec<_>>()),
        ] {
            assert!(base(bad.clone()).is_none(), "{bad}");
        }
    }

    #[test]
    fn staff_sign_in_is_a_known_method_subset_with_a_real_grace_date() {
        let base = |sign_in: serde_json::Value| {
            tenant(json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"],"staffSignIn":sign_in}))
        };
        let ok = base(json!({"methods":["password","google"],"googleSatisfiesMfa":false,"mfaGraceUntil":" 2027-01-31 "})).unwrap();
        assert_eq!(
            ok.staff_sign_in,
            Some(StaffSignIn { methods: vec!["google".into(), "password".into()], google_satisfies_mfa: false, mfa_grace_until: Some("2027-01-31".into()) })
        );
        assert!(base(json!({"methods":["password"],"googleSatisfiesMfa":true})).is_some());
        assert!(tenant(json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]})).unwrap().staff_sign_in.is_none());
        for bad in [
            json!({"methods":[],"googleSatisfiesMfa":false}),
            json!({"methods":["sms"],"googleSatisfiesMfa":false}),
            json!({"methods":["whatsapp","password"],"googleSatisfiesMfa":false}),
            json!({"methods":["password","password"],"googleSatisfiesMfa":false}),
            json!({"methods":["password"]}),
            json!({"methods":["password"],"googleSatisfiesMfa":false,"mfaGraceUntil":"2027-02-30"}),
            json!({"methods":["password"],"googleSatisfiesMfa":false,"mfaGraceUntil":"31/01/2027"}),
            json!({"methods":["password"],"googleSatisfiesMfa":false,"extra":1}),
        ] {
            assert!(base(bad.clone()).is_none(), "{bad}");
        }
        assert_eq!(StaffSignIn::default_for("TENANT-001").methods, vec!["google"]);
        assert!(StaffSignIn::default_for("TENANT-001").google_satisfies_mfa);
        assert_eq!(StaffSignIn::default_for("TENANT-002").methods, vec!["password"]);
        assert!(!StaffSignIn::default_for("TENANT-002").google_satisfies_mfa);
    }

    #[test]
    fn default_locale_is_en_or_id_null_clears_and_absent_keeps() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            tenant(v)
        };
        assert_eq!(base(json!({})).unwrap().default_locale, None, "absent keeps the stored value");
        assert_eq!(base(json!({"defaultLocale":null})).unwrap().default_locale, Some(None), "null clears it");
        assert_eq!(base(json!({"defaultLocale":"en"})).unwrap().default_locale, Some(Some("en".into())));
        assert_eq!(base(json!({"defaultLocale":"id"})).unwrap().default_locale, Some(Some("id".into())));
        for bad in [json!("EN"), json!("fr"), json!(""), json!("en-CA"), json!(1)] {
            assert!(base(json!({"defaultLocale":bad.clone()})).is_none(), "{bad}");
        }
    }

    #[test]
    fn region_is_a_listed_key_null_clears_and_absent_keeps() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            tenant(v)
        };
        assert_eq!(base(json!({})).unwrap().region, None, "absent keeps the stored region");
        assert_eq!(base(json!({"region":null})).unwrap().region, Some(None), "null clears it to Indonesia");
        assert_eq!(base(json!({"region":"CA-ON"})).unwrap().region, Some(Some("CA-ON".into())));
        for bad in [json!("ca-on"), json!("America/Toronto"), json!(""), json!(1)] {
            assert!(base(json!({"region":bad.clone()})).is_none(), "{bad}");
        }
        let profile = |v| serde_json::from_value::<ProfileInput>(v).ok().and_then(ProfileInput::validated);
        assert!(profile(json!({"expectedVersion":3,"name":"X","region":"CA-ON"})).is_none(), "platform-only");
    }

    #[test]
    fn legal_links_are_https_null_clears_and_absent_keeps() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            tenant(v)
        };
        assert_eq!(base(json!({})).unwrap().legal_links, None);
        assert_eq!(base(json!({"legalLinks":null})).unwrap().legal_links, Some(None));
        let ok = base(json!({"legalLinks":{"termsUrl":" https://braemar.example/terms ","privacyUrl":""}})).unwrap();
        assert_eq!(
            ok.legal_links,
            Some(Some(LegalLinks { terms_url: Some("https://braemar.example/terms".into()), privacy_url: None }))
        );
        for bad in [
            json!({"termsUrl":"http://braemar.example/terms"}),
            json!({"termsUrl":"/terms"}),
            json!({"privacyUrl":"javascript:alert(1)"}),
            json!({"termsUrl":"https://braemar.example/t","other":1}),
        ] {
            assert!(base(json!({"legalLinks":bad.clone()})).is_none(), "{bad}");
        }
    }

    #[test]
    fn read_aloud_voices_are_listed_keys_of_their_language_null_clears_and_absent_keeps() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            tenant(v)
        };
        let picks = |en: Option<&str>, id: Option<&str>| Some(Some(ReadAloudVoices { en: en.map(Into::into), id: id.map(Into::into) }));
        assert_eq!(base(json!({})).unwrap().read_aloud_voices, None, "absent keeps the stored picks");
        assert_eq!(base(json!({"readAloudVoices":null})).unwrap().read_aloud_voices, picks(None, None), "null clears both");
        assert_eq!(
            base(json!({"readAloudVoices":{"en":"en-ca-victoria"}})).unwrap().read_aloud_voices,
            picks(Some("en-ca-victoria"), None),
            "a language left out is the platform voice"
        );
        assert_eq!(
            base(json!({"readAloudVoices":{"en":null,"id":"id-honeypie"}})).unwrap().read_aloud_voices,
            picks(None, Some("id-honeypie"))
        );
        for bad in [
            json!({"en":"id-aita"}),
            json!({"id":"en-ca-victoria"}),
            json!({"en":"en-ca-unknown"}),
            json!({"fr":"en-ca-victoria"}),
            json!({"en":"emq3mMl0jOrvzLdzqQkH"}),
            json!("en-ca-victoria"),
        ] {
            assert!(base(json!({"readAloudVoices":bad.clone()})).is_none(), "{bad}");
        }
        let profile = |v| serde_json::from_value::<ProfileInput>(v).ok().and_then(ProfileInput::validated);
        assert_eq!(
            profile(json!({"expectedVersion":3,"name":"X","readAloudVoices":{"en":"en-gb-shelley"}})).unwrap().read_aloud_voices,
            picks(Some("en-gb-shelley"), None),
            "the Owner picks the voices too"
        );
        assert!(profile(json!({"expectedVersion":3,"name":"X","readAloudVoices":{"en":"nope"}})).is_none());
    }

    #[test]
    fn student_guide_is_a_logo_like_url_with_alt_text_null_clears_and_absent_keeps() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({"expectedVersion":0,"name":"X","staffEmailDomains":["x.example.id"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            tenant(v)
        };
        assert_eq!(base(json!({})).unwrap().student_guide, None);
        assert_eq!(base(json!({"studentGuide":null})).unwrap().student_guide, Some(None));
        let ok = base(json!({"studentGuide":{"url":" https://cdn.example.id/guide.png ","alt":" Max, the Braemar guide "}})).unwrap();
        assert_eq!(
            ok.student_guide,
            Some(Some(StudentGuide { url: "https://cdn.example.id/guide.png".into(), alt: "Max, the Braemar guide".into() }))
        );
        assert!(base(json!({"studentGuide":{"url":"/api/v1/sis-service/tenant-logos/a.png","alt":"Guide"}})).is_some());
        for bad in [
            json!({"url":"javascript:alert(1)","alt":"x"}),
            json!({"url":"http://cdn.example.id/g.png","alt":"x"}),
            json!({"url":"//cdn.example.id/g.png","alt":"x"}),
            json!({"url":"https://cdn.example.id/g.png","alt":" "}),
            json!({"url":"https://cdn.example.id/g.png","alt":"x".repeat(201)}),
            json!({"url":"https://cdn.example.id/g.png"}),
            json!({"url":"https://cdn.example.id/g.png","alt":"x","extra":1}),
        ] {
            assert!(base(json!({"studentGuide":bad.clone()})).is_none(), "{bad}");
        }
    }

    #[test]
    fn profile_input_takes_name_and_brand_only() {
        let profile = |v| serde_json::from_value::<ProfileInput>(v).ok().and_then(ProfileInput::validated);
        assert!(profile(json!({"expectedVersion":3,"name":"Yayasan B","brand":{"primaryColor":"#112233"}})).is_some());
        let full = profile(json!({"expectedVersion":3,"name":"Yayasan B","brand":{"shortName":"YB","letterhead":{"lines":["YAYASAN B"]},"emailColour":"#0a0b0c"}})).unwrap();
        assert_eq!((full.brand.short_name.as_deref(), full.brand.letterhead.lines.len()), (Some("YB"), 1));
        for bad in [
            json!({"expectedVersion":3,"name":"X","status":"active"}),
            json!({"expectedVersion":3,"name":"X","plan":"gold"}),
            json!({"expectedVersion":3,"name":"X","entitlements":["shop"]}),
            json!({"expectedVersion":3,"name":"X","hosts":["b.example.id"]}),
            json!({"expectedVersion":3,"name":"X","staffEmailDomains":["b.example.id"]}),
            json!({"expectedVersion":3,"name":"X","staffSignIn":{"methods":["password"],"googleSatisfiesMfa":true}}),
            json!({"expectedVersion":3,"name":"X","defaultLocale":"en"}),
            json!({"expectedVersion":3,"name":"X","studentGuide":null}),
            json!({"expectedVersion":3,"name":"X","legalLinks":null}),
            json!({"expectedVersion":0,"name":"X"}),
            json!({"expectedVersion":3,"name":"X","brand":{"logoUrl":"javascript:alert(1)"}}),
            json!({"expectedVersion":3,"name":"X","brand":{"emailColour":"#fff"}}),
        ] {
            assert!(profile(bad.clone()).is_none(), "{bad}");
        }
    }

    #[test]
    fn brand_contact_is_optional_and_bounded() {
        let brand = |v| serde_json::from_value::<Brand>(v).ok().and_then(Brand::validated);
        assert_eq!(brand(json!({})).unwrap().contact, Contact::default());
        let ok = brand(json!({"contact":{"phone":" +62 21 555 0101 ","email":"keuangan@contoh.example.id",
            "addressLines":["Jl. Contoh No. 1","Bandung 40111"]}})).unwrap();
        assert_eq!(ok.contact.phone.as_deref(), Some("+62 21 555 0101"));
        assert_eq!(ok.contact.address_lines.len(), 2);
        assert!(brand(json!({"contact":{"email":"a.b+c@x.co"}})).is_some());
        for bad in [
            json!({"contact":{"email":"a@b@c.id"}}),
            json!({"contact":{"email":"admisi@contoh.id?bcc=x@evil.test"}}),
            json!({"contact":{"email":"no-at.example.id"}}),
            json!({"contact":{"email":"a@localhost"}}),
            json!({"contact":{"email":"@contoh.id"}}),
            json!({"contact":{"phone":"1".repeat(121)}}),
            json!({"contact":{"phone":" "}}),
            json!({"contact":{"addressLines":["1","2","3"]}}),
            json!({"contact":{"addressLines":["a\nb"]}}),
            json!({"contact":{"fax":"1"}}),
        ] {
            assert!(brand(bad.clone()).is_none(), "{bad}");
        }
    }

    #[test]
    fn brand_short_name_letterhead_and_email_colour_are_bounded() {
        let brand = |v: serde_json::Value| serde_json::from_value::<Brand>(v).ok().and_then(Brand::validated);
        let ok = brand(json!({"shortName":" IIEC ","letterhead":{"lines":["IIEC SCHOOL"," Admissions Office "]},"emailColour":"#16273b"})).unwrap();
        assert_eq!(ok.short_name.as_deref(), Some("IIEC"));
        assert_eq!(ok.letterhead.lines, vec!["IIEC SCHOOL", "Admissions Office"]);
        assert_eq!(ok.email_colour.as_deref(), Some("#16273b"));
        assert_eq!(brand(json!({})).unwrap(), Brand::default(), "all three are optional");
        assert!(brand(json!({"shortName":"A".repeat(32),"letterhead":{"lines":["L".repeat(120),"2","3","4","5"]}})).is_some());
        for bad in [
            json!({"shortName":""}),
            json!({"shortName":"A".repeat(33)}),
            json!({"letterhead":{"lines":["1","2","3","4","5","6"]}}),
            json!({"letterhead":{"lines":["L".repeat(121)]}}),
            json!({"letterhead":{"lines":[" "]}}),
            json!({"letterhead":{"lines":["a\nb"]}}),
            json!({"letterhead":{"lines":[],"align":"left"}}),
            json!({"emailColour":"#16273"}),
            json!({"emailColour":"navy"}),
            json!({"emailColor":"#16273b"}),
        ] {
            assert!(brand(bad.clone()).is_none(), "{bad}");
        }
    }

    #[test]
    fn school_input_needs_both_grades_in_range() {
        let school = |v| serde_json::from_value::<SchoolInput>(v).ok().and_then(SchoolInput::validated);
        assert!(school(json!({"name":"IISS","code":"IISS","gradeFrom":7,"gradeTo":9})).is_some());
        assert!(school(json!({"name":"IISS"})).is_some());
        assert_eq!(school(json!({"name":"Braemar","timeZone":"America/Toronto"})).unwrap().time_zone.as_deref(), Some("America/Toronto"));
        for bad in [
            json!({"name":"IISS","gradeFrom":7}),
            json!({"name":"IISS","gradeFrom":9,"gradeTo":7}),
            json!({"name":"IISS","gradeFrom":0,"gradeTo":14}),
            json!({"name":"IISS","code":"iiss"}),
            json!({"name":" "}),
            json!({"name":"IISS","timeZone":"Europe/London"}),
        ] {
            assert!(school(bad.clone()).is_none(), "{bad}");
        }
    }
}
