# Tenant data inventory — sis-services

ADR 0035 slice 0 (export and deletion per tenant). `scripts/check-tenant-inventory.sh` fails when a Neo4j label or
Postgres table named in source has no row here. Checked against source on 2026-12-07.

- **Store:** Neo4j, the database shared with Auth, Admission, Payment, Notification and OTP (prod `neo4j.school-prod`).
  SIS owns the tenant registry (`Tenant` and its children) and the school list every other service plans against.
- **Objects:** MinIO/S3 bucket `MINIO_BUCKET` (prod `ds-documents`), all tenant-prefixed:
  `sis/tenant-logos/{tenant}/{logo_id}.png` (key from `TenantLogo.logo_id`, `src/tenant_registry/logo.rs:71`),
  `sis/article-covers/{tenant}/{school}/{cover}.jpg` (`SchoolArticleCover.object_key`, `src/school_articles/cover.rs:66`),
  `sis/recitations/{tenant}/{school}/{activity}/{student}/{verse}-{id}.{ext}` (`ExtraCurricularRecitation.object_key`,
  `src/extra_curricular/recitation/repository.rs:22`). Safety report photos are base64 on `SafetyReport`, not objects.
- **Tenant resolution:** staff requests carry `tenant_id`/`school_id` checked against the `StaffMember` and the
  `Section`/`School` rows; Parent/Student requests resolve through `User → Lead → Student → EnrolledStudent → Section`;
  registry calls name the tenant in the path (platform token). Missing `tenant_id` = TENANT-001.

