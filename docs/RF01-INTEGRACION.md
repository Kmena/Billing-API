# Integrar un backend con Billing Rust RF-01

[Arquitectura](RF01-ARQUITECTURA.md) · [Enrutador v1](../rust/src/emission/http.rs) · [Permisos](../rust/src/access/mod.rs) · [Autorización de la orden](../rust/src/emission/delivery/permit.rs)

El backend decide la operación comercial y conserva su identidad. Billing asigna la numeración fiscal, valida y firma, y su trabajador gestiona el transporte. Para una venta, el backend crea el documento, solicita su preparación y, por separado, pide su envío. **El alta de un mensaje receptor (MR) ya encola el trabajo.** Exige la decisión explícita del comprador antes de enviar ese JSON a Billing.

Para preparar un entorno sintético usá el [laboratorio Docker](RF01-DOCKER.md). Esta guía cubre la API v1 con simulador TLS o conector nativo para SANDBOX. STAG R2 acreditó TE gravado, NC total sobre FE, FE y ND sobre FE. R3 añadió TE identificado y NC parcial. Las autorizaciones se consumieron. Los MR cuentan con evidencia local independiente. Las correcciones sobre TE siguen bloqueadas. Producción queda excluida.

## Conexión y permisos

Configure en el servidor una URL base confiable del API de escritura, sin credenciales ni redirecciones. En las tablas, **D** representa `/api/v1/companies/{companyId}/fiscal-documents/SANDBOX`. **R** representa la colección. Los identificadores entre llaves son variables. Use UUID canónicos en minúsculas. La empresa corresponde al catálogo de Billing.

- `GET /health/live` comprueba el proceso de escritura. `GET /health/ready` puede responder HTTP 200 con `status: "ok"` incluso si perdió la conexión. Exija `details.database.status == "up"`. Ninguna de estas rutas prueba que el emisor o el trabajador estén listos. El piloto de lectura solo ofrece readiness y lectura global por ID.
- En cada solicitud fiscal incluya una sola cabecera `X-API-Key` de tipo TEST, activa, asignada a la empresa y al inquilino autorizados. El perfil de integración debe ser `NULL` o ser `inventori-fiscal-v1`. Mantenga el secreto en el backend. No envíe a Billing certificados, PIN, credenciales del proveedor ni tokens en las peticiones fiscales.
- Use `Content-Type: application/json` cuando haya cuerpo y `X-Correlation-Id` con un UUID por llamada. Conserve la correlación devuelta para soporte. El cuerpo admite hasta 3 MiB en las rutas de emisión de Rust. Evite registrar cabeceras de autenticación, URL de recuperación con parámetros, XML y cuerpos fiscales.

| R | Crear, preparar, solicitar envío, consultar envío y conciliar ventas | Leer documento, identidad disponible y artefactos |
|---|---|---|
| `invoices` | `invoices:write` | `invoices:read` |
| `tickets` | `tickets:write` | `tickets:read` |
| `credit-notes` | `credit-notes:write` | `credit-notes:read` |
| `debit-notes` | `debit-notes:write` | `debit-notes:read` |
| `receiver-messages` | Alta con `receiver-messages:write`. Conciliación con ambos permisos | `receiver-messages:read` |

La lectura de una venta y el GET de su envío son operaciones distintas. El GET del envío requiere `:write`. El MR se consulta por `operationId` con `:read`. Véanse [autenticación](../rust/src/auth.rs), [ámbito](../rust/src/access/scope.sql) y [seguimiento](../rust/src/emission/delivery/api.rs).

## Identidad y permiso independiente

Antes del alta, persista una sola `Idempotency-Key` por orden, junto con empresa, ambiente, tipo, actor y contenido exacto. Añada al prefijo de la tabla un UUID no nulo. Mantenga la misma clave en el reintento de esa alta. Los dos transportes operan con la ruta SANDBOX. El cliente no elige el transporte mediante una cabecera.

| Documento | Simulador TLS | STAG nativo | kind | variant |
|---|---|---|---|---|
| FE | `sim-cobros-` | `rust-fe-` | INVOICE | FE |
| TE | `sim-te-` | `rust-te-` | TICKET | IDENTIFIED o ANONYMOUS |
| NC | `sim-nc-` | `rust-nc-` | CREDIT_NOTE | TOTAL o PARTIAL |
| ND | `sim-nd-` | `rust-nd-` | DEBIT_NOTE | INCREASE |
| MR | `sim-mr-` | `rust-mr-` | RECEIVER_ACCEPT, RECEIVER_PARTIAL o RECEIVER_REJECT | 05, 06 o 07, respectivamente |

