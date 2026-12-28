# Bulk import (Admin)

ADR 0029 Decision 6, ticket T6: the tenant's Admin imports classes, students and guardians from CSV, checks every
row first (dry run), then commits, and lists what was imported. Staff members are Auth's records (`StaffMember`);
their import is an Auth ticket, not a SIS route. Code: `src/bulk_import/`.

## Access

- `Authorization: Bearer` with the Admin staff credential (`staff-api+jwt`, the same token as the academic Admin
  routes and the tenant profile).
- The caller must be an active **Owner** or **school administrator** with at least one school of the tenant in scope:
  a tenant-wide Owner of that tenant covers all its schools; anyone else covers the schools in their own
  `schoolIds` of that tenant. Everyone else, an unknown tenant and another tenant's id get the same
  `404 TENANT_NOT_FOUND`.
- Each row must name a school the caller covers (`SCHOOL_NOT_ALLOWED` otherwise). On commit every row is written
  through the existing create path, which checks the caller's authority again in its own transaction.
- Responses are `Cache-Control: no-store`. Request body at most 1 MiB, at most 500 data rows per file.

## `POST /api/v1/sis-service/admin/tenants/{tenantId}/imports`

```json
{"kind": "students", "dryRun": true, "idempotencyKey": null, "csv": "schoolId,classId,fullName,dateOfBirth\n…"}
```

- `kind`: `classes`, `students` or `guardians` (anything else, including `staff`, answers `400 INVALID_INPUT`).
- `dryRun: true` checks every row and writes nothing.
- `dryRun: false` needs `idempotencyKey` (1–128 characters of `[A-Za-z0-9_.:-]`, unique per tenant; use one key per
  file the user confirmed). The same staff account can replay a confirmed file and read the previous receipt with `"replayed": true`.
  New receipts check the CSV digest, kind and staff identity. Changing these answers `409 IDEMPOTENCY_KEY_USED`. Unknown body fields answer `400 INVALID_INPUT`.

### CSV

UTF-8, comma-separated, first line is the header, RFC 4180 quoting (`"Siti, A."`, `""` inside quotes). A spreadsheet
BOM and blank lines are ignored. Header names are exact and case-sensitive, in any order; optional columns may be
left out. Blank cells are "not given". `line` in errors is the line in the file (header = 1).

| kind | required columns | optional columns | written through |
| --- | --- | --- | --- |
| `classes` | `schoolId`, `name`, `yearGroup`, `academicYear` | — | `create_section` (same rules as `POST /api/leads/v1/admin/sis/sections`), class in the school's tenant |
| `students` | `schoolId`, `classId`, `fullName`, `dateOfBirth` (`YYYY-MM-DD`, in the past) | `gender` (`male`/`female`), `nisn` (10 digits), `birthPlace` | new Student, enrolled in that active class through the admission handover's own enrolment code (`enrollment_handover::enrolment`: `STU-…` enrolled id, student number, entry/graduation years, enrolment history, `SISEnrollmentAudit` kind `bulk_import`); biodata rules of `docs/STUDENT_BIODATA.md` |
| `guardians` | `fullName`, `relationship` (`father`/`mother`/`guardian`), `phonePrimary`, and exactly one of `studentId` / `studentNisn` | `phoneSecondary`, `email` | the Student biodata record (`docs/STUDENT_BIODATA.md`): read, append, save with its version check and audit; at most 3 guardians per Student |

`studentId` is the Student id SIS shows (`Student.studentId`, also `createdIds[].studentId` of a students import).
A Student of another tenant, or of a school the caller does not cover, is `STUDENT_NOT_FOUND`.

Student names are compared case-insensitively with repeated spaces collapsed in both
the preview and the school-serialized write. A suspected duplicate requires review.
Two distinct nonempty NISNs still distinguish namesakes.

Guardian previews include `guardianRows` for resolved children in the caller's school scope.
Each entry contains `line`, `studentId`, `sectionId` (null without one active section),
and `remaining` before the file is applied. These references also accompany duplicate
and quota errors. No contact details are returned. Edit existing contacts via the
versioned student profile and recheck the corrected file. The write revalidates the quota.

### Dry run answer (`200`)

```json
{"data": {"kind": "students", "dryRun": true, "total": 3, "valid": 1,
  "errors": [{"line": 3, "column": "nisn", "code": "INVALID_VALUE"},
             {"line": 4, "column": "classId", "code": "CLASS_NOT_FOUND"}]}}
```

