-- Require one direct 4.4 receiver and a single identification, with
-- one text node per field. No caller-supplied receiver ID.
WITH original AS (
    SELECT CASE WHEN xml_is_well_formed_document($1)
                THEN xmlparse(document $1) END AS invoice
)
SELECT EXISTS (
    SELECT 1 FROM original o
    CROSS JOIN LATERAL XMLTABLE(
       XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/facturaElectronica' AS fe),
       '/fe:FacturaElectronica[count(fe:Receptor)=1]/fe:Receptor[count(fe:Identificacion)=1]/fe:Identificacion[count(fe:Tipo)=1 and count(fe:Numero)=1]'
       PASSING o.invoice
       COLUMNS
          kind text PATH 'fe:Tipo[count(node())=1]/text()',
          number text PATH 'fe:Numero[count(node())=1]/text()'
    ) AS receiver
    JOIN companies c ON c.id = $2 AND c.tenant_id = $3
    WHERE receiver.number = c.identification_number
      AND receiver.kind = CASE c.identification_type
         WHEN 'FISICA' THEN '01' WHEN 'JURIDICA' THEN '02'
         WHEN 'DIMEX' THEN '03' WHEN 'NITE' THEN '04' END
)