La tabla nativa usa origen `BILLING`. Solo la FE de origen `AFILIACIONES` usa `cobros-` en STAG. El caso especial `cash-sale-` permite exclusivamente preparar una FE de Caja en el simulador TLS por la ruta larga. No permite transmitirla. El simulador HTTP histórico tiene otro alcance.

**Una clave de API por sí sola no autoriza STAG.** El operador debe proporcionar a la API y al trabajador la misma autorización previa mediante `BILLING_STAG_AUTHORIZATION` por un canal independiente. El servidor compara `tenant`, `company`, `actor` (UUID interno de la clave M2M), `environment`, `origin`, `kind`, `variant`, `operation`, `order`, `requestSha256`, `total` decimal positivo en texto, `validFrom` y `expiresAt` en segundos Unix. La ventana incluye el inicio y excluye el vencimiento. `order` coincide con la clave idempotente completa. `operation` es `fiscal-document.create.` seguido de `kind` en minúsculas, conservando guiones bajos. En las notas el total corresponde al ajuste, en MR a la factura recibida.

### Huella de la orden

Use SHA-256 hexadecimal en minúsculas sobre JSON compacto UTF-8 con la serialización de [payload.rs](../rust/src/emission/payload.rs). Conserve los tipos, cadenas decimales, orden de los arreglos y diferencia entre ausente y nulo. Calcule sobre el comando normalizado, antes de asignar la numeración.

1. Para ventas comience con `tenantId`, `companyId`, `environment`, `type`, en ese orden. El último valor es el `kind` de la tabla.
2. En FE agregue en el mismo objeto los campos presentes en orden `receiver, currency, exchangeRate, saleCondition, creditTermDays, paymentMethod, issuancePoint, lines`. Conserve el orden interno del receptor. El punto se proyecta como `branchCode, terminalCode`. Para cada línea respete el orden `lineNumber, cabysCode, description, unitMeasure, transactionType, quantity, unitPrice, discountAmount, discountCode, discountNature, discountOther, taxAmount, taxCode, taxRateCode, taxRate`.
3. En TE, NC y ND añada al objeto inicial un campo `order` con el cuerpo fiscal ordenado recursivamente por nombre de propiedad. En las notas normalice el UUID del origen. La NC convierte `reason` a `referenceReason`.
4. En MR calcule directamente sobre todo el cuerpo con propiedades ordenadas recursivamente, sin el objeto inicial de ventas. Incluya los dos XML en base64 tal como se transmiten.

Los alias cortos quitan `companyId` y `environment` del cuerpo antes del cálculo. La huella de la orden difiere de las de XML y de equivalencia fiscal. El operador debe cotejar la orden completa y conservar los valores aprobados. No envíe el permiso como parte del JSON.

## Venta de extremo a extremo

Ejemplo HTTP ficticio de FE gravada en el simulador TLS. Los datos y el punto deben corresponder a la instalación de prueba. Importes en CRC, base 100 y tributo 13.

```http
POST /api/v1/companies/00000000-0000-4000-8000-000000000606/fiscal-documents/SANDBOX/invoices HTTP/1.1
Host: billing.example.invalid
X-API-Key: <inyectada-por-el-backend>
X-Correlation-Id: 00000000-0000-4000-8000-000000000101
Idempotency-Key: sim-cobros-00000000-0000-4000-8000-000000000102
Content-Type: application/json

{
  "receiver":{"identificationType":"JURIDICA","identificationNumber":"3101000002","name":"Cliente de laboratorio","email":"prueba@example.invalid"},
  "currency":"CRC","saleCondition":"02","creditTermDays":30,
  "issuancePoint":{"branchCode":"001","terminalCode":"00006"},
  "lines":[{"lineNumber":1,"cabysCode":"8313100000100","description":"Servicio de prueba","unitMeasure":"Sp","quantity":"1","unitPrice":"100.00","taxAmount":"13.00","taxCode":"01","taxRateCode":"08","taxRate":"13"}]
}
```

