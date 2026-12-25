-- Identity and amounts only. No assertion of signature or XSD validity.
WITH invoice AS (
 SELECT f.* FROM XMLTABLE(
 XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/facturaElectronica' AS fe),
 '/fe:FacturaElectronica[count(fe:Clave)=1 and count(fe:Emisor)=1 and count(fe:Emisor/fe:Identificacion)=1
    and count(fe:Emisor/fe:Identificacion/fe:Tipo)=1 and count(fe:Emisor/fe:Identificacion/fe:Numero)=1
    and count(fe:Receptor)=1 and count(fe:Receptor/fe:Identificacion)=1
    and count(fe:Receptor/fe:Identificacion/fe:Tipo)=1 and count(fe:Receptor/fe:Identificacion/fe:Numero)=1
    and count(fe:ResumenFactura)=1 and count(fe:ResumenFactura/fe:TotalComprobante)=1
    and count(fe:ResumenFactura/fe:TotalImpuesto)<=1
    and not(fe:ResumenFactura/fe:TotalImpuesto[count(node())!=1 or not(text())])]'
 PASSING CASE WHEN xml_is_well_formed_document($1) THEN xmlparse(document $1) END
 COLUMNS
    invoice_key text PATH 'fe:Clave[count(node())=1]/text()',
    seller text PATH 'fe:Emisor/fe:Identificacion/fe:Numero[count(node())=1]/text()',
    seller_type text PATH 'fe:Emisor/fe:Identificacion/fe:Tipo[count(node())=1]/text()',
    buyer text PATH 'fe:Receptor/fe:Identificacion/fe:Numero[count(node())=1]/text()',
    buyer_type text PATH 'fe:Receptor/fe:Identificacion/fe:Tipo[count(node())=1]/text()',
    total text PATH 'fe:ResumenFactura/fe:TotalComprobante[count(node())=1]/text()',
    tax text PATH 'fe:ResumenFactura/fe:TotalImpuesto'
 ) f
), acceptance AS (
 SELECT m.* FROM XMLTABLE(
 XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda' AS h),
 '/h:MensajeHacienda[count(h:Clave)=1 and count(h:Mensaje)=1 and count(h:NumeroCedulaEmisor)=1
    and count(h:NumeroCedulaReceptor)=1 and count(h:TotalFactura)=1 and count(h:MontoTotalImpuesto)<=1
    and not(h:MontoTotalImpuesto[count(node())!=1 or not(text())])
    and count(h:TipoIdentificacionEmisor)<=1 and count(h:TipoIdentificacionReceptor)<=1
    and not(h:TipoIdentificacionEmisor[count(node())!=1 or not(text())])
    and not(h:TipoIdentificacionReceptor[count(node())!=1 or not(text())])]'
 PASSING CASE WHEN xml_is_well_formed_document($2) THEN xmlparse(document $2) END
 COLUMNS
    invoice_key text PATH 'h:Clave[count(node())=1]/text()',
    seller text PATH 'h:NumeroCedulaEmisor[count(node())=1]/text()',
    seller_type text PATH 'h:TipoIdentificacionEmisor/text()',
    buyer text PATH 'h:NumeroCedulaReceptor[count(node())=1]/text()',
    buyer_type text PATH 'h:TipoIdentificacionReceptor/text()',
    message text PATH 'h:Mensaje[count(node())=1]/text()',
    total text PATH 'h:TotalFactura[count(node())=1]/text()',
    tax text PATH 'h:MontoTotalImpuesto'
 ) m
)
SELECT f.invoice_key,f.seller,f.seller_type,f.buyer,f.buyer_type,f.total,coalesce(f.tax,'0') AS tax
FROM invoice f JOIN acceptance m ON m.invoice_key=f.invoice_key
JOIN companies c ON c.id=$3 AND c.tenant_id=$4 AND c.identification_number=f.buyer
WHERE m.message='1' AND f.invoice_key ~ '^506[0-9]{26}01[0-9]{19}$'
 AND CASE f.seller_type WHEN '01' THEN f.seller ~ '^[1-9][0-9]{8}$'
    WHEN '02' THEN f.seller ~ '^[0-9]{10}$' WHEN '03' THEN f.seller ~ '^[1-9][0-9]{10,11}$'
    WHEN '04' THEN f.seller ~ '^[0-9]{10}$' ELSE false END
 AND (m.seller_type IS NULL OR m.seller_type=f.seller_type)
 AND (m.buyer_type IS NULL OR m.buyer_type=f.buyer_type)
 AND m.seller ~ '^[0-9]{9,12}$' AND m.buyer ~ '^[0-9]{9,12}$'
 AND substr(f.invoice_key,10,12)=lpad(f.seller,12,'0')
 AND lpad(m.seller,12,'0')=lpad(f.seller,12,'0') AND lpad(m.buyer,12,'0')=lpad(f.buyer,12,'0')
 AND CASE WHEN f.total ~ '^[0-9]{1,13}([.][0-9]{1,5})?$' AND m.total ~ '^[0-9]{1,13}([.][0-9]{1,5})?$'
  AND coalesce(f.tax,'0') ~ '^[0-9]{1,13}([.][0-9]{1,5})?$' AND coalesce(m.tax,'0') ~ '^[0-9]{1,13}([.][0-9]{1,5})?$'
 THEN f.total::numeric=m.total::numeric AND coalesce(f.tax,'0')::numeric=coalesce(m.tax,'0')::numeric END
