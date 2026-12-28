MATCH (sec:Section {section_id:$section,tenant_id:$tenant,school_id:$school,status:'active'})
MATCH (home:School {tenant_id:$tenant,school_id:$school})-[:BELONGS_TO_TENANT]->(t:Tenant {tenant_id:$tenant})
      <-[:BELONGS_TO_TENANT]-(dest:School {school_id:$destination,tenant_id:$tenant})
MATCH (s:Student {studentId:$student})-[:ENROLLED_AS]->(e:EnrolledStudent)-[placed:ENROLLED_IN]->(sec)
SET s.transfer_lock=coalesce(s.transfer_lock,0)+1,e.student_id=e.student_id
WITH s,e,sec,t,home,dest,placed
WHERE /*CHILD*/ AND t.status IN ['trial','active'] AND home<>dest
  AND e.applicant_student_id=s.studentId AND coalesce(e.student_number,'')<>'' AND placed.assigned_at IS NOT NULL
  AND NOT EXISTS { MATCH (other:School {school_id:$destination}) WHERE other<>dest }
  AND NOT EXISTS { MATCH (other:EnrolledStudent {student_number:e.student_number}) WHERE other<>e }
OPTIONAL MATCH (e)-[:HAS_SCHOOL_TRANSFER]->(old:SISSchoolTransfer {status:'PENDING'})
WITH s,sec,e,placed,collect(old) AS prior
FOREACH (p IN prior | SET p.status='SUPERSEDED',p.closed_at=datetime())
CREATE (e)-[:HAS_SCHOOL_TRANSFER]->(m:SISSchoolTransfer {
    id:$transfer,status:'PENDING',tenant_id:$tenant,school_id:$school,destination_school_id:$destination,
    student_id:s.studentId,enrolled_student_id:e.student_id,student_number:e.student_number,
    source_section_id:sec.section_id,source_section_name:sec.name,source_placed_at:placed.assigned_at,
    academic_year:sec.academic_year,year_group:sec.year_group,
    source_actor:$actor,requested_at:datetime(),expires_at:datetime()+duration('P1D')})
RETURN m.id AS id,m.status AS status
