-- Only after an *empty* authorization match, before reserve COMMIT.
-- Positive proof of a local suspension or loss of authority. Missing or
-- inconsistent identity, database/role or schema never returns a denial.
SELECT t.status<>'ACTIVE' OR c.status<>'ACTIVE' OR NOT p.active OR NOT b.active OR NOT r.active
       OR k.status<>'ACTIVE' OR k.revoked_at IS NOT NULL OR coalesce(k.expires_at<=clock_timestamp(),false)
       OR NOT ('invoices:read'=ANY(k.scopes) AND 'invoices:write'=ANY(k.scopes))
       OR a.status<>'ACTIVE' OR m.status<>'ACTIVE' OR app.status<>'ACTIVE'
       OR NOT g.active OR g.valid_until<=clock_timestamp() OR g.valid_from>clock_timestamp()
       OR NOT(g.operations @> ARRAY['transport','emit','read_own']) OR NOT(p.id=ANY(g.point_ids))
FROM fiscal_jobs j
JOIN fiscal_tls_orders o ON o.job_id=j.id AND o.route='SIMULATOR_TLS'
JOIN fiscal_documents d ON d.id=o.document_id AND d.company_id=o.company_id
    AND d.tenant_id=o.tenant_id AND d.origin_association_id=o.association_id
    AND d.environment='SANDBOX' AND d.type='INVOICE' AND d.clave=o.clave AND d.consecutive=$6
JOIN tenants t ON t.id=d.tenant_id AND t.slug IN ('ba08-lab-0','ba08-lab-1')
JOIN companies c ON c.id=d.company_id AND c.tenant_id=t.id
JOIN fiscal_issuance_points p ON p.id=d.issuance_point_id AND p.tenant_id=t.id AND p.company_id=c.id
    AND p.environment=d.environment AND p.branch_code||p.terminal_code=left(d.consecutive,8)
JOIN fiscal_branches b ON b.id=p.branch_id AND b.tenant_id=t.id AND b.company_id=c.id
    AND b.environment=d.environment AND b.code=p.branch_code
JOIN fiscal_terminals r ON r.id=p.terminal_id AND r.branch_id=b.id AND r.tenant_id=t.id
    AND r.company_id=c.id AND r.environment=d.environment AND r.code=p.terminal_code
JOIN api_keys k ON k.id=j.actor_id AND k.tenant_id=t.id AND k.environment='TEST'
    AND k.integration_profile='billing-consumer-v2'
JOIN fiscal_consumer_associations a ON a.id=o.association_id AND a.tenant_id=t.id
    AND a.environment=d.environment
JOIN fiscal_consumer_companies m ON m.id=a.consumer_company_id AND m.company_id=c.id AND m.tenant_id=t.id
JOIN fiscal_consumers app ON app.id=m.consumer_id AND app.tenant_id=t.id AND app.id=d.origin_consumer_id
JOIN fiscal_association_grants g ON g.association_id=a.id AND g.tenant_id=t.id
    AND g.company_id=c.id AND g.environment=d.environment
WHERE j.id=$1 AND j.actor_id=$2 AND d.id=$3 AND t.id=$4 AND c.id=$5 AND d.clave=$7
    AND current_user='vt06' AND current_database()='vt06' AND EXISTS (
      SELECT FROM _sqlx_migrations WHERE version=708 AND success AND
        encode(checksum,'hex')='d80fd5946c75630a90e2888f7761e20bdad093ece3c44d6d753a86790c7105498fd19b070606d49feab35e8fd30444ee')
LIMIT 2 FOR SHARE OF j,o,d,t,c,p,b,r,k,a,m,app,g
