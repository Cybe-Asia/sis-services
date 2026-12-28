"""Uji kontrak graf SIS, Auth dan Parent dengan data buatan.
Jalankan dari root workspace melalui tools/heavy-build.sh python3 <skrip>.
Hanya membuat kontainer baru tanpa jaringan luar atau volume dari host.
"""
import re, sys, json, base64, subprocess as sp


from pathlib import Path


def read(service, p):
    root = Path('services') / (service + '-services') / 'src'
    if service == 'sis' and '--audit-sis' in sys.argv:
        root = Path('.worktrees/ai-learning-20261226/sis/src')
    return (root / p).read_text()


def sis(p): return read('sis', p)
def auth(p): return read('auth', p)
def raw(s):
    return re.sub(r'\\\n\s*','',s)
def const(s,name):
    return re.search(r'\bconst '+name+r': &str = "([^"]*)"',raw(s)).group(1)
def lit(s,start):
    x=raw(s).split(start,1)[1]
    return re.search('"([^"]+)"',x).group(1)
def fmt(s):return s.replace('{{','{').replace('}}','}')
repo=sis('repositories/sis_repository.rs')
ab=sis('repositories/sis_repository/admin_boundary.rs')
h=sis('enrolment_history/mod.rs')
period=fmt(lit(h.split('pub fn record(')[1],'format!(')).replace('{KEY}',const(h,'KEY'))
def enroll(src,kind):
    return fmt(lit(sis('enrollment_handover/enrolment.rs'),'format!(')).replace('{kind}',kind).replace('{}',period.replace('{source}',src))
importQ=fmt(lit(repo.split('pub async fn import_student(')[1],'query(&format!(')).replace('{}',enroll('import','bulk_import'))
refQ=lit(sis('bulk_import/repository.rs'),'Kind::Students => query(')
gref=lit(sis('bulk_import/repository.rs'),'Kind::Guardians => query(')
assert 'kind:\'bulk_import\'' in importQ and 'SISEnrolmentPeriod' in importQ
roster=fmt(lit(repo.split('pub async fn list_section_members(')[1],'query(&format!(')).replace('{CHILD}',const(ab,'CHILD'))
rule=re.search(r'CHILD.replace\("([^"]+)","([^"]+)"\)',ab)
child=const(ab,'CHILD').replace(rule[1],rule[2])
assert child!=const(ab,'CHILD')
guard=fmt(lit(ab,'let guarded=format!(')).replace('{child}',child).replace('{roster_match}','')
move=fmt(lit(repo.split('pub async fn assign_students(')[1],'query(&format!(')).replace('{}',period.replace('{source}','roster'))
bio=sis('student_biodata/repository.rs')
putGuardian=lit(bio.split('for (position, (id, g))')[1],'None => (')+re.search(r'"\{body\}( SET g\.full_name=[^"]+)"',bio)[1]
school=sis('school_portal/repository/mod.rs')
parent=lit(school,'const PARENT: &str = concat!(')+lit(school,'macro_rules! parent_eligible')+' '+const(school,'PARENT_SECTION')+' RETURN DISTINCT s.studentId AS child,sec.section_id AS section'
family=sis('learning_access/parent_binding.rs')
elig=auth('student_accounts/eligibility.cypher').strip()
eligible=elig+' RETURN e.student_id AS student'
accounts=auth('student_accounts/repository.rs')
current=const(accounts,'CURRENT')
parentpin=const(accounts,'PARENT_PIN')
prov=elig+'\n'+parentpin+'\n'+auth('student_accounts/provision.cypher')
bind=const(family,'FAMILY')+const(family,'BIND')
hand=sis('enrollment_handover/create.cypher').replace('/*ENROL*/',enroll('handover','admission_handover'))
# The prefix provides the variables supplied by the Admission flow. No offers or real payments.
prefix="""MATCH(u:User {id:$parent})-[:HAS_APPLICATION]->(l:Lead)-[:HAS_STUDENT]->(s:Student {studentId:$student})
MATCH (sec:Section {section_id:$section}), (school:School {school_id:$school})
WITH u,l,s,sec,school,null AS app,null AS o,null AS p,null AS actor """
queries=[]; wanted={}
base=dict(contacts=True,administrator=True,tenant='TEN-A',school='SCH-A',in_tenant='TEN-A',in_school='SCH-A',year='7',academic='2026',entry=2026,graduation=2031,subject='synthetic',actor='owner-test',section='A',now='2026-08-01T00:00:00Z',sub='P',parent='P')
if '--legacy-parent' in sys.argv:
    base.update(tenant='TENANT-001',in_tenant='TENANT-001')
def render(q,v):
    params={**base,**v}
    return re.sub(r'\$([A-Za-z_]\w*)',lambda m:json.dumps(params[m[1]],ensure_ascii=True),q.strip())
