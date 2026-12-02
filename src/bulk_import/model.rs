//! What an import file may hold, and the field checks of each row. The field rules are the create paths'
//! own (`CreateSectionInput::valid`, the student biodata rules); this module only maps them to rows.
use crate::repositories::sis_repository::CreateSectionInput;
use crate::school_portal::model::identifier;
use crate::student_biodata::model::{self as biodata, BiodataInput, Change, GuardianInput};
use serde::Serialize;
use std::collections::BTreeMap;

pub const MAX_ROWS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Students,
    Guardians,
    Staff,
    Classes,
}

impl Kind {
    pub fn parse(v: &str) -> Option<Self> {
        Some(match v {
            "students" => Self::Students,
            "guardians" => Self::Guardians,
            "staff" => Self::Staff,
            "classes" => Self::Classes,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Students => "students",
            Self::Guardians => "guardians",
            Self::Staff => "staff",
            Self::Classes => "classes",
        }
    }
    /// (required, optional) header names.
    pub fn columns(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::Classes => (&["schoolId", "name", "yearGroup", "academicYear"], &[]),
            Self::Students => (
                &["schoolId", "classId", "fullName", "dateOfBirth"],
                &["gender", "nisn", "birthPlace"],
            ),
            Self::Guardians => (
                &["fullName", "relationship", "phonePrimary"],
                &["studentId", "studentNisn", "phoneSecondary", "email"],
            ),
            Self::Staff => (&["schoolId", "email", "fullName", "role"], &[]),
        }
    }
}

/// A problem with one row (`line` in the file, header = 1) or with the file (`line` 0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RowError {
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<&'static str>,
    pub code: &'static str,
}
pub fn error(line: usize, column: Option<&'static str>, code: &'static str) -> RowError {
    RowError { line, column, code }
}

/// One data row: trimmed values by header name; blank cells are absent.
#[derive(Clone, Debug)]
pub struct Row {
    pub line: usize,
    values: BTreeMap<&'static str, String>,
}
impl Row {
    pub fn get(&self, column: &str) -> Option<&str> {
        self.values.get(column).map(String::as_str)
    }
    /// A required cell; validation ran first, so a missing one is an empty string.
    pub fn text(&self, column: &str) -> &str {
        self.get(column).unwrap_or("")
    }
}

/// Header and rows; a header with an unknown, repeated or missing column refuses the whole file.
pub fn rows(kind: Kind, records: Vec<(usize, Vec<String>)>) -> Result<Vec<Row>, RowError> {
    let mut records = records.into_iter();
    let (_, header) = records.next().ok_or_else(|| error(0, None, "EMPTY_FILE"))?;
    let (required, optional) = kind.columns();
    let mut names: Vec<&'static str> = Vec::new();
    for raw in &header {
        let name = required
            .iter()
            .chain(optional)
            .find(|c| **c == raw.trim())
            .ok_or_else(|| error(1, None, "UNKNOWN_COLUMN"))?;
        if names.contains(name) {
            return Err(error(1, None, "DUPLICATE_COLUMN"));
        }
        names.push(name);
    }
    if let Some(missing) = required.iter().find(|c| !names.contains(c)) {
        return Err(error(1, Some(missing), "MISSING_COLUMN"));
    }
    let rows: Vec<Row> = records
        .map(|(line, cells)| Row {
            line,
            values: if cells.len() == names.len() {
                names.iter().zip(cells).filter(|(_, v)| !v.trim().is_empty()).map(|(n, v)| (*n, v.trim().to_owned())).collect()
            } else {
                // Marks the row; `check` reports it.
                BTreeMap::from([("", String::new())])
            },
        })
        .collect();
    if rows.is_empty() {
        return Err(error(0, None, "EMPTY_FILE"));
    }
    if rows.len() > MAX_ROWS {
        return Err(error(0, None, "TOO_MANY_ROWS"));
    }
    Ok(rows)
}

fn date(v: &str) -> bool {
    chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok_and(|d| d < chrono::Utc::now().date_naive() && d.to_string() == v)
}
fn name(v: &str) -> bool {
    (1..=256).contains(&v.chars().count()) && !v.chars().any(char::is_control)
}

