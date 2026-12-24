INSERT INTO tenants (id,name,slug,updated_at)
VALUES ('11111111-0000-4000-a000-000000000001','Synthetic A','synthetic-a',now()),
       ('22222222-0000-4000-a000-000000000001','Synthetic B','synthetic-b',now());

INSERT INTO companies (id,tenant_id,legal_name,identification_type,identification_number,
    hacienda_verification_status,hacienda_verified_at,hacienda_tax_situation,updated_at)
SELECT id::uuid,'11111111-0000-4000-a000-000000000001','Synthetic','JURIDICA',number,
    'VERIFIED',now(),'Inscrito',now()
FROM (VALUES ('aaaaaaaa-0000-4000-a000-000000000001','3101000001'),
             ('bbbbbbbb-0000-4000-a000-000000000001','3101000002')) c(id,number);

INSERT INTO company_economic_activities (id,tenant_id,company_id,code,description,hacienda_status,
    verified_at,last_seen_at,verification_source,updated_at)
SELECT gen_random_uuid(),tenant_id,id,'9609.0','Synthetic','A',now(),now(),'HACIENDA_FE_AE',now() FROM companies;

INSERT INTO company_fiscal_profiles (id,tenant_id,company_id,province,canton,district,otras_senas,
    email,default_economic_activity_id,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,'1','01','02','Dirección sintética',
    'lab@example.invalid',id,now() FROM company_economic_activities;

INSERT INTO fiscal_branches (id,tenant_id,company_id,environment,code,name,updated_at)
SELECT gen_random_uuid(),tenant_id,id,env::"HaciendaEnvironment",'001','Synthetic',now()
FROM companies CROSS JOIN (VALUES ('SANDBOX'),('PRODUCTION')) e(env);

INSERT INTO fiscal_terminals (id,tenant_id,company_id,branch_id,environment,code,name,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,id,environment,'00001','Synthetic',now() FROM fiscal_branches;

INSERT INTO fiscal_issuance_points (id,tenant_id,company_id,environment,branch_code,terminal_code,
    branch_id,terminal_id,is_default,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,environment,'001',code,branch_id,id,true,now() FROM fiscal_terminals;

INSERT INTO fiscal_sequences (id,tenant_id,company_id,environment,branch_code,terminal_code,
    document_type,next_value,last_assigned,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,environment,branch_code,terminal_code,
    'INVOICE',7,6,now() FROM fiscal_issuance_points;

INSERT INTO hacienda_connections (id,tenant_id,company_id,environment,status,secret_reference,
    last_validated_at,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,environment,'CONNECTED',
    'hacienda-conn/'||company_id||'/'||environment,now(),now() FROM fiscal_issuance_points;

INSERT INTO fiscal_signing_certificates (id,tenant_id,company_id,environment,certificate_type,
    certificate_secret_reference,password_secret_reference,fingerprint_sha256,valid_from,valid_to,
    active_from,extracted_identity_number,extracted_identity_type,updated_at)
SELECT gen_random_uuid(),c.tenant_id,c.id,p.environment,'HACIENDA_CRYPTOGRAPHIC_KEY',
    'fiscal-certs/'||c.id||'/'||lower(p.environment::text)||'/cert-'||repeat('a',64),
    'fiscal-certs/'||c.id||'/'||lower(p.environment::text)||'/pin-'||repeat('a',64),
    repeat('a',64),now()-interval '1 day',now()+interval '1 day',now(),c.identification_number,'02',now()
FROM companies c JOIN fiscal_issuance_points p ON p.company_id = c.id;
