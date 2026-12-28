-- Emit exactly the signed identity. The first two party codes on a
-- MensajeReceptor are supplied by the already verified supplier invoice.
SELECT jsonb_build_object('clave',clave,'fecha',CASE WHEN $7::boolean THEN issued ELSE to_char(issued::timestamptz AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') END,
    'emisor',jsonb_build_object('tipoIdentificacion',coalesce(seller_type,$4),'numeroIdentificacion',seller),
    'receptor',jsonb_build_object('tipoIdentificacion',coalesce(buyer_type,$5),'numeroIdentificacion',buyer))
FROM XMLTABLE('/*' PASSING XMLPARSE(DOCUMENT $1) COLUMNS
    clave text PATH '*[local-name()="Clave"]',
    issued text PATH '*[local-name()="FechaEmision" or local-name()="FechaEmisionDoc"]',
    sequence text PATH '*[local-name()="NumeroConsecutivo" or local-name()="NumeroConsecutivoReceptor"]',
    seller text PATH '*[local-name()="Emisor"]/*[local-name()="Identificacion"]/*[local-name()="Numero"] | *[local-name()="NumeroCedulaEmisor"]',
    seller_type text PATH '*[local-name()="Emisor"]/*[local-name()="Identificacion"]/*[local-name()="Tipo"]',
    buyer text PATH '*[local-name()="Receptor"]/*[local-name()="Identificacion"]/*[local-name()="Numero"] | *[local-name()="NumeroCedulaReceptor"]',
    buyer_type text PATH '*[local-name()="Receptor"]/*[local-name()="Identificacion"]/*[local-name()="Tipo"]'
) x
WHERE clave=$2 AND sequence=$3 AND issued IS NOT NULL AND seller IS NOT NULL
 AND coalesce(seller_type,$4) IS NOT NULL
 AND ((buyer IS NOT NULL AND coalesce(buyer_type,$5) IS NOT NULL)
      OR (substr(sequence,9,2)='04' AND buyer IS NULL AND buyer_type IS NULL AND $4::text IS NULL))
 AND EXISTS(SELECT FROM companies c WHERE c.id=$6 AND c.status='ACTIVE'
   AND c.identification_number=CASE WHEN $4::text IS NULL THEN seller ELSE buyer END)
