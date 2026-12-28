// Same rule on writes and Parent reads, including legacy rows already outside the child's years.
// A class can be named 2026, 2026/2027 or 2026-2027. Do not infer a particular school start month.
// Neo4j 5.15 imports variables with WITH. Keep the class and date in scope through aggregation.
CALL {
  WITH s, e, sec, attendanceDay
  WITH s, e, sec, attendanceDay, toIntegerOrNull(left(attendanceDay, 4)) AS year,
       CASE WHEN trim(sec.academic_year) =~ '[0-9]{4}([/-][0-9]{4})?' THEN toInteger(left(trim(sec.academic_year), 4))
            WHEN sec.academic_year_code =~ '[0-9]{4}/[0-9]{4}' THEN toInteger(left(sec.academic_year_code, 4)) END AS startYear
  WHERE year IS NOT NULL AND (e.entry_year IS NULL OR year >= toIntegerOrNull(e.entry_year))
    AND (e.graduation_year IS NULL OR year <= toIntegerOrNull(e.graduation_year))
    AND (startYear IS NULL OR year IN [startYear, startYear + 1])
  OPTIONAL MATCH (school:School {school_id:e.school_id,tenant_id:e.tenant_id})
  OPTIONAL MATCH (tenant:Tenant {tenant_id:e.tenant_id})
  // Match the school clock presets in tenant_registry/region.rs, falling back to Jakarta.
  WITH s, e, sec, attendanceDay,
       CASE WHEN school.time_zone IN ['America/Toronto','Asia/Jakarta'] THEN school.time_zone
            WHEN school.time_zone IS NULL AND tenant.region = 'CA-ON' THEN 'America/Toronto'
            ELSE 'Asia/Jakarta' END AS zone
  OPTIONAL MATCH (e)-[:HAS_SECTION_TRANSFER]->(move:SISSectionTransfer {
    student_id:s.studentId, enrolled_student_id:e.student_id, school_id:e.school_id, tenant_id:e.tenant_id
  })
  WHERE move.occurred_at IS NOT NULL
  WITH sec, attendanceDay, zone, move ORDER BY move.occurred_at, move.id
  WITH sec, attendanceDay, zone, collect(CASE WHEN move IS NOT NULL THEN {
    day:toString(date(datetime({datetime:move.occurred_at,timezone:zone}))),
    origin:move.previous_id, destination:move.section_id
  } END) AS moves
  // A day has no time of day. Either class may have marked the changeover day. Outside
  // it, both adjacent moves must agree, including a student who returns to a former class.
  WITH sec, attendanceDay, moves, last([m IN moves WHERE m.day < attendanceDay]) AS prior,
       head([m IN moves WHERE m.day > attendanceDay]) AS following
  WHERE any(m IN moves WHERE m.day = attendanceDay AND sec.section_id IN [m.origin, m.destination])
     OR ((prior IS NULL OR prior.destination = sec.section_id) AND (following IS NULL OR following.origin = sec.section_id))
  RETURN true AS inAttendancePeriod
}