| Paso | Método y ruta | Resultado que debe persistir el backend |
|---|---|---|
| Alta | `POST D/R` | 201 con `id`, `type`, `clave`, `consecutive`, `status` y `totals`. Compruebe empresa y ambiente. Una repetición equivalente puede devolver 201 con el mismo ID. |
| Preparación | `POST /api/v1/fiscal-documents/{id}/prepare-xml` sin cuerpo | 201 con `fiscalDocumentId`, `signedXmlSha256`, `unsignedXmlSha256`, `signatureVerifiedAt` y estado. Para solicitar el envío exija preparación verificada y `READY_TO_SUBMIT`. |
| Solicitud expresa | `POST D/R/{id}/submit` sin cuerpo | 202 con `submissionId`, `documentId`, `clave` y `status`. Registre la relación. Este 202 pertenece a Billing. |
| Seguimiento | `GET D/R/{id}/submission` | 200 con la misma identidad, `status`, `attemptCount`, `reconciliationAttemptCount`, `nextAttemptAt`, `lastNormalizedErrorCode` y `responseSha256` cuando exista. |
| Lectura | `GET /api/v1/fiscal-documents/{id}` para FE o TE. `GET D/R/{id}` para TE, NC o ND | 200 con el documento. La ruta global bloquea notas. La ruta larga de lectura individual no admite FE. |
| Evidencia | `GET D/R/{id}/artifacts` y `GET D/R/{id}/artifacts/{artifactId}/download` | Índice y bytes XML. Use el `id` del elemento del índice por `type`. El `artifactId` de preparación identifica otra fila. |

Envíe decimales como cadenas y calcule con precisión decimal. No envíe totales, numeración, fecha ni datos del emisor. Para la venta a crédito `02` incluya días enteros de crédito y omita `paymentMethod`. En contado `01` indique medio de pago y omita los días. Para USD incluya `exchangeRate` positivo. El ejemplo de cuota exenta en los ensayos utiliza `taxCode: "01"`, `taxRateCode: "10"`, tarifa e impuesto cero. La selección fiscal corresponde al emisor.

También existen `POST /api/v1/invoices` y `POST /api/v1/tickets`, con empresa y ambiente dentro del JSON. El alias de FE valida y descarta el punto explícito. Para escoger punto en FE use la ruta larga.

### TE

`POST D/tickets`. Para TE anónimo omita `receiver`. Para TE identificado incorpore el receptor de la FE del ejemplo. El correo del receptor es opcional en TE.

```json
{
  "currency":"CRC","saleCondition":"01","paymentMethod":"01",
  "lines":[{"lineNumber":1,"cabysCode":"8313100000100","description":"Servicio de prueba","unitMeasure":"Sp","quantity":"1","unitPrice":"100.00","taxAmount":"13.00","taxCode":"01","taxRateCode":"08","taxRate":"13"}]
}
```

Ambas rutas de TE usan el punto predeterminado. Omita `issuancePoint` incluso si coincide con ese punto. Con clave nueva, incluirlo falla con 400. Un formato de punto inválido falla con 400. Añadir un punto válido a una orden existente cambia el comando y devuelve 409. Los alias equivalentes sin punto conservan el mismo ID. El alta devuelve también `requestHash`.

### Notas sobre FE aceptada

En el simulador TLS el operador debe habilitar `BILLING_SIMULATED_ADJUSTMENTS=true` para NC y ND. En STAG esa variable debe quedar ausente. [Control de ajustes](../rust/src/emission/adjustment.rs) · [Selección de transporte](../rust/src/emission/delivery/mod.rs).

Estos ejemplos son alternativas independientes sobre una FE como la anterior. Sustituya `sourceDocumentId` por el UUID de la FE registrada en Billing, con XML firmado y envío aceptado en el mismo ámbito. No encadene las tres notas sobre una FE cancelada. El receptor, moneda, condiciones y punto se heredan. Se comprueban la referencia 01, clave y fecha originales, con límite de 120 meses al emitir. Las líneas de nota omiten `transactionType`.

**NC total** · `POST D/credit-notes`. Debe reproducir todas las líneas en orden e igualar los totales originales.