def add(q,**v): queries.append(render(q,v))
def metric(key,expected,q,what='count(*)',/,**v):
    assert key not in wanted
    wanted[key]=str(expected)
    add("CALL { "+q+" } RETURN 'METRIC:"+key+"=' + toString("+what+") AS metric",**v)
add("""CREATE (:School {tenant_id:$tenant,school_id:$school}),
(:User {id:'P',email:'family@example.test',role:'parent',tenantId:$tenant}),
(:User {id:'P2',email:'other@example.test',role:'parent',tenantId:$tenant})
WITH 1 AS x UNWIND ['A','B','C','OLD','CLOSED','OTHER'] AS name
CREATE (:Section {section_id:name,school_id:CASE name WHEN 'OTHER' THEN 'SCH-B' ELSE $school END,tenant_id:$tenant,
status:CASE name WHEN 'CLOSED' THEN 'closed' ELSE 'active' END,
year_group:CASE name WHEN 'C' THEN '8' ELSE '7' END,academic_year:CASE name WHEN 'OLD' THEN '2025' ELSE '2026' END,
academic_year_code:CASE name WHEN 'OLD' THEN 'ay25' ELSE 'ay26' END,name:name})""")
leadQ=lit(read('admission','repositories/student_repository.rs').split('pub async fn find_lead_id_for_student(')[1],'query(')
def csvrow(s,nisn=None):
    return {'class':'A','student':s,'permanent':'STU-'+s,'number':'TEST-'+s,'name':'Siswa Contoh','birth':'2014-03-02','nisn':nisn,'gender':None,'place':None,'import':'IMP-'+s,'audit':'aud-'+s}
def guardian(s,id):
    add(putGuardian,student=s,id=id,name='Wali Contoh',relationship='mother',phone1='080000000000',phone2=None,email='family@example.test',position=0 if id=='g1' else 1)
def admit(s):
    add("""MATCH (u:User {id:$parent}) CREATE (u)-[:HAS_APPLICATION]->(l:Lead {tenant_id:$tenant,lead_id:$student,status:'verified',email:u.email,otp_verified:true,parent_name:'Wali Uji'})-[:HAS_STUDENT]->(s:Student {studentId:$student,applicantStatus:'enrolment_paid',fullName:'Kontrol'}) CREATE (:SISEnrollmentHandover {version:0,student_id:$student})""",student=s)
    add(prefix+hand,student=s,permanent='STU-'+s,number='TEST-'+s,audit='aud-'+s,handover='HO-'+s,lead=s,application='app',offer='o',revision=1,payment='p',request='fixture')
def account(s):return dict(enrollment='STU-'+s,user='login-'+s,email='',emailProvided=False,actorKind='parent',actor='P')
def transfer(s,to):
    metric('move_'+s+'_'+to,1,guard,id=to,ids=[s])
    metric('written_'+s+'_'+to,1,move,'sum(assigned)',section_id=to,ids=[s])
def roster_test(key,kid,section,n=1):metric(key,n,roster,"sum(CASE WHEN applicantStudentId='"+kid+"' THEN 1 ELSE 0 END)",id=section)
def family_test(key,kid,section,n=1,sub='P'):metric(key,n,parent,"sum(CASE WHEN child='"+kid+"' AND section='"+section+"' THEN 1 ELSE 0 END)",sub=sub)

