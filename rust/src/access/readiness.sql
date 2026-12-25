-- Evaluate only after authorization. The public projection is built in
-- Rust; references are private inputs to the secret provider.
-- String.trim() in v1 uses ECMAScript WhiteSpace and LineTerminator,
-- independently of the database locale. JS length counts UTF-16 units.
WITH v1 AS (
    SELECT U&'\0009\000A\000B\000C\000D\0020\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000\FEFF' AS whitespace,
        U&'[\+010000-\+10FFFF]' AS supplementary
), profile AS (
    SELECT id, default_economic_activity_id, phone_country_code, phone_number,
        btrim(province, whitespace) AS province, btrim(canton, whitespace) AS canton,
        btrim(district, whitespace) AS district, btrim(email, whitespace) AS email,
        length(regexp_replace(btrim(otras_senas, whitespace) COLLATE "C", supplementary, 'xx', 'g')) AS address_length,
        length(regexp_replace(btrim(barrio, whitespace) COLLATE "C", supplementary, 'xx', 'g')) AS barrio_length
    FROM company_fiscal_profiles CROSS JOIN v1 WHERE tenant_id = $2 AND company_id = $1
), issuer AS (
    SELECT id, tenant_id, identification_number, hacienda_verification_status,
        hacienda_verified_at, hacienda_tax_situation, hacienda_moroso, hacienda_omiso,
        CASE identification_type WHEN 'FISICA' THEN '01' WHEN 'JURIDICA' THEN '02'
            WHEN 'DIMEX' THEN '03' WHEN 'NITE' THEN '04' END AS identity_type,
        timezone('UTC', statement_timestamp()) AS checked
    FROM companies WHERE id = $1 AND tenant_id = $2
), activity AS (
    SELECT id, hacienda_status = 'A' AND billing_enabled
        AND verification_source = 'HACIENDA_FE_AE' AND btrim(code, whitespace) <> '' AS eligible
    FROM company_economic_activities CROSS JOIN v1 WHERE tenant_id = $2 AND company_id = $1
)
SELECT
    array_remove(ARRAY[
        CASE WHEN p.id IS NULL THEN 'FISCAL_PROFILE_MISSING'
             WHEN p.province !~ '^[1-9]$' OR p.canton !~ '^[0-9]{2}$' OR p.canton = '00'
               OR p.district !~ '^[0-9]{2}$' OR p.district = '00'
               OR p.address_length NOT BETWEEN 5 AND 250 OR p.barrio_length NOT BETWEEN 5 AND 50
               OR length(p.email) > 160
               OR p.email COLLATE "C" !~ '^\w+([-+.'']\w+)*@\w+([-.]\w+)*[.]\w+([-.]\w+)*$'
               OR (p.phone_number IS NULL) <> (p.phone_country_code IS NULL)
               OR p.phone_country_code !~ '^[0-9]{1,3}$' OR p.phone_number !~ '^[0-9]{3,20}$'
             THEN 'COMPANY_FISCAL_PROFILE_INCOMPLETE' END,
        CASE WHEN i.hacienda_verification_status IS DISTINCT FROM 'VERIFIED'
                  OR i.hacienda_verified_at IS NULL THEN 'TAXPAYER_VALIDATION_MISSING'
             WHEN i.hacienda_tax_situation IS DISTINCT FROM 'Inscrito' THEN 'TAXPAYER_NOT_ACTIVE' END,
        CASE WHEN NOT CASE i.identity_type
            WHEN '01' THEN i.identification_number ~ '^[0-9]{9}$'
            WHEN '02' THEN i.identification_number ~ '^[0-9]{10}$'
            WHEN '03' THEN i.identification_number ~ '^[0-9]{11,12}$'
            WHEN '04' THEN i.identification_number ~ '^[0-9]{10}$'
            ELSE false END THEN 'TAXPAYER_IDENTITY_MISMATCH' END,
        CASE WHEN NOT EXISTS (SELECT 1 FROM activity) THEN 'ECONOMIC_ACTIVITY_MISSING' END,
        CASE WHEN p.default_economic_activity_id IS NULL AND
               (SELECT count(*) FROM activity WHERE eligible) <> 1
               THEN 'DEFAULT_ECONOMIC_ACTIVITY_MISSING'
             WHEN p.default_economic_activity_id IS NOT NULL AND NOT EXISTS
               (SELECT 1 FROM activity WHERE id = p.default_economic_activity_id AND eligible)
               THEN 'DEFAULT_ECONOMIC_ACTIVITY_INVALID' END,
        CASE WHEN h.id IS NULL THEN 'HACIENDA_CONNECTION_MISSING' END,
        CASE WHEN cert.id IS NULL THEN 'ACTIVE_CERTIFICATE_MISSING'
             WHEN cert.valid_from IS NULL OR cert.valid_to IS NULL THEN 'CERTIFICATE_VALIDITY_UNVERIFIED'
             WHEN cert.valid_to <= i.checked THEN 'CERTIFICATE_EXPIRED'
             WHEN cert.valid_from > i.checked OR cert.active_from > i.checked THEN 'CERTIFICATE_NOT_YET_VALID'
             WHEN cert.replaced_by_id IS NOT NULL THEN 'ACTIVE_CERTIFICATE_MISSING' END,
        CASE WHEN cert.id IS NOT NULL THEN CASE
             WHEN nullif(trim(cert.extracted_identity_number),'') IS NULL
               OR nullif(trim(cert.extracted_identity_type),'') IS NULL THEN 'CERTIFICATE_IDENTITY_UNVERIFIED'
             WHEN trim(cert.extracted_identity_number) <> i.identification_number
               OR cert.extracted_identity_type <> i.identity_type THEN 'CERTIFICATE_IDENTITY_MISMATCH' END END,
        CASE WHEN pt.id IS NULL OR pt.branch_code !~ '^[0-9]{3}$' OR pt.terminal_code !~ '^[0-9]{5}$'
               OR (pt.branch_id IS NOT NULL AND b.id IS NULL)
               OR (pt.terminal_id IS NOT NULL AND t.id IS NULL)
               OR (pt.branch_id IS NULL) <> (pt.terminal_id IS NULL)
             THEN 'ISSUANCE_POINT_MISSING' END,
        CASE WHEN s.id IS NULL THEN 'FISCAL_SEQUENCE_NOT_FOUND'
             WHEN s.next_value > 9999999999 THEN 'FISCAL_SEQUENCE_EXHAUSTED'
             WHEN s.next_value < 1 OR s.last_assigned < 0 OR s.last_assigned <> s.next_value - 1
             THEN 'FISCAL_SEQUENCE_INVALID' END
    ], NULL) AS blockers,
    -- A failed lookup may leave the previous verification's flags and date.
    CASE WHEN i.hacienda_verification_status = 'VERIFIED' THEN array_remove(ARRAY[
        CASE WHEN i.hacienda_moroso THEN 'TAXPAYER_MOROSO' END,
        CASE WHEN i.hacienda_omiso THEN 'TAXPAYER_OMISO' END,
        CASE WHEN i.hacienda_verified_at < i.checked - interval '30 days'
             THEN 'ECONOMIC_ACTIVITY_VERIFICATION_STALE' END
    ], NULL) ELSE ARRAY[]::text[] END AS warnings,
    to_char(i.checked,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS checked_at,
    CASE WHEN h.status = 'CONNECTED' THEN h.secret_reference END AS credentials,
    h.id AS connection_id, h.updated_at::text AS connection_version,
    cert.id AS certificate_id, cert.fingerprint_sha256, cert.certificate_secret_reference,
    cert.password_secret_reference
FROM issuer i
LEFT JOIN profile p ON true
LEFT JOIN hacienda_connections h ON h.tenant_id = i.tenant_id AND h.company_id = i.id
    AND h.environment::text = $3
LEFT JOIN fiscal_signing_certificates cert ON cert.tenant_id = i.tenant_id AND cert.company_id = i.id
    AND cert.environment::text = $3 AND cert.status = 'ACTIVE'
LEFT JOIN fiscal_issuance_points pt ON pt.tenant_id = i.tenant_id AND pt.company_id = i.id
    AND pt.environment::text = $3 AND pt.active
    AND CASE WHEN nullif(current_setting('billing.point',true),'') IS NULL THEN pt.is_default
        ELSE pt.id::text=current_setting('billing.point',true) END
LEFT JOIN fiscal_branches b ON b.id = pt.branch_id AND b.tenant_id = i.tenant_id
    AND b.company_id = i.id AND b.environment = pt.environment AND b.active AND b.code = pt.branch_code
LEFT JOIN fiscal_terminals t ON t.id = pt.terminal_id AND t.branch_id = b.id AND t.tenant_id = i.tenant_id
    AND t.company_id = i.id AND t.environment = pt.environment AND t.active AND t.code = pt.terminal_code
LEFT JOIN {sequence_table} s ON s.tenant_id = i.tenant_id AND s.company_id = i.id
    AND s.environment = pt.environment AND s.branch_code = pt.branch_code
    AND s.terminal_code = pt.terminal_code AND s.document_type::text = $4
