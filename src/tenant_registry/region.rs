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
}