pub fn section(row: &Row, tenant: &str) -> CreateSectionInput {
    CreateSectionInput {
        school_id: row.text("schoolId").into(),
        name: row.text("name").into(),
        year_group: row.text("yearGroup").into(),
        academic_year: row.text("academicYear").into(),
        tenant_id: Some(tenant.into()),
    }
}

/// The biodata change one row stands for: the record's own validation (`Change::clean`) decides.
pub fn biodata_change(row: &Row, guardians: Vec<GuardianInput>) -> Change {
    Change {
        tenant_id: "import".into(),
        school_id: "import".into(),
        student_id: "import".into(),
        expected_version: 0,
        biodata: BiodataInput {
            nisn: row.get("nisn").map(str::to_owned),
            birth_place: row.get("birthPlace").map(str::to_owned),
            gender: row.get("gender").map(str::to_owned),
            emergency_contact: None,
        },
        admissions_guardian_relationship: None,
        guardians,
    }
}
pub fn guardian(row: &Row) -> GuardianInput {
    GuardianInput {
        id: None,
        full_name: row.text("fullName").into(),
        relationship: row.text("relationship").into(),
        phone_primary: row.text("phonePrimary").into(),
        phone_secondary: row.get("phoneSecondary").map(str::to_owned),
        email: row.get("email").map(str::to_owned),
    }
}

pub const STAFF_ROLES: [&str; 3] = ["teacher", "school_admin", "staff"];

/// Field checks of one row, without the graph. Each failed column is reported once.
pub fn check(kind: Kind, row: &Row, tenant: &str) -> Vec<RowError> {
    let mut out = Vec::new();
    if row.get("").is_some() {
        return vec![error(row.line, None, "COLUMN_COUNT")];
    }
    let (required, _) = kind.columns();
    for column in required {
        if row.get(column).is_none() {
            out.push(error(row.line, Some(column), "REQUIRED"));
        }
    }
    let bad = |column: &'static str, ok: bool| (row.get(column).is_some() && !ok).then(|| error(row.line, Some(column), "INVALID_VALUE"));
    let id = |c: &str| row.get(c).is_none_or(identifier);
    match kind {
        Kind::Classes => {
            out.extend(bad("schoolId", id("schoolId")));
            if out.is_empty() && !section(row, tenant).valid() {
                out.push(error(row.line, None, "INVALID_VALUE"));
            }
        }
        Kind::Students => {
            out.extend(bad("schoolId", id("schoolId")));
            out.extend(bad("classId", id("classId")));
            out.extend(bad("fullName", name(row.text("fullName"))));
            out.extend(bad("dateOfBirth", date(row.text("dateOfBirth"))));
            out.extend(bad("nisn", row.get("nisn").is_none_or(biodata::nisn)));
            out.extend(bad("gender", row.get("gender").is_none_or(|g| biodata::GENDERS.contains(&g))));
            if out.is_empty() && biodata_change(row, vec![]).clean().is_none() {
                out.push(error(row.line, Some("birthPlace"), "INVALID_VALUE"));
            }
        }
        Kind::Guardians => {
            if row.get("studentId").is_some() == row.get("studentNisn").is_some() {
                out.push(error(row.line, Some("studentId"), "ONE_STUDENT_REFERENCE"));
            }
            out.extend(bad("studentId", id("studentId")));
            out.extend(bad("studentNisn", row.get("studentNisn").is_none_or(biodata::nisn)));
            out.extend(bad("fullName", name(row.text("fullName"))));
            out.extend(bad("relationship", biodata::RELATIONSHIPS.contains(&row.text("relationship"))));
            out.extend(bad("phonePrimary", biodata::phone(row.text("phonePrimary"))));
            out.extend(bad("phoneSecondary", row.get("phoneSecondary").is_none_or(biodata::phone)));
            out.extend(bad("email", row.get("email").is_none_or(biodata::email)));
            if out.is_empty() && biodata_change(row, vec![guardian(row)]).clean().is_none() {
                // The remaining rule: the second phone differs from the first.
                out.push(error(row.line, Some("phoneSecondary"), "SAME_AS_PRIMARY"));
            }
        }
        Kind::Staff => {
            out.extend(bad("schoolId", id("schoolId")));
            out.extend(bad("email", biodata::email(row.text("email"))));
            out.extend(bad("fullName", name(row.text("fullName"))));
            out.extend(bad("role", STAFF_ROLES.contains(&row.text("role"))));
        }
    }
    out
}

#[cfg(test)]
mod tests;