# The raw guardian insert below bypasses duplicate validation, which has separate Rust tests.
metric('csv_active_class',1,refQ,'sum(CASE WHEN open AND NOT taken THEN 1 ELSE 0 END)',**{'class':['A'],'school':['SCH-A'],'birth':['2014-03-02'],'name':['Siswa Contoh'],'nisn':['']})
metric('csv_closed_class',0,refQ,'sum(CASE WHEN open THEN 1 ELSE 0 END)',**{'class':['CLOSED'],'school':['SCH-A'],'birth':['2014-03-02'],'name':['Siswa Contoh'],'nisn':['']})
add(importQ,**csvrow('CSV'))
roster_test('imported_in_A','CSV','A')
metric('eligible_after_import',0,eligible,**account('CSV'))
metric('portal_after_import',0,parent)
metric('guardian_link_found',1,gref,'sum(size(students))',id=['CSV'],nisn=[''])
guardian('CSV','g1')
metric('admission_detail_import',0,leadQ,id='CSV')
metric('biodata_guardians',1,const(bio,'GUARDIANS'),student='CSV')
metric('roster_parent_blank',1,roster,"sum(CASE WHEN applicantStudentId='CSV' AND parentEmail='' AND parentName='' THEN 1 ELSE 0 END)",id='A')
metric('roster_guardian',1,roster,"sum(CASE WHEN applicantStudentId='CSV' AND guardianName IS NOT NULL THEN 1 ELSE 0 END)",id='A')
metric('roster_minimal',0,roster,"sum(CASE WHEN guardianName IS NOT NULL OR parentEmail<>'' THEN 1 ELSE 0 END)",id='A',administrator=False,contacts=False)
metric('parent_with_matching_guardian',0,parent)
metric('eligible_with_guardian',0,eligible,**account('CSV'))
metric('provision_with_guardian',0,prov,**account('CSV'))
metric('account_rows_after_guardian',0,"MATCH (a:AuthStudentAccount) RETURN a")
guardian('CSV','g2')
metric('fixture_two_raw_guardians',2,const(bio,'GUARDIANS'),student='CSV')
metric('reject_duplicate_preflight',1,refQ,'sum(CASE WHEN duplicate THEN 1 ELSE 0 END)',**{'class':['A'],'school':['SCH-A'],'birth':['2014-03-02'],'name':['Siswa Contoh'],'nisn':['']})
add(importQ,**csvrow('DUP'))
metric('spaced_duplicate_review',1,refQ,'sum(CASE WHEN duplicate THEN 1 ELSE 0 END)',**{'class':['A'],'school':['SCH-A'],'birth':['2014-03-02'],'name':['Siswa  Contoh'],'nisn':['']})
add(importQ,**{**csvrow('SPACED'),'name':'Siswa  Contoh'})
metric('spaced_duplicate_blocked',0,"MATCH(s:Student {studentId:'SPACED'}) RETURN s")
metric('identical_without_nisn',1,"MATCH(s:Student {fullName:'Siswa Contoh',dateOfBirth:'2014-03-02'})-[:ENROLLED_AS]->(e) RETURN DISTINCT e.student_number AS n")
metric('mixed_nisn_needs_review',1,refQ,'sum(CASE WHEN duplicate THEN 1 ELSE 0 END)',**{'class':['A'],'school':['SCH-A'],'birth':['2014-03-02'],'name':['Siswa Contoh'],'nisn':['0000000100']})
add(importQ,**csvrow('DUP-NUMBER','0000000100'))
metric('added_number_does_not_duplicate',0,"MATCH(s:Student {studentId:'DUP-NUMBER'}) RETURN s")
add(importQ,**{**csvrow('NISN1','0000000100'),'name':'Siswa Lain'})
metric('existing_nisn_guard',1,refQ,'sum(CASE WHEN taken THEN 1 ELSE 0 END)',**{'class':['A'],'school':['SCH-A'],'birth':['2014-03-02'],'name':['Siswa Contoh'],'nisn':['0000000100']})
add(importQ,**{**csvrow('NISN2','0000000100'),'name':'Siswa Lain'})
metric('existing_nisn_single_child',1,"MATCH (s:Student {nisn:'0000000100'}) RETURN s")
for target in ['OTHER','OLD','C','CLOSED']:
    metric('denied_'+target,0,guard,id=target,ids=['CSV'])
transfer('CSV','B')
roster_test('moved_csv_in_B','CSV','B')
roster_test('moved_csv_in_A','CSV','A',0)
metric('same_year_history',1,"MATCH(h:SISEnrolmentPeriod {student_id:'CSV'}) RETURN h")
metric('old_class_in_period',0,"MATCH(h:SISEnrolmentPeriod {student_id:'CSV',section_id:'A'}) RETURN h")
metric('csv_eligible_after_move',0,eligible,**account('CSV'))
# Synthetic control. No actual login request, password or password hash.
cred=auth("student_accounts/credentials.rs")
parts=re.findall(r'let eligible=format!\("([^"]+)"',cred)
assert len(parts)==2
# Real eligibility queries before checking the intended operation, password or session.
staff_check=fmt(parts[0].replace('{}',elig).replace('\\n','\n'))
parent_check=fmt(parts[1].replace('{}{}',elig+parentpin).replace('\\n','\n'))
admit('READY')
metric('admission_detail_control',1,leadQ,id='READY')
metric('eligible_before_move',1,eligible,**account('READY'))
family_test('parent_before_move','READY','A')
family_test('unrelated_family','READY','A',0,sub='P2')
metric('provision_before_move',1,prov,**account('READY'))
metric('binding_before_move',1,bind,student='READY',audit='binding-ready')
metric('pending_not_current',0,current,**account('READY'))
add("MATCH (a:AuthStudentAccount {user_id:'login-READY'}) SET a.status='ACTIVE',a.credential_version=1")
metric('active_precheck_before',1,current,**account('READY'))
metric('staff_credential_read_before',1,staff_check,**account("READY"))
write_grade=lit(repo.split('pub async fn upsert_grades_batch(')[1],'let q = query(')
read_grade=fmt(lit(repo.split('pub async fn list_grades_for_subject_term(')[1],'let q = query(&format!(')).replace('{CHILD}',const(ab,'CHILD'))
attendance_period=sis('repositories/sis_repository/attendance_period.cypher')
attendance_join=const(repo,'PARENT_ATTENDANCE')
att=lit(repo.split('pub async fn upsert_attendance_batch(')[1],'let q = query(').replace('/*ATTENDANCE_PERIOD*/',attendance_period)
subject_params=dict(section_id='A',ids=['READY'],by='teacher',term='S1',maxes=[100],notes=['note'])
for subject,score in [('science',72),('math',91)]:
    metric('write_'+subject,1,write_grade,'sum(n)',**subject_params,grade_subject=subject,scores=[score])
