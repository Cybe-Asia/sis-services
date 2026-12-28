use super::*;
use crate::bulk_import::csv::parse;

fn file(kind: Kind, text: &str) -> Result<Vec<Row>, RowError> {
    rows(kind, parse(text).unwrap())
}
fn codes(kind: Kind, text: &str) -> Vec<(usize, Option<&'static str>, &'static str)> {
    file(kind, text)
        .unwrap()
        .iter()
        .flat_map(|r| check(kind, r, "TENANT-002"))
        .map(|e| (e.line, e.column, e.code))
        .collect()
}

#[test]
fn identical_students_without_a_nisn_need_review() {
    let rows = file(Kind::Students, "schoolId,classId,fullName,dateOfBirth\nA,X,Siti,2014-01-01\nA,Y,SITI,2014-01-01\nA,X,Siti,2014-02-01").unwrap();
    let mut seen = crate::bulk_import::SeenRows::default();
    assert!(!seen.duplicate(Kind::Students, &rows[0]));
    assert!(seen.duplicate(Kind::Students, &rows[1]));
    assert!(!seen.duplicate(Kind::Students, &rows[2]));
    let numbered = file(Kind::Students, "schoolId,classId,fullName,dateOfBirth,nisn\nA,X,Siti,2014-01-01,0012345678\nA,X,Siti,2014-01-01,0098765432").unwrap();
    assert!(seen.duplicate(Kind::Students, &numbered[0]));
    let mut reversed = crate::bulk_import::SeenRows::default();
    assert!(!reversed.duplicate(Kind::Students, &numbered[0]));
    assert!(!reversed.duplicate(Kind::Students, &numbered[1]));
    assert!(reversed.duplicate(Kind::Students, &rows[0]));
}

#[test]
fn student_name_spacing_is_normalized_without_accepting_embedded_controls() {
    let text = "schoolId,classId,fullName,dateOfBirth\nA,X,Siti  Aminah,2014-01-01\nA,Y,SITI AMINAH,2014-01-01";
    let rows = file(Kind::Students, text).unwrap();
    let mut seen = crate::bulk_import::SeenRows::default();
    assert!(!seen.duplicate(Kind::Students, &rows[0]));
    assert!(seen.duplicate(Kind::Students, &rows[1]));
    let invalid = text.replace("Siti  Aminah", "\"Siti\nAminah\"");
    assert!(codes(Kind::Students, &invalid).iter().any(|(_, field, _)| *field == Some("fullName")));
}

#[test]
fn headers_are_exact_and_complete() {
    assert_eq!(file(Kind::Classes, "").unwrap_err().code, "EMPTY_FILE");
    assert_eq!(file(Kind::Classes, "schoolId,name,yearGroup,academicYear\n").unwrap_err().code, "EMPTY_FILE");
    assert_eq!(file(Kind::Classes, "schoolId,name,yearGroup\nS,7A,Grade 7").unwrap_err(), error(1, Some("academicYear"), "MISSING_COLUMN"));
    assert_eq!(file(Kind::Classes, "schoolId,name,yearGroup,academicYear,tenantId\nS,a,b,c,T").unwrap_err().code, "UNKNOWN_COLUMN");
    assert_eq!(file(Kind::Classes, "schoolId,schoolId,name,yearGroup,academicYear\n").unwrap_err().code, "DUPLICATE_COLUMN");
    let many = format!("schoolId,name,yearGroup,academicYear\n{}", "S,7A,Grade 7,2026/2027\n".repeat(MAX_ROWS + 1));
    assert_eq!(file(Kind::Classes, &many).unwrap_err().code, "TOO_MANY_ROWS");
    // Column order is free; blank optional cells are absent.
    let rows = file(Kind::Students, "fullName,schoolId,classId,dateOfBirth,nisn\nSiti,SCH-A,SEC-1,2013-04-02,").unwrap();
    assert_eq!(rows[0].get("fullName"), Some("Siti"));
    assert_eq!(rows[0].get("nisn"), None);
}

#[test]
fn every_row_is_checked_with_the_create_paths_rules() {
    assert_eq!(
        codes(Kind::Classes, "schoolId,name,yearGroup,academicYear\nSCH-A,7A,Grade 7,2026/2027\nbad id,7B,Grade 7,2026/2027\nSCH-A,,Grade 7,2026/2027\nSCH-A,x\n"),
        vec![(3, Some("schoolId"), "INVALID_VALUE"), (4, Some("name"), "REQUIRED"), (5, None, "COLUMN_COUNT")]
    );
    let long = "x".repeat(201);
    assert_eq!(codes(Kind::Classes, &format!("schoolId,name,yearGroup,academicYear\nSCH-A,{long},Grade 7,2026")), vec![(2, None, "INVALID_VALUE")]);
    assert_eq!(
        codes(
            Kind::Students,
            "schoolId,classId,fullName,dateOfBirth,gender,nisn,birthPlace\n\
             SCH-A,SEC-1,Siti Aminah,2013-04-02,female,1328909120,Jakarta\n\
             SCH-A,SEC-1,Budi,2013-02-30,L,123,\n\
             SCH-A,SEC-1,Ana,2999-01-01,,,\n"
        ),
        vec![
            (3, Some("dateOfBirth"), "INVALID_VALUE"),
            (3, Some("nisn"), "INVALID_VALUE"),
            (3, Some("gender"), "INVALID_VALUE"),
            (4, Some("dateOfBirth"), "INVALID_VALUE"),
        ]
    );
    assert_eq!(
        codes(
            Kind::Guardians,
            "studentId,studentNisn,fullName,relationship,phonePrimary,phoneSecondary,email\n\
             STUDENT-1,,Ibu Siti,mother,0812 1111 2222,,ibu@example.test\n\
             ,1328909120,Pak Budi,father,0812 1111 3333,0812-1111-3333,\n\
             STUDENT-1,1328909120,X,uncle,12,,not-an-email\n\
             ,,Y,father,0812 1111 4444,,\n"
        ),
        vec![
            (3, Some("phoneSecondary"), "SAME_AS_PRIMARY"),
            (4, Some("studentId"), "ONE_STUDENT_REFERENCE"),
            (4, Some("relationship"), "INVALID_VALUE"),
            (4, Some("phonePrimary"), "INVALID_VALUE"),
            (4, Some("email"), "INVALID_VALUE"),
            (5, Some("studentId"), "ONE_STUDENT_REFERENCE"),
        ]
    );
}
