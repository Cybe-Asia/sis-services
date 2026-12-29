# Tenant registry

ADR 0029 Decision 2 (ticket T1): SIS owns the list of tenants (foundations) and the schools under them. The platform
API changes it; every other service only reads it. Code: `src/tenant_registry/`, migrations
`migrations/0010_tenant_registry.cypher`, `0011_tenant_brand_letterhead.cypher`, `0012_tenant_staff_email_domains.cypher` and
`0013_tenant_onboarding.cypher`
(run at every start-up).

## Graph

- `(:Tenant {tenant_id, name, status, plan, entitlements, display_name, logo_url, primary_color, secondary_color,
  accent_color, short_name, letterhead_lines, email_colour, version, created_at, updated_at, status_changed_at})`, `tenant_id` unique.
- `(:Tenant)-[:SERVES_HOST]->(:TenantHost {host})`, `host` unique, so one host belongs to at most one tenant.
- `(:Tenant)-[:STAFF_EMAIL_DOMAIN]->(:TenantStaffEmailDomain {domain})`, `domain` unique, so one staff email domain
  belongs to at most one tenant (also under concurrent writes: each write MERGEs the domain node, which locks it).
- `(:School {tenant_id, school_id, school_name, school_code, grade_from, grade_to, status})-[:BELONGS_TO_TENANT]->(:Tenant)`.
  Existing School nodes keep their ids and properties; the registry only adds the link and fills empty fields.
- Integration secrets (WhatsApp, SMTP, payment gateway) are not stored here yet (T6/T7, ADR 0029 Decision 8).

### TENANT-001

The migration registers `TENANT-001` once, as status `active`:

| Field | Value | Source |
| --- | --- | --- |
| name / display name | `IIEC` / `International Islamic Education Council` | admission-services `src/utils/branded_email.rs` |
| logo | `/brand/iiec-logo.png` (path served by each web app) | web apps `public/brand/` |
| colours | `#0b6e4f`, `#2b4162`, `#e1c15a` | parent portal default theme (`globals.css`) |
| short name | `IIEC` | admission-services offer email subject `IIEC \| Surat Penawaran…` and signature `Tim Admissions IIEC` (`offer_letter.rs`) |
| letterhead lines | `IIEC SCHOOL`, `Admissions Office` | admission-services offer letter PDF header (`offer_letter_pdf.rs`) |
| email colour | unset | IIEC's emails use three colours (`#0fb67a`, `#0b6e4f`, `#084d37`); any single value would change some of them |
| contact | unset | IIEC's approved invoice stationery prints `admissions@iiec.school` while the generated layout prints another address; payment keeps IIEC's PDFs as they are without reading this field |
| staff email domains | `iiec.school` | `GOOGLE_STAFF_DOMAIN` is not set in gitops (`hostinger/prod`, `lab/staging`), so Auth uses its default `iiec.school` (auth-services `src/config/config.rs`); same as `hostedDomain` in both Staff SSO client catalogs |
| hosts | `parent`, `portal`, `staff`, `elearning`, `parent-staging`, `teacher-staging`, `staff-staging`, `shop-staging`, `lms-staging` `.twsi.school` | gitops ingresses (`hostinger/prod`, staging lab) |
| plan, entitlements | empty | empty entitlements = every module, so IIEC keeps everything |

Every `School {tenant_id:'TENANT-001'}` is linked to it at each start-up. `SCH-IISS` (IISS, grades 7–9) and
`SCH-IIHS` (IIHS, grades 10–12) get their code, name and grades where those are empty (payment-services seed names,
`LEARNING_SCHOOLS`). Once registered, the tenant row and its hosts are never rewritten by the migration, so edits
through the API survive restarts. `0011` fills short name and letterhead of TENANT-001 where they are
empty, once (`brand_text_filled_at`), and raises `version` by one; a field later cleared through the API stays clear.
`0012` adds `iiec.school` to TENANT-001 only while it has no staff email domain and no other tenant owns it, and
raises `version` by one; an edit through the platform API is never overwritten.
The lead verification, magic-link, rejection and staff-invite emails sign `TWSI` (the `twsi.school` platform domain),
not the school brand, so `TWSI` is not the short name.

## Authentication

Service tokens in `X-Internal-Token` (at least 32 bytes, compared in constant time; an unset token answers 503):

