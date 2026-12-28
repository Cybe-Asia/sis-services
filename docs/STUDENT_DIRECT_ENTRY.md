# Students entering through SIS

## School approval

Open the active class in Admin. A school administrator records the student and confirms the reviewed row or file. The same school-scoped confirmation approves enrollment. No separate Owner action is required. The screen uses the [SIS import](BULK_IMPORT.md) dry run and commit. The resulting Student, enrollment, student number, class placement and enrollment audit keep their own provenance. There is no Admission payment or handover for these students.

SIS checks the live staff account and placement scope on each write. The class detail can request `includeCandidates=true`. It returns eligible students from the same school, tenant, grade and year, with their current class names. Staff with record-only permissions have no contact details or enrollment actions. Moving within a grade records the prior class, destination, staff member and effective time. The annual enrollment summary keeps the latest class.

## Family and login

1. Save the guardian's email in the student profile. CSV and biodata contacts alone give no account access.
2. The administrator confirms the selected guardian. Auth checks the current school, guardian ID, biodata version and enrollment audit. A pending nomination expires in 24 hours. A replacement ends the earlier request.
3. The guardian signs in to Parent by email code on the school's tenant. No OTP is dispatched while the administrator is editing. Each email challenge is bound to a specific invitation. OTP consumption checks the current contact, enrollment and tenant again. Only a verified challenge creates the family-profile relationship used by Parent. Siblings need separate confirmations.
4. Use Learning access for the selected class to prepare the student account. The current Auth settings for student onboarding and parent activation still apply. Each login needs a single active binding and enrollment.
5. Revoke the verified relationship before editing that guardian. Revocation removes only the selected family link and invalidates the active student credential. Other children and Admission relationships retain their original access. Reverify the replacement, then reactivate the student.

## Inter-school transfers

The source administrator selects the student and destination school. A different destination administrator confirms the reference and original student number within 24 hours. The source can cancel a pending request. Both approvals cover one organization, matching grade and academic year. The move takes effect when accepted. The student number and profile remain, the old period stays available for history, and an accepted transfer records both actors. Existing logins must be prepared again for the destination school. An unused family nomination requires fresh confirmation.

## Requests and verification

Class detail includes candidates only when staff can place students. The Admin page reuses its existing SIS request. Profile navigation keeps the last response in the session query cache for five minutes with a 30 second freshness window and revalidates on mount. Mutations, credential operations and active authorization decisions are uncached. In a secure browser context the class editor and the import sheet reuse the operation key of an uncertain upload for up to 30 minutes in the same page session. They keep a digest and the key in memory. Review the persisted import result after a reload.

Run `tools/heavy-build.sh python3 services/sis-services/scripts/student-lifecycle-graph.py` from the Digital School workspace with the locally installed Neo4j 5.26 Community image. Add `--staging-neo4j` to run the same suite on the locally installed `neo4j:5.15` staging version. Add `--legacy-parent` to check an older family account in the first tenant. Add `--audit-sis` to read the separately approved SIS checkout. The script uses the current SIS, Auth, OTP and Admission query sources with disposable synthetic data. It never connects to an application database. It tests graph outcomes separately from HTTP, email delivery, passwords and device sessions.
