// Short name, letterhead and email colour of TENANT-001 (ADR 0029, docs/TENANT_REGISTRY.md). Runs at every start,
// fills each field only where it is empty and only once (brand_text_filled_at), so later edits through the platform
// or profile API, including clearing a field, are never overwritten. Values come from admission-services output:
// offer letter PDF letterhead "IIEC SCHOOL" / "Admissions Office" (offer_letter_pdf.rs), short name "IIEC" from
// the offer email subject and signature (offer_letter.rs), email colour #16273b from branded_email.rs.
MATCH (t:Tenant {tenant_id:'TENANT-001'}) WHERE t.brand_text_filled_at IS NULL
SET t.short_name=coalesce(t.short_name, 'IIEC'),
  t.letterhead_lines=CASE WHEN size(coalesce(t.letterhead_lines, []))=0 THEN ['IIEC SCHOOL', 'Admissions Office']
    ELSE t.letterhead_lines END,
  t.email_colour=coalesce(t.email_colour, '#16273b'),
  t.brand_text_filled_at=datetime(), t.version=t.version+1, t.updated_at=datetime()