- `TENANT_REGISTRY_ADMIN_TOKEN`: platform writes, and reads. Still a service token after T3: Auth has the platform
  operator role (`PlatformOperator`) but no Staff SSO audience for the Platform Console yet, and an Admin staff
  credential must never reach platform routes (ADR 0005, ADR 0029 Decision 5). T4 registers the Console audience; SIS
  then accepts that credential with a live `PlatformOperator {status:'ACTIVE'}` check instead of this token.
- `TENANT_REGISTRY_READ_TOKEN`: reads only, for other services (T2 onward).

A wrong or missing token answers `401`. The routes are for in-cluster callers only; do not expose them on a public
ingress.

## Platform API

Errors are `{"error":{"code":"…"}}`. Invalid ids, bodies or unknown fields answer `400 INVALID_INPUT`. Every write
answers the tenant as read below.

### Module entitlements (ADR 0029 Decision 9)

| Key | Module | Refused by (`403 {"error":{"code":"module_disabled","module":"<key>"}}`) |
| --- | --- | --- |
| `admissions` | leads, EOI, tests, offers, application-fee and offer payments | admission-services; payment-services admission payment routes |
| `school_billing` | school invoices and school-fee billing (SPP) | payment-services `school-invoices`, `school-billing` routes |
| `shop` | School Shop | shop-services |
| `messaging` | homeroom messaging | messaging-services |
| `learning` | DS LMS | learning-api (every `/api/v1/learning/*` route not listed below) |
| `live_class` | live classes, their recordings and Student meeting notes | learning-api `/live/*`, `/notes/*` |
| `ai_assistant` | AI assistant | ai-services; learning-api skips essay assist |
| `student_check_in` | Student morning camera check-in (photo + attendance) | learning-api `/check-in`; the Student client skips `/check-in` after sign-in |

- `[]` (or no list) means **every module**: TENANT-001 keeps everything. A non-empty list enables only the listed keys.
- The platform PUT refuses an unknown key (`400 INVALID_INPUT`), so a typo can never switch every other module off.
- Each service reads the list from its cached registry read (≤ 60 s), so a change lands within a minute.
- Always open, whatever the list: health checks, internal service-to-service routes, payment provider webhooks, and
  payment's bank account settings (`/payments/admin/methods`, shared by admissions and school billing).