| Name | Writes here | Ownership key | Export | Delete step | Notes |
| --- | --- | --- | --- | --- | --- |
| `Tenant` | yes | `tenant_id` | yes | 9 | Registry record (brand, hosts, entitlements, locale, sign-in methods); no secret fields stored on the node. Delete = tombstone (ADR 0035 §1), never removed. |
| `TenantHost` | yes | `parent: Tenant via SERVES_HOST` | yes | 8 | No tenant property; one node per host, unique. |
| `TenantStaffEmailDomain` | yes | `parent: Tenant via STAFF_EMAIL_DOMAIN` | yes | 8 | No tenant property; one node per domain, unique. |
| `TenantLogo` | yes | `tenant_id` | yes | 8 | Upload record; object `sis/tenant-logos/{tenant}/{logo_id}.png` deleted at step 1. |
| `TenantOnboarding` | yes | `tenant_id` | yes | 8 | Onboarding request, owner email/name, delivery status; no invitation link stored. |
| `TenantRegistryAudit` | yes | `tenant_id` | yes | 8 | Registry change audit (holds before/after owner email). |
| `School` | yes | `tenant_id` | yes | 7 | Also `school_id`; registry/onboarding MERGE (`tenant_registry/repository.rs:433`); payment-services also writes it. Delete last: other services plan by this list. |
| `Section` | yes | `tenant_id` | yes | 6 | Also `school_id`. |
| `EnrolledStudent` | yes | `tenant_id` | yes | 5 | Also `school_id` (`enrollment_handover/enrolment.rs:12`). |
| `Student` | yes | `parent: EnrolledStudent via ENROLLED_AS` | yes | 5 | Applicants hang from `Lead` (HAS_STUDENT) and are admission's; SIS creates Students only by bulk import (`import_id`, no Lead) and deletes only those. Biodata fields set here. |
| `Guardian` | yes | `tenant_id` | yes | 4 | Also `school_id`; child of Student via HAS_GUARDIAN. |
| `StudentBiodataAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SISEnrollmentAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SISEnrollmentHandover` | yes | `tenant_id` | yes | 4 | Also `school_id`; set when the lock row is created (2026-12-07), older version-0 rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `SISSectionTransfer` | yes | `tenant_id` | yes | 4 | Previous and new classes, effective time and acting staff. |
| `SISSchoolTransfer` | yes | `tenant_id` | yes | 4 | Both school approvals, enrollment reference and expiry. |
| `SISFamilyInvitation` | yes | `tenant_id` | yes | 4 | Auth nominates the guardian, OTP verifies the family, SIS cancels pending invitations at transfer. |
| `SISEnrolmentPeriod` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SISEnrolmentHistoryBackfill` | yes | `none — platform` | no — derived | never | Run report of an operator backfill across all tenants (counts, class ids). |
| `SISAcademicAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SisImport` | yes | `tenant_id` | yes | 4 | Also `school_ids` (list); bulk import history and row errors. |
| `AttendanceRecord` | yes | `parent: Section via section_id` | yes | 3 | Keyed by section + student + date; also Student HAS_ATTENDANCE. |
| `GradeEntry` | yes | `parent: Section via section_id` | yes | 3 | Keyed by section + student + subject + term; also Student HAS_GRADE. |
| `AcademicGradeWeights` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `AcademicNomenclature` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `AcademicNomenclatureKind` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `AcademicNomenclatureAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `AcademicNomenclatureReceipt` | yes | `tenant_id` | no — derived | 2 | Also `school_id`; idempotency receipt, key `actor\|tenant\|school\|command` (read by key); older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `AcademicNomenclatureNormalisation` | yes | `none — platform` | no — derived | never | Run report of the operator normaliser across all tenants. |
| `AcademicStaffingAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `AcademicStaffingReceipt` | yes | `tenant_id` | no — derived | 2 | Also `school_id`; idempotency receipt, key `actor\|tenant\|school\|command` (read by key); older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `AcademicSubjectPlan` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `TeachingAssignment` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `AuthorizationAssignment` | yes | `tenant_id` | yes | 4 | Also `school_id` for school scopes. |
| `AuthorizationAudit` | yes | `tenant_id` | yes | 4 | |
| `AuthorizationReceipt` | yes | `tenant_id` | no — derived | 2 | Idempotency receipt, key `actor\|tenant\|command` (read by key); older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `AuthorizationRoleTemplate` | yes | `tenant_id` | yes | 4 | Tenant's own role templates; no platform templates stored. |
| `AuthorizationRoleTemplateVersion` | yes | `tenant_id` | yes | 4 | |
| `AuthorizationTenantState` | yes | `tenant_id` | no — derived | 2 | Version/lock counter per tenant. |
| `EducationCalendarEntry` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `EducationCalendarAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `EducationCalendarLock` | yes | `tenant_id` | no — derived | 2 | Also `school_id`; lock, key `{tenant}\|{school}`, both set on every lock; older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `ExtraCurricularActivity` | yes | `tenant_id` | yes | 4 | Also `school_id`; `key` = `tenant\|school\|year\|id`. |
| `ExtraCurricularEnrollment` | yes | `parent: ExtraCurricularActivity via activity_key` | yes | 3 | |
| `ExtraCurricularAttendance` | yes | `parent: ExtraCurricularActivity via activity_key` | yes | 3 | |
| `ExtraCurricularMeetingRecord` | yes | `parent: ExtraCurricularActivity via activity_key` | yes | 3 | |
| `ExtraCurricularOutcome` | yes | `parent: ExtraCurricularActivity via activity_key` | yes | 3 | |
| `ExtraCurricularRecitation` | yes | `parent: ExtraCurricularActivity via activity_key` | yes | 3 | Clip object at `object_key` (tenant-prefixed), deleted at step 1; exported as file. |
| `ExtraCurricularAudit` | yes | `parent: ExtraCurricularActivity via activity_key` | yes | 3 | |
| `ExtraCurricularOperation` | yes | `parent: ExtraCurricularAudit via key` | no — derived | 2 | Replay record created with the audit row of the same `key`. |
| `ExtraCurricularLock` | yes | `parent: ExtraCurricularActivity via key` | no — derived | 2 | Lock key equals the activity key. |
| `LearningAccessAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningBindingLock` | yes | `parent: User via key` | no — derived | 2 | Key `user\|{userId}`; lock counter only. |
| `LearningStudentBinding` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningTeachingGrant` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningClassMeeting` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningClassMeetingAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningPreworkPolicy` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningPreworkPolicyAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningTimetableDraft` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningTimetableAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `LearningTimetableOperation` | yes | `parent: LearningTimetableAudit via operation_id` | no — derived | 2 | Replay record created with the audit row. |
| `LearningTimetableTeacherLock` | yes | `parent: StaffMember via key` | no — derived | 2 | Key = teacher id; delete only when the StaffMember itself is deleted (multi-tenant staff keep it). |
| `SchoolRoom` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SchoolRoomAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SchoolArticle` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SchoolArticleAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SchoolArticleCover` | yes | `tenant_id` | yes | 3 | Also `school_id`; object at `object_key`, deleted at step 1; exported as file. |
| `SchoolArticleLock` | yes | `tenant_id` | no — derived | 2 | Also `school_id`; lock, key `{tenant}\|{school}`, both set on every lock; older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `SchoolArticlePush` | yes | `parent: SchoolArticle via key` | yes | 3 | Push claim/recipient count. |
| `SchoolArticleView` | yes | `parent: SchoolArticle via article_key` | yes | 3 | Who read an article. |
| `SchoolBroadcast` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `SchoolNotice` | yes | `parent: User via HAS_SCHOOL_NOTICE` | yes | 3 | Parent inbox notice (broadcast, request review, safety report); User is auth's (Parent `tenantId`, missing = TENANT-001). |
| `SchoolPublishedRecord` | yes | `parent: Section via FOR_SECTION` | yes | 4 | Key starts with `section_id`. |
| `SchoolRsvp` | yes | `tenant_id` | yes | 3 | Also `school_id`, `record_key` (from the record's Section); key `user\|student\|record`; reads require the Section's tenant (missing = TENANT-001); older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `SchoolAssessmentGradeImport` | yes | `parent: SchoolPublishedRecord via PUBLISHED_AS` | yes | 3 | Key starts with `school\|tenant`. |
| `SchoolAssessmentGradeReceipt` | yes | `parent: SchoolAssessmentGradeImport via import_key` | no — derived | 2 | Idempotency receipt. |
| `SchoolPortalAudit` | yes | `tenant_id` | yes | 4 | Also `school_id`, except kinds `preferences`/`block_identity_link` (Parent-wide: tenant of the User); older rows by backfill `docs/tenant-backfill/20261207-tenant-ownership-gaps`. |
| `SafetyEvent` | yes | `tenant_id` | yes | 4 | Also `school_id`; `media_id` refers to surveillance media not stored by SIS. |
| `SafetyReport` | yes | `tenant_id` | yes | 4 | Also `school_id`; photo base64 on the node. |
| `SafetyReportNote` | yes | `parent: SafetyReport via ON` | yes | 3 | |
| `SafetyRoster` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `GradePushPending` | yes | `parent: StudentPush via PENDING` | yes | 3 | Transient recipient and result routing IDs, removed after delivery or final failure. |
| `StudentPush` | yes | `tenant_id` | yes | 4 | Also `school_id`. |
| `ParentSchoolRequest` | yes | `tenant_id` | yes | 4 | Also `school_id`; `attachment_id` names a file SIS does not store. |
| `ParentGate` | yes | `parent: User via HAS_PARENT_GATE` | yes | 3 | Block Identity links/block flag per org. |
| `ParentBlockIdentity` | yes | `parent: User via HAS_BLOCK_IDENTITY` | yes | 3 | Parent DID + presentation. |
| `Message` | yes | `tenant_id` | yes | 4 | SIS writes only shop notices (`shop_key`, `school_portal/shop.rs:322`) under `Lead` HAS_MESSAGE; other messages are admission's. |
| `AuditEvent` | yes | `parent: Lead via EMITTED` | yes | 3 | Lead-actor audit (`repositories/audit_repository.rs:46`). |
| `User` | yes | `tenantId` | — (exported by auth-services) | — | SIS sets only lock/preference fields (`school_preferences_*`, `parentRequestLock`); owner: auth-services. Parent `tenantId` (D15), missing = TENANT-001. |
| `StaffMember` | yes | `tenantIds (list)` | — (exported by auth-services) | — | SIS sets only lock counters (`owner_write_lock`, `timetable_write_lock`, `school_portal_lock`); owner: auth-services. Empty list = TENANT-001. |
| `Lead` | yes | `tenant_id` | — (exported by admission-services) | — | SIS sets only `relationship` (biodata) and links shop `Message`; owner: admission-services. |
| `Application` | no | `tenant_id` | — (exported by admission-services) | — | owner: admission-services; read by the enrolment handover. |
| `Offer` | no | `tenant_id` | — (exported by admission-services) | — | owner: admission-services. |
| `OfferAcceptance` | no | `parent: Offer via ACCEPTED_VIA` | — (exported by admission-services) | — | owner: admission-services. |
| `DocumentRequest` | no | `parent: Student via REQUIRES_DOCUMENT` | — (exported by admission-services) | — | owner: admission-services. |
| `Payment` | no | `tenant_id` | — (exported by admission-services) | — | owner: admission-services (offer payment); payment-services also uses this label. |
| `ParentLoginChallenge` | no | `none — short-lived (OTP)` | — (exported by otp-services) | — | owner: otp-services; read as proof of Parent sign-in. |
| `AuthStudentAccount` | no | `parent: EnrolledStudent via enrolled_student_id` | — (exported by auth-services) | — | owner: auth-services; SIS creates it only in test fixtures. |

## Delete order

1. Objects, by keys read from records in the plan: `TenantLogo` (`sis/tenant-logos/{tenant}/{logo_id}.png`),
   `SchoolArticleCover.object_key`, `ExtraCurricularRecitation.object_key`. A prefix listing of
   `sis/tenant-logos/{tenant}/`, `sis/article-covers/{tenant}/`, `sis/recitations/{tenant}/` must match the plan.
2. Derived rows: receipts, locks, operation logs, `AuthorizationTenantState`.
3. Children found through a parent in the plan (extracurricular children, article cover/push/view, RSVPs, safety
   notes, grade import, attendance and grade entries, User-linked `SchoolNotice`/`ParentGate`/`ParentBlockIdentity`,
   `AuditEvent`). Plan these before auth-services deletes the tenant's Users.
4. Tenant/school-keyed records and audits (plans, assignments, grants, calendar, timetable, meetings, rooms, articles,
   broadcasts, safety, requests, nomenclature, authorization, enrolment history/audit, Guardians, published records,
   shop `Message`s).
5. `EnrolledStudent`, then Students SIS created by bulk import (no `Lead`).
6. `Section`.
7. `School` — only after every other service's part is proved (they plan by this school list).
8. Registry children: `TenantHost`, `TenantStaffEmailDomain`, `TenantLogo`, `TenantOnboarding`, `TenantRegistryAudit`.
9. `Tenant` → tombstone (status `deleted`, id kept; `TenantOffboardingAudit` survives).

## Dynamic labels

Labels built with `format!` or consts; every one resolves to a label already in the table, none extra:
- `src/tenant_registry/repository.rs:264` `claim()` → `TenantHost`, `TenantStaffEmailDomain`.
- `src/academic_nomenclature/normalise.rs:13,91,161` `TARGETS` → `Section`, `AcademicSubjectPlan`, `AcademicGradeWeights`.
- `src/extra_curricular/repository.rs:33,168` → the `ExtraCurricular*` labels.
- Constraint setup only: `src/education_calendar/repository.rs:22`, `src/enrollment_handover/repository.rs:32`,
  `src/school_articles/repository.rs:45`, `src/school_portal/repository/mod.rs:76`, `src/school_rooms/mod.rs:66`,
  `src/school_portal/assessment_grades/repository.rs:29`.
- Test fixtures only: `src/school_portal/student_preferences.rs:244,264` (`User`, `Section`, `EnrolledStudent`,
  `LearningStudentBinding`).

## Gaps

None open. Closed 2026-12-07 (branch `fix/tenant-ownership-gaps-20261207`): receipts, `EducationCalendarLock`,
`SchoolArticleLock`, `SchoolRsvp`, `SchoolPortalAudit` (`preferences`, `block_identity_link`) and the
`SISEnrollmentHandover` lock row now carry `tenant_id` (and `school_id` where the writer has one). Rows written before
that are filled by `docs/tenant-backfill/20261207-tenant-ownership-gaps.{dryrun,apply}.cypher` (prepared, not run).
Two-tenant test: `tenancy::isolation_tests::derived_rows_carry_their_tenant`.
