//! A tenant's region (batch 7): the time zone, currency and country its apps use for school days, times, money,
//! phone numbers and addresses. Unset is Indonesia, so every tenant from before (IIEC included) reads as before.
//! shortcut: a closed list of presets, not any IANA zone or ISO currency; add a preset when a tenant needs one.

use serde::Serialize;

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Region {
    pub key: &'static str,
    pub time_zone: &'static str,
    pub currency: &'static str,
    pub country: &'static str,
}

pub const REGIONS: &[Region] = &[
    Region { key: "ID", time_zone: "Asia/Jakarta", currency: "IDR", country: "ID" },
    Region { key: "CA-ON", time_zone: "America/Toronto", currency: "CAD", country: "CA" },
];

pub fn find(key: &str) -> Option<&'static Region> {
    REGIONS.iter().find(|r| r.key == key)
}

/// The stored region, or Indonesia when none is stored (or a stored key left the list).
pub fn resolve(key: Option<&str>) -> &'static Region {
    key.and_then(find).unwrap_or(&REGIONS[0])
}

/// A school may run in another zone than its tenant, but only a zone of a listed region.
pub fn time_zone_ok(zone: &str) -> bool {
    REGIONS.iter().any(|r| r.time_zone == zone)
}

/// A school's clock (batch 7): its own zone, else its tenant region's, else Indonesia's (IIEC as before).
pub type Zone = chrono_tz::Tz;
pub const JAKARTA: Zone = chrono_tz::Asia::Jakarta;

/// A preset zone name; anything unknown reads as Jakarta, the zone every school had before regions.
pub fn zone(name: &str) -> Zone {
    name.parse().unwrap_or(JAKARTA)
}

/// The school's local wall clock now.
pub fn local_now(z: Zone) -> chrono::NaiveDateTime {
    chrono::Utc::now().with_timezone(&z).naive_local()
}

/// The local wall clock at an epoch-ms instant.
pub fn local_at(z: Zone, ms: i64) -> chrono::NaiveDateTime {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().with_timezone(&z).naive_local()
}

/// Epoch ms of a local wall time; a time skipped by a daylight-saving jump has none, a repeated one takes the first.
pub fn local_ms(z: Zone, at: chrono::NaiveDateTime) -> Option<i64> {
    use chrono::TimeZone;
    z.from_local_datetime(&at).earliest().map(|t| t.timestamp_millis())
}

/// Epoch ms of local midnight; no preset zone skips midnight, so the UTC reading is only a guard.
pub fn day_start_ms(z: Zone, day: chrono::NaiveDate) -> i64 {
    let midnight = day.and_time(chrono::NaiveTime::MIN);
    local_ms(z, midnight).unwrap_or_else(|| midnight.and_utc().timestamp_millis())
}

/// Whose clock to read.
pub enum ZoneOf<'a> {
    School { tenant: &'a str, school: &'a str },
    /// A class (Section) by id.
    Section(&'a str),
    /// A student's active enrolment.
    Student(&'a str),
}

impl ZoneOf<'_> {
    pub fn query(&self) -> neo4rs::Query {
        const TAIL: &str = " OPTIONAL MATCH (sch:School {school_id:school, tenant_id:tenant}) \
            OPTIONAL MATCH (t:Tenant {tenant_id:tenant}) RETURN sch.time_zone AS own, t.region AS region LIMIT 1";
        match self {
            ZoneOf::School { tenant, school } => neo4rs::query(&format!("WITH $school AS school, $tenant AS tenant{TAIL}"))
                .param("school", *school)
                .param("tenant", *tenant),
            ZoneOf::Section(id) => neo4rs::query(&format!(
                "MATCH (sec:Section {{section_id:$id}}) WITH sec.school_id AS school, sec.tenant_id AS tenant LIMIT 1{TAIL}"
            ))
            .param("id", *id),
            ZoneOf::Student(id) => neo4rs::query(&format!(
                "MATCH (:Student {{studentId:$id}})-[:ENROLLED_AS]->(e:EnrolledStudent {{status:'active'}}) \
                 WITH e.school_id AS school, e.tenant_id AS tenant LIMIT 1{TAIL}"
            ))
            .param("id", *id),
        }
    }
    /// The zone from the query's row; no row (unknown school) reads as Jakarta.
    pub fn from_row(row: Option<neo4rs::Row>) -> Zone {
        let Some(row) = row else { return JAKARTA };
        let own = row.get::<Option<String>>("own").ok().flatten();
        let region = row.get::<Option<String>>("region").ok().flatten();
        zone(own.as_deref().unwrap_or(resolve(region.as_deref()).time_zone))
    }
    pub async fn read(&self, graph: &neo4rs::Graph) -> Result<Zone, neo4rs::Error> {
        let mut rows = graph.execute(self.query()).await?;
        Ok(Self::from_row(rows.next().await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_or_unknown_is_indonesia_and_braemar_is_ontario() {
        assert_eq!(resolve(None).time_zone, "Asia/Jakarta");
        assert_eq!(resolve(Some("XX")).currency, "IDR");
        let on = resolve(Some("CA-ON"));
        assert_eq!((on.time_zone, on.currency, on.country), ("America/Toronto", "CAD", "CA"));
        assert!(time_zone_ok("America/Toronto") && !time_zone_ok("Europe/London"));
    }

    #[test]
    fn local_clock_follows_the_zone_and_daylight_saving() {
        let toronto = zone("America/Toronto");
        let at = |d: &str, t: &str| chrono::NaiveDateTime::parse_from_str(&format!("{d} {t}"), "%Y-%m-%d %H:%M").unwrap();
        // 08:30 in Toronto is 13:30 UTC in winter (EST) and 12:30 UTC in summer (EDT); Jakarta is always UTC+7.
        assert_eq!(local_ms(toronto, at("2026-12-08", "08:30")), Some(1_796_736_600_000));
        assert_eq!(local_ms(toronto, at("2026-07-08", "08:30")), Some(1_783_513_800_000));
        assert_eq!(local_ms(JAKARTA, at("2026-12-08", "08:30")), Some(1_796_693_400_000));
        // 02:30 on the spring-forward night does not exist in Toronto.
        assert_eq!(local_ms(toronto, at("2026-03-08", "02:30")), None);
        assert_eq!(local_at(toronto, 1_796_736_600_000), at("2026-12-08", "08:30"));
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        assert_eq!(day_start_ms(JAKARTA, day), 1_796_662_800_000);
        assert_eq!(zone("Mars/Olympus"), JAKARTA);
    }
}
