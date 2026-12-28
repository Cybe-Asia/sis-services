MATCH (m:SISSchoolTransfer {id:$transfer,tenant_id:$tenant,school_id:$school,source_section_id:$section})
SET m.lock=coalesce(m.lock,0)+1
WITH m WHERE m.status='PENDING'
SET m.status='CANCELLED',m.cancelled_by=$actor,m.closed_at=datetime()
RETURN m.id AS id,m.status AS status