```json
{
  "sourceDocumentId":"00000000-0000-4000-8000-000000000201",
  "adjustment":"TOTAL","referenceCode":"01","reason":"Anulación total de la venta de prueba",
  "lines":[{"lineNumber":1,"cabysCode":"8313100000100","description":"Servicio de prueba","unitMeasure":"Sp","quantity":"1","unitPrice":"100.00","taxAmount":"13.00","taxCode":"01","taxRateCode":"08","taxRate":"13"}]
}
```

**NC parcial** · `POST D/credit-notes`. Importe a reducir, 67,80. En NC use solo uno entre `reason` y `referenceReason`.

```json
{
  "sourceDocumentId":"00000000-0000-4000-8000-000000000202",
  "adjustment":"PARTIAL","referenceCode":"02","reason":"Corrección parcial del importe de prueba",
  "lines":[{"lineNumber":1,"cabysCode":"8313100000100","description":"Servicio de prueba","unitMeasure":"Sp","quantity":"1","unitPrice":"60.00","taxAmount":"7.80","taxCode":"01","taxRateCode":"08","taxRate":"13"}]
}
```

**ND** · `POST D/debit-notes`. Importe adicional, 11,30. Use `referenceReason`.

```json
{
  "sourceDocumentId":"00000000-0000-4000-8000-000000000203",
  "adjustment":"INCREASE","referenceCode":"02","referenceReason":"Incremento del importe de prueba",
  "lines":[{"lineNumber":1,"cabysCode":"8313100000100","description":"Servicio de prueba","unitMeasure":"Sp","quantity":"1","unitPrice":"10.00","taxAmount":"1.30","taxCode":"01","taxRateCode":"08","taxRate":"13"}]
}
```

En parcial e incremento, número de línea, CABYS y unidad deben coincidir juntos con una línea original. Los importes son positivos. Billing comprueba saldo disponible para NC y reservas pendientes. Solo una resolución verificada puede liberar una reserva o aumentar el saldo. Consulte [ajustes](../rust/src/emission/adjustment.rs) y [saldo fiscal](../rust/src/emission/credit_limit.rs).

## Mensajes receptores

`POST D/receiver-messages` con la decisión comercial ya autorizada. La empresa configurada debe ser la compradora. Sustituya ambos marcadores por base64 estándar de los bytes UTF-8 completos de la FE firmada del proveedor y de su mensaje de aceptación de Hacienda, respectivamente. Cada XML decodificado admite hasta 1 MiB. Se comprueban correspondencia de documentos, firmas y confianza configurada.

```json
{
  "invoiceXmlBase64":"<FE_DEL_PROVEEDOR_EN_BASE64>",
  "invoiceAcceptanceXmlBase64":"<ACEPTACION_DE_ESA_FE_EN_BASE64>",
  "decision":"PARTIAL",
  "authorizationId":"00000000-0000-4000-8000-000000000301",
  "reason":"Aceptación parcial autorizada por el comprador de prueba"
}
```

| Decisión | Serie del comprador | Mensaje en el MR | Motivo |
|---|---|---|---|
| `ACCEPT` | 05 | 1 | Opcional |
| `PARTIAL` | 06 | 2 | Obligatorio |
| `REJECT` | 07 | 3 | Obligatorio |

Cuando se incluya, el motivo debe contener entre 5 y 160 caracteres útiles. La decisión no se puede reemplazar con otra clave. `previousOperationId` está bloqueado. Los campos adicionales de tratamiento y montos tienen validaciones en [receiver.rs](../rust/src/emission/receiver.rs). Una instalación sin permisos y series MR requiere aprovisionamiento previo.

El alta devuelve 202 y una repetición equivalente 200. Conserve `operationId`, `invoiceKey`, `receiverSequence` y `decision`. El trabajador prepara, firma y gestiona el envío. No invoque `prepare-xml` ni `submit` sobre MR.

- `GET D/receiver-messages/{operationId}` devuelve `deliveryStatus`, `haciendaStatus` y tipos en `artifacts`. Espere `FINISHED` y compruebe la resolución. Una decisión comercial REJECT puede tener resolución fiscal ACCEPTED. `MANUAL_REVIEW` requiere intervención.
- `GET D/receiver-messages/{operationId}/artifacts/{kind}` descarga directamente `SIGNED_XML` o `HACIENDA_RESPONSE_XML`. Verifique la clave del proveedor y `NumeroConsecutivoReceptor` en ambos. Guarde su propia huella de cada descarga.