- A change of the list writes `(:TenantRegistryAudit {id, tenant_id, action:'entitlements.changed', before, after,
  actor, at})` in the same transaction. `actor` is the optional `X-Platform-Actor` header of the platform PUT (the
  operator the Platform Console's server session names, ≤ 200 characters), else `platform-token`.

### `GET /api/v1/sis-service/platform/tenants?limit=25&cursor=`

For the Platform Console list (platform token only; the read token answers `401`). Tenants ordered by `tenantId`,
`limit` 1–100 (default 25), `cursor` = the previous page's `nextCursor` (the last `tenantId` of that page).
`{"items": [tenant as in the read API, with its schools], "nextCursor": "TENANT-025" | null}`. A bad `limit` or
`cursor` answers `400 INVALID_INPUT`.

### `PUT /api/v1/sis-service/platform/tenants/{tenantId}`

Creates the tenant (`expectedVersion: 0`, status `trial`) or replaces its fields (`expectedVersion` = the current
`version`). Ids are upper-case letters, digits and hyphens, 3–64 characters (`TENANT-002`).

```json
{
  "expectedVersion": 0,
  "name": "Yayasan Contoh",                 // 1–200 characters
  "plan": "standard",                        // optional, lower-case key
  "entitlements": ["learning", "shop"],      // unique module keys (below); [] = every module
  "brand": {"displayName": "…", "logoUrl": "https://… or /path", "primaryColor": "#112233",
            "secondaryColor": "#…", "accentColor": "#…",
            "shortName": "YC",                       // 1–32 characters, the tenant (not the product, TWSI) in offer emails and OTP
            "letterhead": {"lines": ["YAYASAN CONTOH", "Admissions Office"]},  // ≤ 5 lines, each 1–120 characters
            "emailColour": "#16273b",                // email ink and button colour
            "contact": {"phone": "+62 21 555 0101", "email": "keuangan@contoh.example.id",
                        "addressLines": ["Jl. Contoh No. 1", "Bandung 40111"]}},
                                                     // payer contact: phone and email 1–120 characters, email a plain
                                                     // address (letters, digits, `._%+-`, one `@`, dotted domain), ≤ 2 address lines
                                                     // of 1–120; printed on payment invoices/receipts, `contactEmail` in school emails
                                                     // every brand field optional; absent emailColour = consumer default
  "hosts": ["contoh.example.id"],            // up to 32 host names, lower-cased, no scheme or port
  "webHosts": [{"parent": "contoh.example.id", "learning": "lms.contoh.example.id"}],
                                             // optional (ADR 0030 Decision 5): ≤ 8 Parent/Learning pairs on the shared
                                             // web pod, both hosts in `hosts`, no host twice; absent keeps the stored
                                             // pairs; a pair whose host leaves `hosts` is dropped
  "staffEmailDomains": ["contoh.example.id"], // required, 1–10 unique DNS names, lower-cased; no wildcard, IP or `@`
  "staffSignIn": {"methods": ["password"],    // optional (ADR 0031); non-empty subset of "google", "password"
                  "googleSatisfiesMfa": false,// true only once the tenant's Workspace enforces 2-step verification
                  "mfaGraceUntil": null},     // optional ISO date; only relaxes MFA enrolment after a Google sign-in
  "defaultLocale": "en",                      // optional: "en" or "id"; null clears it, absent keeps it
  "applyBrandToApps": true,                   // optional: paint the brand colours into Student, Teacher and Parent; absent keeps it
  "readAloudVoices": {"en": "en-ca-victoria", "id": null}, // optional: read-aloud voice keys; null clears, absent keeps
  "studentGuide": {"url": "https://…/guide.png", "alt": "…"},
                                             // optional: Student sign-in guide; url as logoUrl, alt 1–200 characters;
                                             // null clears it, absent keeps it
  "region": "CA-ON",                         // optional: "ID" or "CA-ON"; null clears it (Indonesia), absent keeps it
  "legalLinks": {"termsUrl": "https://…", "privacyUrl": "https://…"}
                                             // optional: https only, either may be left out; null clears, absent keeps
}
```

`staffSignIn` left out keeps the stored setting (it is not cleared like a brand field). Without a stored setting every
read answers the default: `TENANT-001` `{"methods":["google"],"googleSatisfiesMfa":true}`, every other tenant
`{"methods":["password"],"googleSatisfiesMfa":false}`. A change writes a `TenantRegistryAudit`
`staff_sign_in.changed` entry with before, after and the `X-Platform-Actor`. SMS/WhatsApp is never a staff method.

`applyBrandToApps` (batch 6, platform-only, read as `false` when never set): the Student, Teacher and Parent apps
derive their design-system palette from `brand.primaryColor` only when it is `true`. TENANT-001 stays off, so IIEC's
apps keep today's product look (its registry primary is the green of its emails and Admin preview); new tenants are
switched on in the Console. It is not a `brand` field, so the Owner's profile PUT (which replaces `brand`) cannot reset it.

`defaultLocale` is the UI language the web apps (Admin, Parent, Student, Teacher) show a user who has not saved a
choice; the user's own choice always wins. Unset (`null`, as for `TENANT-001`) keeps each app's built-in default:
Indonesian for Admin and Parent, English for Student and Teacher. A change writes a `TenantRegistryAudit`
`default_locale.changed` entry (`before_locale`, `after_locale`, `""` = unset) with the `X-Platform-Actor`. Platform-only:
the Owner profile PUT refuses it.

`readAloudVoices` picks the voice that reads lessons aloud to Students (learning-api read-aloud), per language, from
the list at `GET /api/v1/sis-service/read-aloud-voices` (no credential; static: `{"voices": [{"key", "locale",
"accent", "label", "previewUrl"}]}`, Canadian, American, British and Australian English, two Indonesian; the list
lives in `src/tenant_registry/read_aloud_voices.rs`). A key must be listed for its own language. Absent keeps the stored
picks; an object replaces both languages (one left out = null); `null` clears both. A language without a pick uses
learning-api's own voice (`LEARNING_ELEVENLABS_VOICE_ID`, `_VOICE_ID_EN`), so `TENANT-001` stores nothing. Reads
return `readAloudVoices` (keys) and `readAloudVoiceIds` (the ElevenLabs voice ids learning-api speaks with; a key no
longer listed reads as null in both). A change writes `TenantRegistryAudit` `read_aloud_voices.changed` with `before`
and `after` (`[en, id]`, `""` = none) and the actor (`X-Platform-Actor`, or the Owner's staff id). The tenant's Owner
may change it too, through the profile PUT below.

`studentGuide` is the guide character on the Student sign-in page. Unset (`null`), the Student web shows the
product's neutral Digital School owl; `TENANT-001` keeps its built-in Nadia whatever is stored. The Student web shows
only an https `url`: host the picture with the logo upload below (or any https address). Platform-only, like
`defaultLocale`; it is outside `brand` so that an Owner's profile save, which replaces the brand, cannot clear it.

`region` (batch 7) is the tenant's time zone, currency and country, from a closed list of presets: `ID` = Asia/Jakarta,
IDR, ID; `CA-ON` = America/Toronto, CAD, CA. Every read returns it resolved, `{"key": "CA-ON", "timeZone":
"America/Toronto", "currency": "CAD", "country": "CA"}`; unset (`key` null) reads as `ID`, so every tenant from before
(IIEC included) keeps Jakarta time and rupiah. A change is audited (`region.changed`). Platform-only.

`legalLinks` are the tenant's own Terms of Service and privacy notice, linked from Parent sign-in; unset (`null`)
the apps keep the product's own wording. Platform-only and outside `brand`, like `studentGuide`.

`409`: `TENANT_EXISTS`, `VERSION_CONFLICT` (with the current `version`), `HOST_TAKEN` (with the `host` another
tenant serves), `STAFF_EMAIL_DOMAIN_TAKEN` (with the `staffEmailDomain` another tenant owns), `TENANT_ARCHIVED`. `404 TENANT_NOT_FOUND` on an update of an unknown tenant. Hosts and staff email
domains left out of their lists are released. The PUT replaces every field, brand included: a brand field left out is cleared, so send back
what the read returned.

### `POST /api/v1/sis-service/platform/tenants/{tenantId}/status`

`{"status": "active"}`. Allowed: trial→active, active→suspended, suspended→active, suspended→archived,
trial→archived. Archived is final. The current status again is a no-op. Otherwise `409 ILLEGAL_TRANSITION`.

### `GET /api/v1/sis-service/platform/tenants/{tenantId}/student-count`

Platform token only (ADR 0034 B1, the Console's subscription screen). Students with an active `EnrolledStudent` of
the tenant in an active `Section`, per registered school and in total (a student enrolled in two schools counts
once in `total`), counted now: `{"tenantId", "countedAt": RFC 3339, "total": 2, "schools": [{"schoolId",
"students"}]}`, schools by id, a school without students listed with 0. Aggregates only, no personal data.
`404 TENANT_NOT_FOUND` for an unknown tenant.

### `PUT /api/v1/sis-service/platform/tenants/{tenantId}/schools/{schoolId}`

Creates the school (status `active`) or updates it: `{"name": "SMP Contoh", "code": "SMPC", "gradeFrom": 7,
"gradeTo": 9, "timeZone": null}`. `code` is optional (upper-case, up to 16); grades are both present or both absent, 1–13, from ≤ to.
`timeZone` is optional: the school's own zone when it differs from its tenant's region (a zone of a listed region);
left out it is cleared and the school follows the tenant. Reads list each school's effective `timeZone` and its stored
`ownTimeZone` (null = the tenant's).

The school's clock (`region::ZoneOf`) is that effective zone, read per request: weekly timetable slots ("HH:MM" are
the school's wall clock, daylight saving included), the school day and weekday of a meeting, calendar windows for
Student, Parent and Teacher reads, holiday conflicts, the Teacher workload week, Student self check-in hours and date,
Student push quiet hours and daily cap, and the nomenclature's current academic year. A school or tenant the graph
does not know reads as Asia/Jakarta, so IIEC is unchanged. Still on WIB (follow-up): `school_portal::model::school_today`
and the dates it guards, `authorization::model::today`, Parent request dates, and safety alert texts.
`409`: `SCHOOL_ID_TAKEN` (the id belongs to another tenant), `DUPLICATE_SCHOOL` (two School nodes already share it),
`TENANT_ARCHIVED`.

### One-step onboarding (ADR 0033)

The Platform Console's "New tenant" flow. Platform token only (the read token answers `401`).

`PUT /api/v1/sis-service/platform/tenant-onboardings/{tenantId}` (`X-Platform-Actor` as on the tenant PUT):

```json
{
  "tenant": { "expectedVersion": 0, "name": "…", "staffEmailDomains": ["contoh.sch.id"], "…": "the tenant PUT body" },
  "schools": [{"schoolId": "SCH-CONTOH", "name": "SMA Contoh", "code": "SMAC", "gradeFrom": 10, "gradeTo": 12}],
  "owner": {"email": "owner@contoh.sch.id", "displayName": "Nama Owner"},
  "starterContent": "empty"
}
```

- One transaction: the tenant (status `trial`), 1–10 schools (unique ids), `(:TenantOnboarding {tenant_id, request,
  status:'registry_created', school_ids, owner_email, owner_display_name, starter_content, actor, created_at})` and
  `TenantRegistryAudit {action:'tenant.onboarded', schools, owner_email, starter_content, actor}`. Any refusal rolls
  all of it back (`HOST_TAKEN`, `STAFF_EMAIL_DOMAIN_TAKEN`, `SCHOOL_ID_TAKEN`, `TENANT_EXISTS`).
- `tenant.expectedVersion` must be 0; the owner email must be on one of `tenant.staffEmailDomains`; `starterContent`
  is `"empty"` (default) only. No password field exists.
- Idempotent on the tenant id: the same body again (keys compared sorted, `owner` compared on its own) answers `200`
  with `"replayed": true` and writes nothing; another `tenant`, `schools` or `starterContent` for the same id answers
  `409 ONBOARDING_CONFLICT`. Until the Owner is recorded (below), a replay with another `owner` corrects it (Auth
  refused the first email): `TenantRegistryAudit {action:'onboarding.owner_changed', before_owner_email,
  after_owner_email, actor}`, nothing else changes. Once recorded, another `owner` is `409 ONBOARDING_CONFLICT`. A tenant created outside
  onboarding (TENANT-001, TENANT-002) answers `409 TENANT_EXISTS`.
- Answer: `{"replayed": bool, "onboarding": <record below>, "tenant": <tenant as in the read API>}`.

`GET /api/v1/sis-service/platform/tenant-onboardings/{tenantId}`: `{tenantId, status, starterContent, schoolIds,
actor, createdAt, owner: {email, displayName, staffMemberId, deliveryStatus, invitedAt}}`, or `404
ONBOARDING_NOT_FOUND`.

`POST /api/v1/sis-service/platform/tenant-onboardings/{tenantId}/owner` `{"staffMemberId": "staff_…",
"deliveryStatus": "ready" | "link_requested" | "already_active" | "pending"}`: the Console reports the Owner Auth
created (`PUT /api/v1/auth-service/internal/platform/tenants/{tenantId}/first-owner`). Sets `status:'owner_invited'`
and audits `onboarding.owner_invited`. The same staff id again is a no-op; another one answers `409
ONBOARDING_CONFLICT`. Answers the record.

## Tenant-side profile (the tenant's own Owner)

ADR 0029 Decision 6, ticket T2; the Admin screen is T6. Auth: the Admin staff credential (`Authorization: Bearer`, the
same `staff-api` token the academic Admin routes take). Only a tenant-wide Owner of that tenant passes: an active Owner
without teams and without schools whose own tenant it is (`tenantIds`, or `TENANT-001` for members saved before ADR
0029). School-scoped Owners, other staff and other tenants get `404 TENANT_NOT_FOUND`, the same answer as an unknown id.

- `GET /api/v1/sis-service/admin/tenants/{tenantId}/profile`: the tenant as read below.
- `PUT /api/v1/sis-service/admin/tenants/{tenantId}/profile`: `{"expectedVersion": 3, "name": "…", "brand": {…},
  "readAloudVoices": {…}}` (brand and the optional `readAloudVoices` as in the platform API). `status`, `plan`, `entitlements`, `hosts`, `staffEmailDomains`, `staffSignIn`, `defaultLocale`, `applyBrandToApps`, `studentGuide`, `region` and `legalLinks` are platform-only
  (they decide who can sign in, and how): naming them answers `400 INVALID_INPUT`. The GET returns them read-only. `409 VERSION_CONFLICT` (with `version`), `409 TENANT_NOT_ACTIVE` while the tenant is suspended or
  archived. Records `updated_by_staff_member_id` on the tenant.

### Logo upload

- `POST /api/v1/sis-service/admin/tenants/{tenantId}/profile/logo` (same credential and Owner rule as the profile):
  the body is the picture, `Content-Type` `image/png`, `image/webp` or `image/jpeg`, at most 2 MiB, 32–4096 px per
  side. SVG answers `415 LOGO_TYPE_NOT_ALLOWED` (refused, not sanitised: it can carry script and the offer letter
  PDF embeds raster logos only). The picture is decoded and written again as a PNG of at most 512 px per side
  (transparency kept, metadata dropped, ≤ 1 MiB) under `sis/tenant-logos/{tenantId}/{logoId}.png` in the `MINIO_*`
  bucket article covers use. Answers `{"logoUrl": "<TENANT_LOGO_PUBLIC_ORIGIN>/api/v1/sis-service/tenant-logos/{tenantId}/{logoId}.png"}`;
  the Owner then saves it as `brand.logoUrl` with the profile PUT. Each upload records
  `(:TenantLogo {logo_id, tenant_id, uploaded_by_staff_member_id, uploaded_at})-[:LOGO_OF]->(:Tenant)` (audit) and logs
  tenant, staff id and logo id. `400 INVALID_LOGO` (not a readable picture), `413 LOGO_TOO_LARGE`,
  `409 TENANT_NOT_ACTIVE`, `404 TENANT_NOT_FOUND` (not this tenant's Owner), `503 LOGO_STORAGE_UNAVAILABLE` while
  `MINIO_*` or `TENANT_LOGO_PUBLIC_ORIGIN` (a plain `https://host` origin that routes `/api/v1/sis-service` to SIS)
  is unset.
- `GET /api/v1/sis-service/tenant-logos/{tenantId}/{logoId}.png`: public, no token (logos appear on sign-in pages and
  in emails). `Cache-Control: public, max-age=31536000, immutable`: a new upload gets a new id. Unknown → `404`.

## Read API (other services)

- `GET /api/v1/sis-service/internal/tenants/{tenantId}`
- `GET /api/v1/sis-service/internal/tenants?host=parent.twsi.school`
- `GET /api/v1/sis-service/internal/tenants?staffEmailDomain=iiec.school`: the tenant owning the domain of a staff
  Google Workspace email (Auth staff sign-in, create and import). Lower-cased before the lookup.

- `GET /api/v1/sis-service/internal/tenants/web-hosts`: every Parent/Learning pair of a serving tenant (`trial`,
  `active`), `{"pairs": [{"tenantId": "TENANT-002", "parent": "braemar-parent-staging.twsi.school",
  "learning": "braemar-lms-staging.twsi.school", "defaultLocale": "en"}]}` (`defaultLocale` null when unset). The web apps cache the whole list for 60 s and route tenant hosts
  by it (ADR 0030 Decision 5), so an unknown host costs no lookup.

Give exactly one of `host` or `staffEmailDomain` (`400 INVALID_INPUT` otherwise). `404 TENANT_NOT_FOUND` for an
unknown id, host or domain; the caller refuses the request. `200`:

```json
{
  "tenantId": "TENANT-001", "name": "IIEC", "status": "active", "plan": null, "entitlements": [],
  "brand": {"displayName": "International Islamic Education Council", "logoUrl": "/brand/iiec-logo.png",
            "primaryColor": "#0b6e4f", "secondaryColor": "#2b4162", "accentColor": "#e1c15a",
            "shortName": "IIEC", "letterhead": {"lines": ["IIEC SCHOOL", "Admissions Office"]},
            "contact": {"phone": null, "email": null, "addressLines": []}},
  "hosts": ["elearning.twsi.school", "…"], "staffEmailDomains": ["iiec.school"],
  "staffSignIn": {"methods": ["google"], "googleSatisfiesMfa": true, "mfaGraceUntil": null}, "defaultLocale": null, "studentGuide": null,
  "region": {"key": null, "timeZone": "Asia/Jakarta", "currency": "IDR", "country": "ID"}, "legalLinks": null,
  "readAloudVoices": {"en": null, "id": null}, "readAloudVoiceIds": {"en": null, "id": null},
  "webHosts": [{"parent": "parent-staging.twsi.school", "learning": "lms-staging.twsi.school"}], "version": 3,
  "schools": [{"schoolId": "SCH-IIHS", "name": "International Islamic High School", "code": "IIHS",
               "gradeFrom": 10, "gradeTo": 12, "status": "active", "timeZone": "Asia/Jakarta", "ownTimeZone": null}]
}
```

Callers check `status` themselves (only `trial` and `active` serve requests) and cache an entry for at most 60 s
(ADR 0029 Decision 10). SIS does not cache it.

## Tenant from the request (T2)

- SIS reads no `TENANT_ID`. A class created without `tenantId` belongs to its school's tenant; a `tenantId` that is
  not the school's is refused (`403`).
- An unscoped grant (no `schoolIds`) covers the member's own tenant only, never every tenant (`src/tenancy.rs`, the
  same rule as Auth T3). Auth membership and introspection list every Owner's tenant and schools, so SIS no longer
  reads empty lists as "every school": a session with no school is refused.
- Support access (Auth T3) shows only in Auth membership and introspection. SIS routes that read the caller's
  `StaffMember` node directly do not see it, so an operator on support access is refused there (fails closed).

### Batch 3 (2026-12-02)

- Auth answers: the Student session answer (`/api/v1/auth-service/student/session`) and every token SIS reads ignore
  fields they do not know, so Auth can add the tenant first. When Auth names a tenant (`tenantId` in the session
  answer or as a Student token claim) it must be a registry id, the two must agree (`401` otherwise), and on a route
  scoped to a tenant (Learning owner routes, extracurricular, Student preferences, Student push devices) it must be
  that tenant (`403`). Staff membership and introspection answers already carried `tenantIds` and stay as they are.
- `POST /api/leads/v1/internal/shop/parent-notices` takes an optional `tenantId`; when given, only an enrolment of
  that tenant counts, so another tenant's student has nobody to tell (`{"studentId":"","recipients":[]}`).
- Every send to notification-services names the tenant (`docs/TENANT_SENDERS.md` there): safety report emails and
  safety camera WhatsApp alerts send `tenantId` and `schoolId` of the report or event; pushes (school broadcasts,
  school articles, Student push) send `tenantId` of the school.
- Bulk import of classes, students and guardians for the tenant's Admin: `docs/BULK_IMPORT.md`. Students enrol
  through the admission handover's enrolment code (`src/enrollment_handover/enrolment.rs`).

## Tests

- Unit: `cargo test --bin sis-service tenant_registry` and `cargo test --bin sis-service tenancy` (includes a guard that
  no query reads a member without schools and tenants as global).
- Two-tenant isolation (ADR 0029 Decision 11, release guard): `SCHOOL_PORTAL_TEST_BOLT=127.0.0.1:3223 cargo test --bin
  sis-service tenancy -- --ignored` (tagged nodes, leaves other data alone).
- Graph: `SCHOOL_PORTAL_TEST_BOLT=127.0.0.1:3223 cargo test --bin sis-service tenant_registry -- --ignored` on a
  disposable Neo4j (`docker run --rm -d -p 127.0.0.1:3223:7687 -e NEO4J_AUTH=neo4j/parent-otp-fixture-password
  neo4j:5.26-community`). It wipes that graph.

## Owner verification of staff email domains

The Admin Integrations page reads the existing Owner profile. The optional
`domainManagement` field is only sent to that tenant's Owner. Stage projects the
Auth demo catalog into `SIS_DOMAIN_DEMO_PERSONAS`. Missing or invalid configuration
or an empty staff list disables writes. Public demo staff are read-only.

`POST /api/v1/sis-service/admin/tenants/:tenant_id/staff-domains` accepts
`{"action":"start","domain":"school.example.org"}`, then `verify` or `cancel`
with the returned request ID in `id`. A tenant has one outstanding request
valid for 24 hours. Cancel it before requesting a different domain. Only the
exact TXT proof at `_twsi-verify.<domain>` activates that domain. SIS asks
[Google Public DNS](https://developers.google.com/speed/public-dns/docs/doh/json)
over HTTPS on demand with a five-second timeout. It sends the public record name
without tenant, user or proof data. Allow fifteen seconds between checks.

The tenant lock, current Owner check, expiry, ten-domain cap and unique domain
claim are checked at activation. The registry revision and audit change together.
Pending data stays off Auth and public reads. A verification never provisions a
user, changes sign-in methods or removes a domain. Removal remains a platform
operation. Rolling back the web app and SIS leaves activated domains intact.
