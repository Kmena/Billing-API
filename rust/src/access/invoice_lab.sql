-- Only the isolated LAB clone. Lock the complete binding, commercial
-- ownership and point; reject multiple matches in the Rust caller.
SELECT g.tenant_id,g.consumer_id,g.association_id,p.id,g.version,
       jsonb_build_array(g.revisions,p.xmin::text,b.xmin::text,r.xmin::text,
                         k.xmin::text,t.xmin::text,c.xmin::text,f.xmin::text)
FROM billing_lab_grants g
JOIN tenants t ON t.id=g.tenant_id AND t.status='ACTIVE' AND t.slug IN ('ba08-lab-0','ba08-lab-1')
JOIN companies c ON c.tenant_id=g.tenant_id AND c.id=g.company_id AND c.status='ACTIVE'
JOIN api_keys k ON k.id=g.actor AND k.tenant_id=g.tenant_id AND k.environment='TEST'
    AND k.integration_profile='billing-consumer-v2' AND $4=ANY(k.scopes)
JOIN fiscal_association_grants f ON f.association_id=g.association_id AND f.tenant_id=g.tenant_id
    AND f.company_id=g.company_id AND f.environment=g.environment AND f.version=g.version
    AND ($5::boolean OR f.write_domain IS NOT NULL) AND f.active
JOIN fiscal_issuance_points p ON p.tenant_id=g.tenant_id AND p.company_id=g.company_id
    AND p.environment=g.environment AND p.active AND p.id=ANY(g.point_ids)
JOIN fiscal_branches b ON b.id=p.branch_id AND b.tenant_id=p.tenant_id AND b.company_id=p.company_id
    AND b.environment=p.environment AND b.code=p.branch_code AND b.active
JOIN fiscal_terminals r ON r.id=p.terminal_id AND r.branch_id=b.id AND r.tenant_id=p.tenant_id
    AND r.company_id=p.company_id AND r.environment=p.environment AND r.code=p.terminal_code AND r.active
WHERE current_user='vt06' AND current_database()='vt06'
  AND EXISTS (SELECT FROM _sqlx_migrations WHERE version=708 AND success
    AND encode(checksum,'hex')='d80fd5946c75630a90e2888f7761e20bdad093ece3c44d6d753a86790c7105498fd19b070606d49feab35e8fd30444ee')
  AND g.actor=$1 AND g.company_id=$2 AND g.environment='SANDBOX'
  AND CASE WHEN $5 THEN 'read_own'=ANY(g.operations) ELSE 'emit'=ANY(g.operations) END
  AND CASE WHEN $3::text IS NULL THEN p.is_default ELSE p.branch_code||p.terminal_code=$3 END
LIMIT 2 FOR SHARE OF g,k,t,c,f,p,b,r