add(write_grade,**{**subject_params,'notes':[None]},grade_subject='science',scores=[74])
for subject,score in [('science',74),('math',91)]:
    metric('read_'+subject,score,read_grade,"sum(CASE WHEN applicantStudentId='READY' THEN score ELSE 0 END)",**subject_params,grade_subject=subject)
metric('grade_keep_notes',2,"MATCH (g:GradeEntry {applicant_student_id:'READY',notes:'note'}) RETURN g")
for n,status in [(['was ill'],'sick'),([None],'present')]:
    add(att,**{**subject_params,'notes':n},date='2026-02-02',statuses=[status])
metric('attendance_keep_notes',1,"MATCH (a:AttendanceRecord {applicant_student_id:'READY',status:'present',notes:'was ill'}) RETURN a")
# Known admission year is 2026. An older invalid row may predate the write guard.
def attendance_write(key,section,date,expected):
    metric(key,expected,att,'sum(n)',**{**subject_params,'section_id':section},date=date,statuses=['present'])
attendance_write('deny_before_entry','A','2025-09-01',0)
attendance_write('deny_after_school_year','A','2028-01-01',0)
add("CREATE (:AttendanceRecord {section_id:'A',applicant_student_id:'READY',status:'present',date:'2025-09-01'})")
transfer('READY','B')
for kind,count in [('grades',2),('attendance',1)]:
    stmt=fmt(lit(repo.split('pub async fn list_'+kind+'_for_parent(')[1],'let q = query(&format!('))
    stmt=stmt.replace('{}',parent.split(' '+const(school,'PARENT_SECTION'))[0]).replace('{PARENT_ATTENDANCE}',attendance_join).replace('/*ATTENDANCE_PERIOD*/',attendance_period)
    for who,want in [('P',count),('P2',0)]:
        metric(kind+'_prior_class_'+who,want,stmt,**{'sub':who,'lead_ids':['READY'],'from':'2026-01-01','to':'2026-12-01'})
def attendance_read(key,date,expected):
    metric(key,expected,stmt,**{'sub':'P','lead_ids':['READY'],'from':date,'to':date})
attendance_read('hide_before_entry','2025-09-01',0)
attendance_write('deny_destination_before_transfer','B','2026-07-31',0)
attendance_write('allow_destination_on_transfer','B','2026-08-01',1)
attendance_write('allow_destination_after_transfer','B','2026-08-15',1)
add("CREATE (:AttendanceRecord {section_id:'A',applicant_student_id:'READY',status:'present',date:'2026-08-15'})")
attendance_read('hide_origin_after_transfer','2026-08-15',1)
# Teacher roster query after authority checks. Never split a denied batch.
roll_call=fmt(lit(sis('school_portal/repository/teacher.rs').split('async fn attendance_write(')[1],'let scope = format!('))
roll_call="WITH {id:'synthetic-teacher'} AS t MATCH (sec:Section {section_id:'B'}) "+roll_call.replace('{ENROLLED}',const(school,'ENROLLED')).replace('{ATTENDANCE_PERIOD}',attendance_period)
def teacher_write(key,date,want,ids):
    metric(key,want,roll_call,ids=ids,date=date,statuses=['present']*len(ids),notes=['']*len(ids),arrived=['07:10']*len(ids),dismissed=['14:00']*len(ids),audit=key,actor_role='teacher')