## Seguimiento, recuperación y errores

Detenga el sondeo automático y derive el caso al operador si una venta devuelve `status=MANUAL_REVIEW_REQUIRED` o si un MR devuelve `deliveryStatus=MANUAL_REVIEW`. Conserve el identificador original y el último código de error.

`QUEUED`, `SUBMITTING`, `ACKNOWLEDGED`, `PROCESSING` y `TECHNICAL_RETRY_PENDING` requieren seguimiento. `POST_OUTCOME_UNKNOWN` significa resultado incierto. Consulte el expediente existente, respete `nextAttemptAt`, use esperas crecientes con límite y evite nuevos envíos. `attemptCount` puede incluir una reserva sin transmisión comprobada. El acuse y el callback no acreditan aceptación. `ACCEPTED` y `REJECTED` son resoluciones distintas. `SUPERSEDED` identifica un descarte de laboratorio y no una anulación fiscal.

1. Si perdió la respuesta de alta FE o TE, consulte `GET D/identity-by-idempotency` con los parámetros codificados `operation`, `idempotencyKey` y `requestHash`. Alternativamente use `POST D/identity-by-fiscal-evidence` con `operation`, `idempotencyKey`, `equivalenceContractVersion` igual a `fiscal-payload-equivalence.v1` y `fiscalPayload` con el cuerpo fiscal original. Conserve `fiscalDocumentId` y compruebe `requestHashVerified` o `fiscalPayloadEquivalent`. Para notas o MR recupere mediante la misma alta, mismo actor, clave y contenido bajo autorización vigente. Una ausencia aislada no demuestra que el proveedor no recibió el documento.
2. Si perdió la respuesta de `submit`, consulte `submission` por el ID original. Tras reserva fiscal no solicite otro POST fiscal. Para revisión manual autorizada, `POST D/R/{id}/submission/reconcile` usa el mismo cursor. En MR use `receiver-messages` y `operationId`. Para salir de revisión se exige `X-Review-Reason` con `PROVIDER_RECOVERED`, `VERIFY_RECEIPT` o `CREDENTIALS_RESTORED`. Responde 202. No automatice esta decisión. Si vence el permiso tras la reserva, solo una autorización expresa `queryOnly` de la misma orden desde el vencimiento puede reanudar consultas.
3. Para una venta compruebe los SHA-256 de los bytes descargados contra el índice y contra `signedXmlSha256` y `responseSha256`. Conserve los originales sin reformatearlos. Verifique XML 4.4, identidad de las partes, clave, totales, tributos, referencia cuando aplique y decisión. El firmado y el MensajeHacienda requieren verificación criptográfica y anclas independientes. Una huella por sí sola solo acredita integridad frente al valor esperado.

Lea `error.code` o, para respuestas MR directas, `code`. Conserve `correlationId` o la cabecera de correlación. Un error de formato del transporte puede no traer ese sobre.

| HTTP | Ejemplos y actuación |
|---|---|
| 400, 413 | Campos inválidos, punto TE, `INVALID_BASE64`, `XML_TOO_LARGE`. Corregir antes de volver a solicitar autorización. |
| 401, 403 | `API_KEY_INVALID`, `API_KEY_REVOKED`, `INSUFFICIENT_SCOPE`, `FISCAL_ISSUANCE_BLOCKED`. Detener y revisar actor, permisos y ámbito. |
| 404 | `CORRECTION_SOURCE_NOT_FOUND`, `FISCAL_SUBMISSION_NOT_FOUND`. Revisar ruta, empresa e identidad original. |
| 409 | `IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST`, `CREDIT_NOTE_FISCAL_LIMIT_EXCEEDED`, `TICKET_CORRECTION_PENDING_POLICY`. No cambiar de clave para forzar el alta. |
| 422 | `RECEIVER_MISMATCH`, `INVALID_INVOICE_EVIDENCE` o preparación incompleta. Revisar datos y `error.readiness` si existe. |
| 5xx o desconexión | Tratar el resultado como incierto hasta recuperar el estado. Validar los UUID antes de llamar a la lectura global, que puede devolver 500 para un formato inválido. |

La integración no debe llamar al callback del proveedor ni depender del descarte de laboratorio. Las rutas disponibles a través de un proxy pueden estar más restringidas que el enrutador Rust.
