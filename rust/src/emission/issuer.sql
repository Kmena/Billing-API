SELECT jsonb_build_object(
 'legalName',c.legal_name,'tradeName',c.trade_name,'identificationType',c.identification_type,
 'identificationNumber',c.identification_number,'codigoActividad',a.code,
 'proveedorSistemas',p.proveedor_sistemas,'provincia',p.province,'canton',p.canton,
 'distrito',p.district,'barrio',p.barrio,'otrasSenas',p.otras_senas,
 'email',p.email,'phoneCountryCode',p.phone_country_code,'phoneNumber',p.phone_number)
FROM companies c
JOIN company_fiscal_profiles p ON p.company_id=c.id AND p.tenant_id=c.tenant_id
JOIN company_economic_activities a ON a.company_id=c.id AND a.tenant_id=c.tenant_id
 AND a.billing_enabled AND a.hacienda_status='A' AND a.verification_source='HACIENDA_FE_AE'
 AND btrim(a.code, U&'\0009\000A\000B\000C\000D\0020\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000\FEFF') <> ''
 AND (p.default_economic_activity_id=a.id OR p.default_economic_activity_id IS NULL)
WHERE c.id=$1 AND c.tenant_id=$2
FOR SHARE OF a,p