teacher_write('teacher_denies_before_transfer','2026-07-31',0,['READY'])
teacher_write('teacher_denies_incomplete_roster','2026-08-16',0,['READY','UNRELATED'])
attendance_read('teacher_batch_atomic','2026-08-16',0)
teacher_write('teacher_allows_during_membership','2026-08-16',1,['READY'])
metric('staff_credential_read_after',1,staff_check,**account("READY"))
roster_test('moved_control_in_B','READY','B')
family_test('parent_after_move','READY','B')
metric('active_precheck_after',1,current,**account('READY'))
metric('eligible_for_account_management_after',1,eligible,**account('READY'))
metric('original_handover_in_A',1,"MATCH (h:SISEnrollmentHandover {student_id:'READY',section_id:'A'}) RETURN h")
base['now']='2026-09-01T00:00:00Z'
transfer('READY','A')
base['now']='2026-08-01T00:00:00Z'
attendance_read('returned_keeps_original_period','2026-02-02',1)
attendance_read('returned_excludes_gap','2026-08-15',1)
attendance_write('returned_cannot_backdate_into_gap','A','2026-08-15',0)
attendance_write('returned_may_mark_current','A','2026-09-02',1)
attendance_read('returned_sees_current','2026-09-02',1)
# Regression: the Admin form sends a null note when marking a new day late.
metric('admin_late_without_note',1,att,'sum(n)',**{**subject_params,'notes':[None]},date='2026-12-28',statuses=['late'])
metric('admin_late_persisted',1,"MATCH (a:AttendanceRecord {applicant_student_id:'READY',section_id:'A',date:'2026-12-28',status:'late'}) WHERE a.notes IS NULL RETURN a")
attendance_read('parent_sees_admin_late','2026-12-28',1)
arrival=lit(sis('school_portal/repository/parent.rs'),'let mut arrivals = graph.execute(query(&format!(')
arrival=arrival.replace('{PARENT}',parent.split(' '+const(school,'PARENT_SECTION'))[0]).replace('{PARENT_SECTION}',const(school,'PARENT_SECTION')).replace('{PARENT_ATTENDANCE}',attendance_join).replace('{ATTENDANCE_PERIOD}',attendance_period)
metric('arrival_old_class_preserved',1,arrival,"sum(CASE WHEN date='2026-08-16' AND arrived='07:10' AND dismissed='14:00' THEN 1 ELSE 0 END)")
metric('arrival_before_entry_hidden',0,arrival,"sum(CASE WHEN date='2025-09-01' THEN 1 ELSE 0 END)")
metric('arrival_other_parent_denied',0,arrival,sub='P2')
metric('eligible_when_returned',1,eligible,**account('READY'))
admit('WAIT')
metric('can_prepare_before_transfer',1,eligible,**account('WAIT'))
transfer('WAIT','B')
family_test('child_still_visible_in_B','WAIT','B')
metric('can_prepare_after_transfer',1,eligible,**account('WAIT'))
metric('provision_after_transfer',1,prov,**account('WAIT'))
metric('pending_after_transfer',1,"MATCH(a:AuthStudentAccount {enrolled_student_id:'STU-WAIT'}) RETURN a")
metric('family_overview_children',2,parent)
metric('family_account_catalog',2,elig.replace('student_id:$enrollment,','')+parentpin+' RETURN e.student_id AS child',actor='P')


