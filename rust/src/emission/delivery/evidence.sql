SELECT EXISTS(SELECT FROM XMLTABLE(
 XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda' AS h),
 '/h:MensajeHacienda[count(h:Clave)=1 and count(h:Mensaje)=1 and count(h:NumeroConsecutivoReceptor)<=1]'
 PASSING CASE WHEN xml_is_well_formed_document($1) THEN xmlparse(document $1) END
 COLUMNS clave text PATH 'h:Clave[count(node())=1]/text()',decision text PATH 'h:Mensaje[count(node())=1]/text()',
 seq text PATH 'h:NumeroConsecutivoReceptor') h WHERE h.clave=$2 AND h.decision=$4
 AND h.seq IS NOT DISTINCT FROM $3::text)