Row codes: `REQUIRED`, `INVALID_VALUE`, `COLUMN_COUNT` (cell count differs from the header), `DUPLICATE_ROW` (same
class, NISN, name and birthday at the same school if either record has no NISN, or guardian name and primary phone for one child),
`SCHOOL_NOT_ALLOWED`, `CLASS_EXISTS` (that school already has a class of that name in that academic year),
`CLASS_NOT_FOUND` (no active class of that id in that school and tenant), `NISN_IN_USE` (NISN is unique across all
Students), `ONE_STUDENT_REFERENCE`, `STUDENT_NOT_FOUND`, `GUARDIAN_LIMIT` (existing plus imported guardians > 3),
`SAME_AS_PRIMARY` (second phone equals the first).

File errors answer `400 INVALID_CSV` with `errors` (`line` 0 = the whole file): `EMPTY_FILE`, `TOO_MANY_ROWS`,
`UNKNOWN_COLUMN`, `DUPLICATE_COLUMN`, `MISSING_COLUMN` (with `column`), `UNCLOSED_QUOTE`.

### Commit answer

The rows are checked again first. Any row error refuses the whole file: `422 IMPORT_INVALID` with `errors` as above,
nothing written, nothing recorded. `409 TENANT_NOT_ACTIVE` while the tenant is suspended or archived (dry runs still
work).

Otherwise every row is written in order, each in its own transaction. A row refused at write time (for example a
class closed or a NISN taken meanwhile, `FORBIDDEN` when the caller lost the school, `REVISION_CONFLICT` /
`BIODATA_NEEDS_REVIEW` when a Student's biodata changed or holds older values the Admin screen must fix first) is
reported and the others go on. `200`:

```json
{"data": {"importId": "IMP-…", "kind": "classes", "status": "completed", "total": 2, "created": 2, "failed": 0,
  "schoolIds": ["SCH-IISS"], "importedBy": "<staffMemberId>", "createdAt": "…", "finishedAt": "…", "errors": [],
  "createdIds": [{"line": 2, "classId": "SEC-…"}, {"line": 3, "classId": "SEC-…"}]}}
```

`status`: `completed`, `partial` (some rows failed) or `failed` (none written); `running` only while it runs.
`createdIds` on commit includes `classId` for classes, `studentId` + `enrolledStudentId` for students, `studentId`
for guardians. Student replays and detail reads also include the CSV line and student ID. The receipt stores no student name or contact information.

## History

- `GET /api/v1/sis-service/admin/tenants/{tenantId}/imports?limit=25&cursor=` — newest first, `limit` 1–100,
  `cursor` = the previous page's `nextCursor`. Items as above without `errors` and `createdIds`.
- `GET /api/v1/sis-service/admin/tenants/{tenantId}/imports/{importId}` — one import with its `errors` (first 200).
  `404 IMPORT_NOT_FOUND` otherwise.

A caller must cover every school in an import to see it. Dry runs and refused commits are not
recorded.

## Storage

`(:SisImport {import_id, key: "<tenantId>|<idempotencyKey>" (unique), tenant_id, kind, status, total, created,
failed, errors (JSON, first 200), school_ids, actor_staff_member_id, actor_user_id, created_at, created_ms,
finished_at})`. Imported Students, their enrolments and their `SISEnrollmentAudit` rows carry `import_id`; imported Students have
`applicantStatus: 'imported'` and an id `STUDENT-<uuid>`.

## Limits and open points

- Staff import is Auth's ticket (Auth owns `StaffMember`; SIS never creates staff).
- Commits run inside the request (500 rows ≈ one transaction each). A restart mid-way leaves the record `running`;
  retrying with the same key answers that record, so start a new key after checking what was written.
- Import appends a guardian contact. An administrator selects a saved guardian for email verification separately.
  See [student access and transfers](STUDENT_DIRECT_ENTRY.md).
- `NISN_IN_USE` tells a caller that a NISN exists in some tenant; NISN is a national id and unique across Students.

## Tests

- Unit: `cargo test --bin sis-service bulk_import`.
- Two tenants on a disposable graph: `SCHOOL_PORTAL_TEST_BOLT=127.0.0.1:3223 cargo test --bin sis-service bulk_import -- --ignored`
  (see `docs/TENANT_REGISTRY.md` for the container).
