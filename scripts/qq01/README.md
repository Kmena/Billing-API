# Billing · Laboratorio de contratos de la etapa 01

Herramientas para reproducir la referencia `ce9a74c209f3e60d94240d541c0cb61366b95dc6`. [Matriz de 162 rutas](contracts.csv), [datos sintéticos y límites](fixtures.json) y [resultados de la ejecución](../../../.qubix/reports/01-contratos.md). Solo funcionan en el área de trabajo de QQ, junto a la referencia y al cliente de integración.

## Reproducción en PowerShell 7

Partir de `billing-rust`. Se requiere Node 24, el árbol de dependencias ya instalado en la referencia, incluidas las bibliotecas Prisma generadas, y el cliente indicado en [el grafo](../../../graphify-out/LEEME.md). Si cambia de ubicación, apuntar `QQ01_CLIENT` al archivo original `apps/api/src/billing/v1-http.ts`. La variable solo se usa al comparar el cliente. Ejecutar en secuencia y detenerse ante el primer fallo.

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$base = (Select-String -LiteralPath .qubix/state.md -Pattern '^  baseline_root: "([^"]+)"').Matches[0].Groups[1].Value
git -C $base rev-parse HEAD
git -C $base status --short
git -C billing status -sb
Get-ChildItem billing/scripts/qq01 -Filter '*.cjs' | ForEach-Object { node --check $_.FullName }
node "$base/node_modules/prettier/bin/prettier.cjs" --config billing/.prettierrc --check "billing/scripts/qq01/*.cjs"
node verificar_spec.cjs
node verificar_grafo.cjs
node billing/scripts/qq01/matrix.cjs
node billing/scripts/qq01/matrix.cjs --runtime
node billing/scripts/qq01/matrix.cjs --runtime --notes
node billing/scripts/qq01/contracts-test.cjs
Push-Location -LiteralPath $base
try {
  node ./node_modules/jest/bin/jest.js --runInBand --no-cache --silent --testPathPattern="api-key-company-authorization.spec|corrective-stag-gate.spec|fiscal-submission.controller.spec|submit-fiscal-document.service.spec|fiscal-submission-worker.service.spec|fiscal-onboarding-m2m-readiness.spec|pgboss-job-queue.adapter.spec|retry-classifier.spec|mock-hacienda-submission.adapter.spec|fiscal-line-tax-treatment.spec|fiscal-submission-state-machine.spec"
  node ./node_modules/jest/bin/jest.js --runInBand --no-cache --silent --ci --testPathPattern="inventori-v1-all-routes-contract.spec|inventori-v1-route-contract.spec"
} finally { Pop-Location }
```

La prueba HTTP en PostgreSQL requiere Qx-Suite saludable y el archivo local ignorado creado por QQ en `billing`. No mostrar su contenido. La conexión de administración solo crea una base y un rol aleatorios por ejecución en el puerto de pruebas. Ver [aislamiento](database.cjs) y [arranque](reference.cjs). Ejecutar sin otros ensayos concurrentes. Las dos ejecuciones pueden tardar varios minutos.

```powershell
if ($env:DATABASE_URL -or $env:QX_ADMIN_PASSWORD) { throw 'Usar una sesión sin conexiones heredadas' }
Push-Location billing
try {
  1..2 | ForEach-Object {
    node --env-file=.env.qubix.local scripts/qq01/cases.cjs
    if ($LASTEXITCODE -ne 0) { throw 'Falló la prueba de contratos' }
  }
} finally { Pop-Location }
git -C $base status --short
```

Esperar `Temporary database and role released.` y código 0 en cada ejecución. La herramienta verifica el destino de Qx-Suite en `127.0.0.1:55482`, abre la conexión de administración en `postgres`, ejecuta los 34 SQL en la base nueva, instala el marcador de pruebas y usa la verificación nativa de Prisma. No ejecuta limpieza contra `qx_billing_lab`. Elimina exclusivamente los objetos temporales tras verificar el OID del rol y el propietario de la base. Si se interrumpe el proceso a la fuerza, revisar esos objetos con QQ antes de continuar. No utilizar limpieza por prefijo. Nest sólo escucha en loopback y usa datos sintéticos, almacenamiento desechable, sin trabajador ni credenciales de Hacienda.

## Qué contrasta la matriz

[Generador](matrix.cjs) y [arranque](reference.cjs) comprueban las huellas de las fuentes en el manifiesto. Los controladores, entradas y delegaciones se extraen del AST de TypeScript. La matriz se compara byte a byte normalizando los saltos de línea. `--save` regenera el archivo únicamente al preparar una nueva referencia revisada. QA debe comparar sin esa opción.

| Grupo | Resultado que comprobar | Tratamiento |
|---|---|---|
| 102 registradas | Coincidencia exacta de verbo y ruta con Express sin notas de laboratorio | Conservar las operaciones fiscales compartidas. Aislar funciones administrativas y de soporte. El inventario histórico incluye tickets y entrega. |
| 8 condicionales | 110 en total al activar el módulo de notas en pruebas | Respetar la puerta de acceso. La presencia del controlador no habilita una empresa, ambiente ni operación por sí sola. |
| 52 sin montar | Ausentes en ambos procesos | No ofrecer como contrato operativo. |
| Cliente 3082 | 13 combinaciones, 10 registradas y 3 condicionales | Ver discrepancias abajo. Una raya significa que el cliente revisado no llama ese método. |

Se inicializa AppModule con prefijo, validación, filtros e interceptores. El inventario sustituye Prisma para observar el enrutamiento sin base y no abre un puerto. Las pruebas HTTP sí emplean Prisma y la base privada. No se extrapolan resultados a una imagen de fábrica distinta. Los estados de registro son independientes de la autorización.

Las columnas de entrada expanden DTO hasta tres niveles, con `?` para campos opcionales. Revisar tipos opacos, validación cruzada y archivos en la línea enlazada. La columna HTTP usa el código declarado o el valor por defecto de Nest, antes de respuestas manuales. Los errores y efectos son candidatos estáticos. Se inspeccionan ramas de servicios compartidos hasta cinco niveles de llamadas y se incluyen controles transversales. Un método puede no recorrer una rama determinada. `update` de un hash es un cálculo local. Confirmar escrituras por destino. Guardas y permisos declarados se complementan con verificaciones internas del recurso. Los resultados HTTP verificados se detallan más adelante.

### Discrepancias y resolución de compatibilidad

- El cliente limita su origen a HTTP local autorizado y fija SANDBOX. Utiliza `X-API-Key`, `X-Correlation-Id` y una clave de idempotencia al crear FE o NC. Valida UUID, compañía o identificador devuelto según operación. Espera JSON de hasta 65 536 caracteres y verifica tamaño entre 1 byte y 5 MiB y SHA-256 del XML firmado. Conservar los controles y no reutilizar esta configuración para producción.
- `createInvoice`, `invoice`, `prepareXml`, `submitInvoice`, `invoiceSubmission`, `invoiceArtifacts`, `invoiceSignedXml` y `disposeUnsentInvoice` continúan en v1. Las rutas públicas por identificador delegan los permisos a los servicios. Para FE se requiere `invoices:read` en consulta y `invoices:write` en preparación. La preparación es un POST con 201 por defecto aunque lleva `ApiOkResponse`. El cliente acepta cualquier 2xx y exige el identificador correspondiente.
- `createCreditNote`, `creditNote` y `prepareCreditNote` dependen de v1/lab. `submitCreditNote` y `creditNoteSubmission` están en v1. Mantener la puerta actual y diferenciar disponibilidad por capacidad. Prohibido tomar el registro de dos rutas como habilitación del flujo completo. El cliente solo pide NC total con referencia 01. No usa ND ni MR.
- La consulta de envío de FE y NC usa permiso de escritura del tipo respectivo. Conservar la verificación existente para estos consumidores. `disposeUnsentInvoice` envía `dispose-{id}` pero el controlador recibe motivo e identificación, sin leer esa cabecera. Ante ambigüedad consultar el documento y verificar `SUPERSEDED` antes de considerar cualquier acción. No presumir idempotencia por la mera cabecera.
- La comparación de 13 operaciones es estática sobre el cliente. El ensayo HTTP utiliza solicitudes sintéticas directas con comprobaciones de respuesta. No se ejecuta una transacción desde la aplicación consumidora.

### Clientes adicionales · ciclo 1

[consumers.cjs](consumers.cjs) verifica por SHA-256 los tres clientes de Afiliaciones, dos archivos de pruebas y los dos inventarios de Inventori antes de cruzarlos. Las rutas del cliente 3082 y los dos archivos v2 deben compartir `apps/api/src/billing`. Se conserva el acceso en lectura a `apps/api/test`. Si las fuentes cambian, la comparación falla y exige revisar las diferencias. Para QA basta el comando `node billing/scripts/qq01/matrix.cjs` del primer bloque, sin `--save`, más las dos selecciones de Jest. Consultar [el informe del ciclo 1](../../../.qubix/reports/01-r1-coder.md).

En [contracts.csv](contracts.csv) filtrar por las columnas `cliente 3082` (v1), `Inventori v1` (grupo) y `Afiliaciones v2` (método y variante). Varias columnas informadas preservan los consumidores compartidos. Las columnas finales identifican la fuente cliente, los permisos del servicio, el destino y la resolución. Una raya indica ausencia de atribución en las fuentes examinadas. `scopes` refleja decoradores de ruta, incluidos los de v2. La columna de permisos efectivos añade los requisitos internos por tipo o perfil. La ruta completa incluye los parámetros de ámbito procesados por guardas aunque no figuren como argumentos del controlador. La disponibilidad se determina por `registro`. Las columnas de permisos y efectos de un controlador sin montar describen su código de laboratorio. La respuesta de STAG es 404 sin ejecutar esa lógica.

| Cliente o grupo | Métodos y rutas | Resultado y tratamiento |
|---|---|---|
| Inventori · alta | 4 heredadas, 1 bootstrap, 4 actividades, 3 estado y prueba, 4 emisor y perfil, 7 conexión y certificado, 9 sucursales y secuencias | 32 registradas. Mantener continuidad administrativa v1 fuera del conector. Conservar perfil de integración, autorización de empresa, ambiente y guardas de límite |
| Inventori · ciclo de factura | 10 registradas | 7 compartidas con 3082 v1. Conservar alta, preparación, envío, consulta, estado y las dos de artefactos. Las otras 3 son las dos búsquedas que se conservan y el reenvío de paquete aceptado como función de entrega histórica |
| Afiliaciones · onboarding-http.ts | 18 métodos, 18 pares | 18 declarados sin montar. No atribuir al cliente el PUT de issuer ni sustituir por alta v1 |
| Afiliaciones · lab-http.ts | 19 métodos públicos, 22 variantes y 20 pares | 20 declarados sin montar. Solo laboratorio, sin exponer cancelaciones, reemplazos o reversión como decisiones del conector |
| Llamadas sin contraparte | 0 | Cualquier ausencia futura falla con la lista separada de llamadas antes de guardar. Quedan 14 de las 52 rutas v2 sin consumidor en estas fuentes |

#### Inventori y permisos de identidad

El inventario W0 de STAG fija el cliente de Inventori en `edb1e05186d296e3699c71306913f16aee470d1e`. Se expanden los verbos combinados y las bases abreviadas del Markdown y se cotejan individualmente los ocho grupos del JSON, normalizando solo nombres de parámetros. Comprobar igualdad de los dos conjuntos con las filas de Inventori en la matriz y no solo el recuento. Las rutas de evidencia permanecen en v1 incluso si el esquema de entrada se llama v2.

Tanto GET `identity-by-idempotency` como POST `identity-by-fiscal-evidence` usan X-API-Key y asignación a empresa. La autorización interna es `invoices:read` para FE o `tickets:read` para TE. La búsqueda por evidencia es una lectura aunque use POST. La consulta por ID y la preparación emplean respectivamente lectura y escritura del tipo de documento. El verificador extrae las dos ramas de cada servicio y exige el rechazo INSUFFICIENT_SCOPE. Nueve pruebas en copias de memoria comprueban la pérdida de una atribución compartida y, por búsqueda, el borrado completo, la inversión y la falta de cualquiera de los dos permisos.

#### Afiliaciones v2 y controles del cliente

Las dos clases construyen direcciones SANDBOX y envían X-API-Key. Los métodos JSON también usan X-Correlation-Id. Se inspeccionan los métodos públicos y se resuelven sufijos y auxiliares privados del código fijado. Las pruebas de cliente se consultan como contratos de ejemplo sin ejecutar su aplicación ni contactar servicios. Ninguna llamada comprueba tráfico productivo o disponibilidad.

- **Alta.** Las rutas incluyen empresa y ambiente. El contrato `billing-onboarding-contract.test.ts` comprueba configuración, verificación del contribuyente, validación de credenciales y solicitud de alta, más lectura de detalles y las mutaciones PATCH de perfil y PUT de actividad con If-Match. Los cuerpos de alta y certificado son multipart, con certificado en el campo certificate y clave idempotente. Alta agrega identificación externa y credenciales. El servidor comprueba el formato PKCS#12 y limita el fichero de alta a 1 048 576 bytes. No registrar su contenido. Mantener la prohibición de origen de navegador.
- **Autorización de alta.** `enroll` y `recoverEnrollment` exigen la guarda EnrollmentV2Guard, clave TEST de una única empresa en SANDBOX y el conjunto de diez permisos de alta mostrado en la matriz. `hasEnrollmentV2Scopes` rechaza duplicados y extras no permitidos. Admite extensiones de perfil y actividad y el grupo fiscal documentado por la política, con lectura de operaciones, creación y envío de FE juntos si se añade este grupo. Las demás rutas del consumidor verifican asociación, tenant, vigencia, perfil, empresa, ambiente y permiso por operación en ConsumerV2Guard. El perfil de alta no concede por sí solo acceso a TE ni a notas.
- **Laboratorio.** `billing-w5.test.ts` fija POST de envío, GET de seguimiento y GET del firmado por ID. ACKNOWLEDGED es acuse. La recepción del acuse no demuestra aceptación. El código de creación FE o TE envía la intención del llamador y su clave idempotente. La NC total incluye sourceDocumentId, mode TOTAL, referenceReasonCode 01, reason, externalCorrectionId y correctionLines vacío. El flujo de cancelación envía documento y motivo, identifica el workflow en las consultas, admite observación en borrador, intent en confirmación y cuerpo vacío en preparación de reversión. Conservar aislado el flujo comercial.
- **Variantes binarias.** `invoiceArtifact` expande PDF, SIGNED_XML y HACIENDA_RESPONSE_XML en la misma plantilla `artifacts/:type` y PACKAGE en `package`. Exige bytes y X-Content-SHA256, con límites de 16 000 000 y 50 000 000 bytes, respectivamente. Hay además tres accesos independientes por `signed-xml` para facturas, tiquetes y notas correctivas. El cliente rechaza respuestas fallidas o integridad inconsistente. Los verbos y rutas coinciden con los controladores, pero STAG no registra v2. No prometer binarios o confirmaciones ni enviar a una ruta v1 por sustitución.

## Casos y evidencia

[Pruebas HTTP](cases.cjs) sobre el ayudante original `test/helpers/fiscal-e2e-helpers.ts`. Empresa y clave nuevas por ejecución, permisos de lectura y escritura del tipo probado y asignación explícita. Los ID, claves de acceso e identidades fiscales generadas se omiten de la salida. Cada fila indica qué se prueba y el archivo que debe existir en ese momento.

| Caso | Entrada sintética | Referencia o simulación | Archivo y destino |
|---|---|---|---|
| 01 gravada | SANDBOX, CRC, condición y pago 01, una línea CABYS 8313100000100, 1 × 1000 con impuesto 130 | 201, READY_FOR_XML, 1130.00000 | Ningún XML antes de preparar |
| Repetición | Mismo cuerpo y clave, luego la línea exenta con esa clave | 201 con mismo ID y clave fiscal, luego 409 IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST | Sin segundo comprobante ni XML |
| 01 exenta | Mismo precio, tarifa 10 e impuesto 0 por la ruta alternativa v1 | 201, READY_FOR_XML, 1000.00000 | Sin XML aún |
| 01 mixta | Ambas líneas, números 1 y 2 | 201, READY_FOR_XML, 2130.00000 | Sin XML aún |
| Lectura | Sin clave, sin empresa asignada, ID desconocido y lectura válida | 401, 403, 404 y 200 respectivamente. Se cotejan ID, clave e importe y se excluyen campos privados | Sin cambios de secuencia ni creación de envío o artefacto. Puede haber auditoría o actualización de uso M2M |
| 03 NC | Se inyectan estado ACCEPTED y metadatos ficticios del XML de origen. Referencia 01, motivo y sin líneas | 201, READY_FOR_XML, mismo total y origen | No se firma en este ensayo. El único registro de XML es la precondición simulada |
| 03 con líneas | Misma referencia y línea explícita | 400 CREDIT_NOTE_LINES_NOT_ALLOWED | Sin NC parcial ni archivo. Capacidad futura |
| 02 ND | Mismo origen con punto de emisión y línea de incremento | 400 SANDBOX_ISSUANCE_POINT_INVALID en este escenario | Sin ND ni archivo. El destino requiere incremento explícito y referencia válida |
| Rechazo del proveedor | Mock REJECTED | ACKNOWLEDGED seguido de REJECTED terminal. El clasificador exige TERMINAL_REJECTED | Respuesta XML del mock con clave y mensaje 3. Conservar firmado y respuesta en el destino |
| Envío incierto | Mock TIMEOUT_UNKNOWN, red con posible envío | POST_OUTCOME_UNKNOWN, RECONCILE, consulta y ACCEPTED. Se comprueba un envío y una consulta | Sin XML de respuesta al perder acuse. XML con mensaje 1 al conciliar |
| 05/1, 06/2, 07/3 | Decisión explícita de la aplicación | HTTP 404 en las tres solicitudes de referencia. El ensayo termina con cuatro documentos, cero envíos y solo los metadatos inyectados | En destino, XML firmado del MR y XML de respuesta según disponibilidad |

El [ensayo de contratos](contracts-test.cjs) usa el adaptador simulado y la máquina de estados originales en memoria. No ejecuta el trabajador. Sus XML solo prueban la clave y la respuesta simulada. La prueba de aceptación del original se prepara en la base para poder observar los controles de notas. No acredita una firma ni una aceptación reales.

## Mensaje Receptor · contrato futuro

[OpenAPI de Qubix](../../../mensaje-receptor.openapi.yaml) y [especificación integral](../../../SPEC.md). La aplicación toma la decisión. Billing recibe `invoiceXmlBase64`, `invoiceAcceptanceXmlBase64`, `decision` y `authorizationId`. Los ejemplos construyen contenedores Base64 mínimos y prueban la forma del transporte con Ajv. Verificar firma, correspondencia, validez fiscal, campos tributarios condicionales, certificado vigente y XSD oficial antes de habilitar la capacidad. No aceptar PIN ni material privado en la orden.

| Decisión | Tipo y mensaje | Motivo | Efecto esperado |
|---|---|---|---|
| ACCEPT | 05/1 | Opcional | Aceptación total ordenada por la aplicación |
| PARTIAL | 06/2 | Obligatorio, de 5 a 160 caracteres con contenido | Mantener el total de la factura original. Conservar detalle de la diferencia |
| REJECT | 07/3 | Obligatorio con las mismas reglas | Rechazo de la compra. Hacienda puede aceptar el MR de rechazo |

Registrar en `POST /api/v1/companies/{companyId}/fiscal-documents/{environment}/receiver-messages` con `receiver-messages:write`. La operación y su trabajo se confirman juntos (202). La misma clave UUID con el mismo contenido recupera la operación (200). Otro contenido o una decisión activa incompatible genera 409. Una corrección requiere autorización y `previousOperationId`. La prueba valida estas declaraciones del contrato. Su ejecución transaccional corresponde a la implementación futura.

Firmar únicamente el MR con el certificado de la empresa compradora. No reenviar la FE del proveedor, crear notas automáticas ni decidir diferencias comerciales. Consultar el estado interno por `operationId` con `receiver-messages:read` y autorización de empresa y ambiente. Mantener por separado decisión del comprador, estado de entrega y resultado de Hacienda. En espera no hay archivos, durante conciliación puede estar disponible SIGNED_XML, al finalizar pueden existir SIGNED_XML y HACIENDA_RESPONSE_XML. La forma de las respuestas se valida para ambas resoluciones de Hacienda en las tres decisiones.

Correlacionar tenant, empresa, ambiente, clave de la factura original de 50 dígitos, consecutivo receptor de 20 y operación interna. En el POST externo incluir `consecutivoReceptor`. Aceptar el acuse como comprobante de recepción y verificar que `Location` corresponde al servicio, ambiente y MR previstos. Ante acuse perdido o ambiguo, no deducir una URL de la clave de FE. Si la correlación no se demuestra, guardar el firmado, pasar a MANUAL_REVIEW con resultado UNKNOWN y bloquear un segundo POST. La consulta externa inequívoca requiere evidencia del proveedor antes de habilitar la función. Estas pruebas locales no establecen ese contrato.

## Carga de referencia y criterio de comparación

Ejecutar dos procesos consecutivos de `cases.cjs` sobre bases equivalentes. En cada uno, tras crear exactamente las dos primeras FE, usar la misma FE gravada y la misma clave autorizada durante las dos rondas. GET `/api/v1/fiscal-documents/{id}` en loopback con validación de respuesta, cuatro solicitudes de calentamiento secuenciales y dos rondas de 20 solicitudes con dos clientes concurrentes sin pausa. La tercera FE se genera después de medir. Cada ronda calcula percentiles por rango más cercano superior, tiempo de pared, CPU de proceso (usuario y sistema) y máximo RSS muestreado al inicio y después de cada respuesta. El proceso incluye cliente, Nest, ts-node y la validación M2M. Excluye PostgreSQL y Docker. El RSS es muestreado y la recolección de memoria puede introducir variación.

Comparar la mediana de las cuatro rondas por métrica, promediando los dos valores centrales. Cero errores, respuestas equivalentes y ninguna mutación fiscal son condiciones obligatorias. Los límites propuestos en fixtures permiten +20 % en p95 y +25 % en CPU y RSS. Son presupuestos para detectar regresiones en el laboratorio. El número de muestras y la variación local impiden inferir un objetivo de producción. Repetir toda la serie si cambia la carga externa o hay resultados fronterizos. No descartar rondas individuales.

En el piloto reproducir la carga con dos clientes, aproximadamente tres consultas por segundo según la referencia, una serie por cambio de binario o configuración, con Qx-Suite aislado y el mismo equipo. Mantener la instrumentación equivalente. Si se separan cliente y servidor o se añade el proxy, repetir Nest en la misma topología y comparar el consumo agregado bajo las mismas reglas. Medir por separado cola, acuse y estado una vez disponibles. No incluirlos en la latencia de este GET.