# Third control: pending account linked before the move. No password is set.
admit('PENDING')
metric('provision_pending',1,prov,**account('PENDING'))
metric('bind_pending',1,bind,student='PENDING',audit='binding-pending')
metric('parent_activation_read_before',1,parent_check,**account('PENDING'))
transfer('PENDING','B')
family_test('pending_child_family_after_move','PENDING','B')
metric('pending_account_still_stored',1,"MATCH (a:AuthStudentAccount {enrolled_student_id:'STU-PENDING',status:'PENDING'}) RETURN a")
metric('parent_activation_read_after',1,parent_check,**account('PENDING'))
metric('staff_activation_read_after',1,staff_check,**account('PENDING'))
# Reference for new CSV to second school in same tenant. Original NISN is attached to the first school.
add("CREATE (:School {school_id:'SCH-B',tenant_id:$tenant})")
metric('destination_open_nisn_in_use',1,refQ,'sum(CASE WHEN open AND taken THEN 1 ELSE 0 END)',**{'class':['OTHER'],'school':['SCH-B'],'birth':['2014-03-02'],'name':['Siswa Contoh'],'nisn':['0000000100']})
add(importQ,**{**csvrow('SECOND','0000000100'),'in_school':'SCH-B','class':'OTHER'})
metric('no_second_enrollment',0,"MATCH (s:Student {nisn:'0000000100'})-[:ENROLLED_AS]->(e:EnrolledStudent {school_id:'SCH-B'}) RETURN e")
metric('pending_history_row',1,"MATCH (:EnrolledStudent {student_id:'STU-PENDING'})-[:HAS_SECTION_TRANSFER]->(m:SISSectionTransfer {previous_id:'A',section_id:'B'}) RETURN m")
add("MATCH (sec:Section {section_id:'B'}) SET sec.year_group='8'")
metric('changed_grade_rejected',0,eligible,**account("PENDING"))
add("MATCH (sec:Section {section_id:'B'}) SET sec.year_group='7'")
admit('NOEVIDENCE')
add("MATCH (e:EnrolledStudent {student_id:'STU-NOEVIDENCE'})-[r:ENROLLED_IN]->(old:Section),(sec:Section {section_id:'B'}) DELETE r CREATE (e)-[:ENROLLED_IN {assigned_at:datetime()}]->(sec)")
metric('unsupported_move_rejected',0,eligible,**account("NOEVIDENCE"))
admin_actor="MATCH(a:StaffMember {id:'admin'}) "
familycmd=admin_actor+auth('student_accounts/family.cypher')
exist=open('services/otp-services/src/repositories/family_recipient.cypher').read()
confirm=open('services/otp-services/src/repositories/confirm_family.cypher').read().replace('/*CURRENT_INVITATION*/',exist)
add("MATCH (s:Student {studentId:'CSV'}), (u:User {id:'P'}) SET s.biodata_version=1 CREATE (:StaffMember {id:'admin',roles:['school_admin'],schoolIds:[$school],tenantIds:[$tenant],membershipStatus:'ACTIVE'})")
invite=dict(guardian='g1',version=1,student='CSV',user='new',invite='FAMILY-A',cancel=False)
metric('guardian_stale',0,familycmd,**{**invite,'version':0})
metric('guardian_nomination',1,familycmd,**invite)
family_test('pending_no_access','CSV','B',0)
otp=dict(channel='email',identifier='family@example.test',userId='P',leadId='FAMILY-A',email='family@example.test',id='otp-test')
metric('eligible_for_otp',1,exist+' RETURN i.id AS id',**otp)
metric('no_otp_no_access',0,confirm,**otp)
add("CREATE (:ParentLoginChallenge {id:$id,userId:$userId,leadId:$leadId,tenantId:$tenant,purpose:'parent_login',email:$email,destination:$identifier,channel:$channel,delivered:true,isUsed:false,attempts:1,createdAt:datetime(),expiresAt:datetime()+duration('PT5M')})",**otp)
metric('other_user_refused',0,confirm,**{**otp,'userId':'P2'})
metric('other_tenant_refused',0,confirm,**{**otp,'tenant':'DENIED'})
metric('claim_otp',1,confirm,**otp)
metric('no_otp_replay',0,confirm,**otp)
family_test('confirmed_family','CSV','B')
family_test('no_other_family','CSV','B',0,sub='P2')
add("MATCH (u:User {id:$parent}) SET u.tenantId='ANOTHER-TENANT'")
metric('wrong_parent_tenant',0,eligible,**account('CSV'))
add("MATCH (u:User {id:$parent}) SET u.tenantId=$home",home=None if '--legacy-parent' in sys.argv else base['tenant'])
metric('eligibility_after_otp',1,eligible,**account('CSV'))
metric('provision_after_otp',1,prov,**account('CSV'))
metric('binding_after_otp',1,bind,student='CSV',audit='binding-csv')
metric('no_activation_without_credential',0,current,**account('CSV'))
candidates=fmt(lit(repo.split("pub async fn placement_candidates(")[1],'query(&format!(')).replace('{child}',child)
metric('candidate_for_other_section',1,candidates,"sum(CASE WHEN student='CSV' AND currentClass='B' THEN 1 ELSE 0 END)",id='A')
metric('not_candidate_same_class',0,candidates,"sum(CASE WHEN student='CSV' THEN 1 ELSE 0 END)",id='B')
def transfer_query(name):
    v=sis("repositories/sis_repository/transfers/"+name+".cypher")
    child=const(ab,'CHILD')
    if name=='accept':child=child.replace('sec.','origin.').replace('<>sec}', '<>origin}')
    return v.replace('/*CHILD*/',child).replace('/*PERIOD*/',period.replace('{source}','transfer')).replace("/*UNSCOPED*/","size(coalesce(source.schoolIds,[]))=0 AND origin.tenant_id IN CASE size(coalesce(source.tenantIds,[])) WHEN 0 THEN ['TENANT-001'] ELSE source.tenantIds END")
