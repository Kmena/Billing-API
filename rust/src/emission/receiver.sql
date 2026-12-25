-- Identity and amounts only. No assertion of signature or XSD validity.
WITH invoice AS (
 SELECT f.* FROM XMLTABLE(
 XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/facturaElectronica' AS fe),
 '/fe:FacturaElectronica[count(fe:Clave)=1 and count(fe:Emisor)=1 and count(fe:Emisor/fe:Identificacion)=1
    and count(fe:Emisor/fe:Identificacion/fe:Numero)=1 and count(fe:Receptor)=1 and count(fe:Receptor/fe:Identificacion)=1
    and count(fe:Receptor/fe:Identificacion/fe:Numero)=1 and count(fe:ResumenFactura)=1
    and count(fe:ResumenFactura/fe:TotalComprobante)=1 and count(fe:ResumenFactura/fe:TotalImpuesto)<=1]'
 PASSING CASE WHEN xml_is_well_formed_document($1) THEN xmlparse(document $1) END
 COLUMNS
    invoice_key text PATH 'fe:Clave[count(node())=1]/text()',
    seller text PATH 'fe:Emisor/fe:Identificacion/fe:Numero[count(node())=1]/text()',
    buyer text PATH 'fe:Receptor/fe:Identificacion/fe:Numero[count(node())=1]/text()',
    total text PATH 'fe:ResumenFactura/fe:TotalComprobante[count(node())=1]/text()',
    tax text PATH 'fe:ResumenFactura/fe:TotalImpuesto'
 ) f
), acceptance AS (
 SELECT m.* FROM XMLTABLE(
 XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda' AS h),
 '/h:MensajeHacienda[count(h:Clave)=1 and count(h:Mensaje)=1 and count(h:NumeroCedulaEmisor)=1 and count(h:NumeroCedulaReceptor)=1 and count(h:TotalFactura)=1 and count(h:MontoTotalImpuesto)<=1]'
 PASSING CASE WHEN xml_is_well_formed_document($2) THEN xmlparse(document $2) END
 COLUMNS
    invoice_key text PATH 'h:Clave[count(node())=1]/text()',
    seller text PATH 'h:NumeroCedulaEmisor[count(node())=1]/text()',
    buyer text PATH 'h:NumeroCedulaReceptor[count(node())=1]/text()',
    message text PATH 'h:Mensaje[count(node())=1]/text()',
    total text PATH 'h:TotalFactura[count(node())=1]/text()',
    tax text PATH 'h:MontoTotalImpuesto'
 ) m
)
SELECT f.invoice_key,f.total,coalesce(f.tax,'0') AS tax
FROM invoice f JOIN acceptance m ON m.invoice_key=f.invoice_key
JOIN companies c ON c.id=$3 AND c.tenant_id=$4 AND c.identification_number=f.buyer
WHERE m.message='1' AND f.invoice_key ~ '^506[0-9]{26}01[0-9]{19}$'
 AND f.seller ~ '^[0-9]{1,12}$' AND m.seller ~ '^[0-9]{1,12}$' AND m.buyer ~ '^[0-9]{1,12}$'
 AND substr(f.invoice_key,10,12)=lpad(f.seller,12,'0')
 AND lpad(m.seller,12,'0')=lpad(f.seller,12,'0') AND lpad(m.buyer,12,'0')=lpad(f.buyer,12,'0')
 AND CASE WHEN f.total ~ '^[0-9]{1,13}([.][0-9]{1,5})?$' AND m.total ~ '^[0-9]{1,13}([.][0-9]{1,5})?$'
  AND coalesce(f.tax,'0') ~ '^[0-9]{1,13}([.][0-9]{1,5})?$' AND coalesce(m.tax,'0') ~ '^[0-9]{1,13}([.][0-9]{1,5})?$'
 THEN f.total::numeric=m.total::numeric AND coalesce(f.tax,'0')::numeric=coalesce(m.tax,'0')::numeric END
