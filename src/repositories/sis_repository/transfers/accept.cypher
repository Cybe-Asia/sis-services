MATCH (sec:Section {section_id:$section,school_id:$school,tenant_id:$tenant,status:'active'})
MATCH (e:EnrolledStudent {student_number:$number})-[:HAS_SCHOOL_TRANSFER]->(m:SISSchoolTransfer {
    id:$transfer,student_number:$number,tenant_id:$tenant,destination_school_id:$school})
MATCH (s:Student {studentId:m.student_id})-[:ENROLLED_AS]->(e)-[placed:ENROLLED_IN]->(origin:Section {section_id:m.source_section_id})
MATCH (source:StaffMember {id:m.source_actor,membershipStatus:'ACTIVE'})
MATCH (:School {tenant_id:$tenant,school_id:$school})-[:BELONGS_TO_TENANT]->(t:Tenant {tenant_id:$tenant})
      <-[:BELONGS_TO_TENANT]-(:School {tenant_id:$tenant,school_id:m.school_id})
SET s.transfer_lock=coalesce(s.transfer_lock,0)+1,e.student_id=e.student_id,m.lock=coalesce(m.lock,0)+1
WITH s,e,sec,origin,placed,m,source,t
WHERE /*CHILD*/ AND t.status IN ['trial','active'] AND m.status='PENDING' AND m.expires_at>datetime()
  AND origin.status='active' AND origin.school_id=m.school_id AND m.school_id<>$school AND origin.tenant_id=$tenant
  AND source.id<>$actor AND source.membershipStatus='ACTIVE' AND size(coalesce(source.teamIds,[]))=0
  AND (('owner' IN coalesce(source.roles,[]) AND /*UNSCOPED*/) OR
      (any(r IN coalesce(source.roles,[]) WHERE r IN ['owner','school_admin'])
       AND origin.school_id IN coalesce(source.schoolIds,[]) AND $tenant IN coalesce(source.tenantIds,[])))
  AND m.enrolled_student_id=e.student_id AND e.applicant_student_id=s.studentId AND placed.assigned_at=m.source_placed_at
  AND sec.year_group=m.year_group AND sec.academic_year=m.academic_year AND origin.year_group=sec.year_group
  AND origin.academic_year=sec.academic_year
  AND NOT EXISTS { MATCH (e)-[r:ENROLLED_IN]->() WHERE r<>placed }
  AND NOT EXISTS { MATCH (other:EnrolledStudent {student_number:$number}) WHERE other<>e }
  AND NOT EXISTS { MATCH (b:LearningStudentBinding {student_id:s.studentId}) WHERE
    coalesce(b.school_id,'')<>m.school_id OR coalesce(b.tenant_id,'')<>$tenant OR coalesce(b.status,'')<>'ACTIVE' }
  AND COUNT { MATCH (:LearningStudentBinding {student_id:s.studentId}) } <= 1
DELETE placed
SET m.status='ACCEPTED',m.destination_actor=$actor,m.closed_at=datetime(),m.section_id=$section,m.section_name=sec.name,
    e.school_id=$school,e.transfer_id=m.id,e.updated_at=datetime(),e.version=coalesce(e.version,0)+1
CREATE (e)-[:ENROLLED_IN {assigned_at:datetime()}]->(sec)
SET origin.updated_at=datetime(),sec.updated_at=datetime()
/*PERIOD*/
WITH s,e,m
OPTIONAL MATCH (b:LearningStudentBinding {student_id:s.studentId,tenant_id:$tenant,school_id:m.school_id,status:'ACTIVE'})
FOREACH (_ IN CASE WHEN b IS NULL THEN [] ELSE [1] END |
  SET b.school_id=$school,b.updated_at=datetime(),b.version=coalesce(b.version,0)+1
  CREATE (:LearningAccessAudit {id:randomUUID(),actor_id:$actor,kind:'student_binding',target_id:b.user_id,
    student_id:s.studentId,school_id:$school,tenant_id:$tenant,status:'ACTIVE',version:b.version,created_at:datetime()}))
WITH s,e,m
OPTIONAL MATCH (s)-[:HAS_GUARDIAN]->(g:Guardian {tenant_id:$tenant,school_id:m.school_id})
SET g.school_id=$school
WITH DISTINCT m
OPTIONAL MATCH (pending:SISFamilyInvitation {tenant_id:$tenant,student_id:m.student_id,status:'PENDING'})
SET pending.status='CANCELLED', pending.cancelled_at=datetime(), pending.cancelled_by=$actor
RETURN DISTINCT m.id AS id,m.status AS status