offer=transfer_query('offer')
accept=transfer_query('accept')
cancel=transfer_query('cancel')
add("MATCH (sa:School {school_id:$school}),(sb:School {school_id:'SCH-B'}) CREATE (sa)-[:BELONGS_TO_TENANT]->(t:Tenant {tenant_id:$tenant,status:'active'})<-[:BELONGS_TO_TENANT]-(sb)")
src=dict(student='CSV',actor='admin',section='B',destination='SCH-B',transfer='t1')
dst=dict(transfer='t1',actor='admin-b',section='OTHER',school='SCH-B',number='TEST-CSV')
metric('offer',1,offer,**src)
metric('cancel',1,cancel,**src)
metric('reject_cancelled',0,accept,**dst)
src['transfer']=dst['transfer']='t2'
metric('offer_again',1,offer,**src)
metric('wrong_number',0,accept,**{**dst,'number':'other'})
metric('must_have_second_approval',0,accept,**{**dst,'actor':'admin'})
metric('other_tenant',0,accept,**{**dst,'tenant':'unrelated'})
metric('wrong_target_school',0,accept,**{**dst,'school':'SCH-A','section':'A'})
roster_test('still_in_B_before_approval','CSV','B')
add("MATCH (a:AuthStudentAccount {user_id:'login-CSV'}) SET a.status='ACTIVE',a.credential_version=1")
metric('active_in_source',1,current,**account('CSV'))
metric('accept',1,accept,**dst)
metric('no_replay',0,accept,**dst)
metric('no_old_session',0,current,**account('CSV'))
metric('source_no_eligibility',0,eligible,**account('CSV'))
roster_test('source_no_roster','CSV','B',0)
roster_test('destination_roster','CSV','OTHER')
family_test('parent_after_school_change','CSV','OTHER')
moved={**account('CSV'),'school':'SCH-B'}
metric('eligible_at_destination',1,eligible,**moved)
metric('reprepare_at_destination',1,prov,**moved)
metric('reprepare_retry',1,prov,**moved)
metric('reactivation_required',0,current,**moved)
metric('only_one_account',1,"MATCH(a:AuthStudentAccount {user_id:'login-CSV',school_id:'SCH-B',credential_version:1,status:'PENDING'}) RETURN a")
metric('one_permanent_identity',1,"MATCH(:Student {studentId:'CSV'})-[:ENROLLED_AS]->(e:EnrolledStudent) RETURN e")
metric('history_remains',2,"MATCH(h:SISEnrolmentPeriod {student_id:'CSV'}) RETURN h")
metric('same_student_number',1,"MATCH(e:EnrolledStudent {student_number:'TEST-CSV',school_id:'SCH-B'}) RETURN e")
metric('transfer_audited',1,"MATCH(m:SISSchoolTransfer {id:'t2',status:'ACCEPTED'}) WHERE m.source_actor<>m.destination_actor RETURN m")
adminexpr=re.search(r'const ACCOUNT_ADMIN: &str = concat!\("([^"]+)", home_tenants_cypher!\("a"\), "([^"]+)"',accounts)
admin_guard=adminexpr[1]+"CASE size(coalesce(a.tenantIds,[])) WHEN 0 THEN ['TENANT-001'] ELSE a.tenantIds END"+adminexpr[2]
metric('scoped_actor',1,admin_guard+' RETURN a',actor='admin')
metric('scope_denied',0,admin_guard+' RETURN a',actor='admin',school='SCH-B')
metric('tenant_denied',0,admin_guard+' RETURN a',actor='admin',tenant='other')
add("MATCH(a:StaffMember {id:'admin'}) SET a.schoolIds=[]")
metric('unscoped_admin_denied',0,admin_guard+' RETURN a',actor='admin')
add("MATCH(a:StaffMember {id:'admin'}) SET a.schoolIds=['SCH-B']")
history="MATCH(s:Student {studentId:$student}) OPTIONAL MATCH (l:Lead)-[:HAS_STUDENT]->(s) WITH s,collect(DISTINCT l) AS leads RETURN s.studentId AS id"+const(bio,'HISTORY')
metric('verified_guardian',1,history,"sum(CASE WHEN verified='g1' AND family_id='FAMILY-A' THEN 1 ELSE 0 END)",student='CSV',school='SCH-B')
metric('accepted_school_transfer_visible',1,history,"sum(size([m IN transfers WHERE m[1]='SCH-A' AND m[2]='OTHER']))",student='CSV',school='SCH-B')
metric('school_transfer_hidden_from_old_profile',0,history,"sum(size(transfers))",student='CSV',school='SCH-A')
metric('profile_transfer',2,history,"sum(size(transfers))",student='READY')
revoke=admin_guard+' '+auth('student_accounts/revoke_family.cypher')
args=dict(actor='admin',student='CSV',guardian='g1',school='SCH-B',revoke='FAMILY-A',version=1)
metric('cannot_revoke_wrong_guardian',0,revoke,**{**args,'guardian':'g2'})
metric('cannot_revoke_admission',0,revoke,**{**args,'student':'READY','revoke':'READY'})
add("MATCH (a:AuthStudentAccount {user_id:'login-CSV'}) SET a.status='ACTIVE',a.credential_version=2")
metric('new_credential_active',1,current,**moved)
metric('revoke_family',1,revoke,**args)
family_test('revoked_no_access','CSV','OTHER',0)
metric('no_login_after_revoke',0,current,**moved)
metric('no_eligibility_after_revoke',0,eligible,**moved)
metric('cannot_reuse_revocation',0,revoke,**args)
family_test('admission_sibling_still_visible','READY','A')
add("MATCH(g:Guardian {guardian_id:'g1'}) SET g.email='new@example.test'")
metric('new_user_invitation',1,admin_guard+' '+auth('student_accounts/family.cypher'),**{**args,'user':'P3','invite':'FAMILY-NEW','cancel':False})
metric('dormant_user_no_child',0,parent,sub='P3')
metric('cancel_invite',1,admin_guard+' '+auth('student_accounts/family.cypher'),**{**args,'user':'P3','invite':'FAMILY-NEW','cancel':True})
metric('cancel_prevents_challenge',0,exist+' RETURN i.id AS id',channel='email',identifier='new@example.test')
cor=sis('school_portal/assessment_grades/repository.rs')
create_grade=lit(cor,'tx.run(query(')
replace_grade=lit(cor,'let mut saved = tx.execute(query(')
grade_data=dict(student='READY',actor_role='teacher',actor='teacher1',section='A',key='I1',source='rev1',term='term1',payload='{}',record='A|grade|old',audit='A1',published='{}')
add(create_grade,**grade_data)
replace_data={**grade_data,'previous':'rev1','archive':'I1-superseded','id':'new','event':'corr','role':'teacher','reason':'reassessment'}
metric('grade_correction',1,replace_grade,'sum(count)',**replace_data)
metric('stale_correction_cannot_repeat',0,replace_grade,'sum(count)',**replace_data)
add(create_grade,**{**grade_data,'source':'rev2','record':'A|grade|new','audit':'A2'})
metric('one_current_grade',1,"MATCH(r:SchoolPublishedRecord {kind:'grade'}) WHERE r.superseded_by IS NULL AND r.key='A|grade|new' RETURN r")
metric('one_archived_grade',1,"MATCH(r:SchoolPublishedRecord {key:'A|grade|old',superseded_by:'new'}) RETURN r")
metric('correction_audit',1,"MATCH(a:SchoolPortalAudit {kind:'assessment_grade_correction',reason:'reassessment',previous_record:'A|grade|old'}) RETURN a")
# Embedded DB inside a throwaway container. No ports, mounts, or DB server.
program="""
import java.nio.file.*;
import java.io.*;
import java.util.Base64;
import org.neo4j.dbms.api.*;
import org.neo4j.graphdb.*;
import org.neo4j.configuration.GraphDatabaseSettings;
class Probe {
 public static void main(String[] args) throws Exception {
   var service = new DatabaseManagementServiceBuilder(java.nio.file.Path.of("/tmp/synthetic-school"))
        .setConfig(GraphDatabaseSettings.pagecache_memory, 67108864L).build();
   try {
     var database=service.database("neo4j");
     var input=new BufferedReader(new InputStreamReader(System.in));
     int n=0; String row;
     while((row=input.readLine())!=null){
       n++;
       String q=new String(Base64.getDecoder().decode(row),"UTF-8");
       try(var tx=database.beginTx()){
         try(var rs=tx.execute(q)){
           while(rs.hasNext()){
              var answer=rs.next();
              if(answer.containsKey("metric"))System.out.println(answer.get("metric"));
           }
         }
         tx.commit();
       }catch(Exception e){System.err.println("Statement "+n+" "+e.getMessage());throw e;}
     }
   } finally {service.shutdown();}
 }
}
"""
def b(s):return base64.b64encode(s.encode()).decode()
def main():
    if '--check-source' in sys.argv:
        print('Ready:',len(queries),'statements',len(wanted),'checks')
        return
    image='neo4j:5.15' if '--staging-neo4j' in sys.argv else 'neo4j:5.26-community'
    shell='echo '+b(program)+' | base64 -d > /tmp/Probe.java && exec java -Xmx460m -XX:ActiveProcessorCount=2 -cp "/var/lib/neo4j/lib/*" /tmp/Probe.java'
    result=sp.run(['docker','run','--pull=never','--rm','--network','none','--label','cybe.task=ds-audit-fix','--cpus','2','--memory','1250m','-i','--entrypoint','/bin/bash',image,'-c',shell],input=''.join(b(q)+'\n' for q in queries),text=True,capture_output=True,timeout=140)
    got=dict(re.findall(r'METRIC:([a-z0-9_A-Z]+)=([0-9]+)',result.stdout))
    for k,v in wanted.items():
        if k in got:print('OK' if got[k]==v else 'DIFF',k,got[k], 'expected',v)
    print('MATCHED',sum(got.get(k)==v for k,v in wanted.items()),'/',len(wanted))
    if result.returncode:
        at = result.stderr.find('Statement ')
        print(result.stderr[at:at+2200] if at>=0 else result.stderr[-1600:])
        raise SystemExit(2)
    if got!=wanted:raise SystemExit(1)
if __name__=='__main__':main()
