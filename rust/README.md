# CL02 · Alcance actual de RF-01

**Punto funcional STAG R2** · [Arquitectura y operación](../docs/RF01-ARQUITECTURA.md) · [Guía de integración API v1](../docs/RF01-INTEGRACION.md)

El perfil nativo de Billing procesa FE, NC total o parcial y ND sobre FE, TE con o sin receptor y MR 05, 06 o 07. Las notas sobre TE siguen bloqueadas antes de reservar numeración. El perfil de laboratorio utiliza simuladores. Ninguna compilación, prueba, clave M2M o configuración equivale a autorización fiscal. No existe ruta de producción en este conector.

La orden en SANDBOX requiere permiso expreso del operador, restringido por inquilino, empresa, actor, origen, operación, familia, variante, identidad idempotente, huella de contenido, importe y ventana temporal. Una repetición exige la misma identidad y contenido. El documento y el firmado se cotejan con evidencia transaccional antes de proseguir. Tras una reserva de POST, renovar una ventana vencida solo permite consulta con un permiso expreso de consulta, con inicio posterior o igual al vencimiento y el mismo expediente. Se conserva la reserva original, también ante incertidumbre.

### Custodia y recuperación

Congelar API, trabajadores y admisión antes del mantenimiento. La herramienta privada [fiscal_setup](examples/fiscal_setup.rs) exige una base dedicada, rol de mantenimiento aislado y ninguna operación pendiente. Los roles de aplicación carecen de acceso a `rf01_maintenance`, incluido por herencia. La sustitución individual o conjunta comprueba únicamente el material resultante y sus referencias, vigencia y titularidad. El historial Argon2id permanece en el esquema privado. Solo el commit confirmado y una relectura en proceso nuevo permiten considerar lista la configuración local. La revocación y la rotación externas requieren su propia gestión y evidencia.

Si falta el historial privado o resulta incompleto, quedan bloqueados la comprobación y el cambio de referencias. Mantener la congelación. Restaurar el conjunto coherente desde respaldo protegido y verificar todas las versiones, auditoría, reservas, XML, series y máximos antes de revalidar. Para instalaciones antiguas sin ese historial, exigir una migración de custodia aprobada con conciliación independiente de las versiones y pruebas de no reutilización. Si falta evidencia, conservar el bloqueo. Nunca reinicializar una instalación poblada, retroceder series, volver a asignar números ni reciclar referencias. Las órdenes previas sin sellos de contenido requieren conciliación separada.

## Antecedentes

Los apartados siguientes documentan pilotos y ensayos anteriores. Sus instrucciones particulares quedan circunscritas a sus escenarios históricos. Prevalecen el alcance y los controles de CL02.

# Piloto de lecturas · QQ 02

La [biblioteca de acceso de QQ 03](#acceso-previo-a-la-emisión--qq-03) comparte la autenticación del piloto. El proxy y el binario del piloto conservan sus dos rutas de lectura.

Nginx publica únicamente GET de `/health/ready` y `/api/v1/fiscal-documents/{id}` en un puerto aleatorio de 127.0.0.1. El piloto no tiene firma, XML, cola ni cliente de Hacienda. El ejecutable SQLx obtiene `DATABASE_URL` de una cuenta sin escrituras. Para evitar consumir secretos del entorno, el ensayo crea y destruye su propia base y una cuenta aleatoria en Qx-Suite, nunca usa la URL de administración en los contenedores. La conexión sin TLS y los puertos efímeros son exclusivos del laboratorio local.

## Repetición

Desde `billing-rust/billing` en PowerShell 7 con Docker Linux, Node 24, Qx-Suite saludable, la referencia instalada de 01, el archivo ignorado `.env.qubix.local` y sin variables heredadas de conexión. No realizar otros ensayos durante la medición.

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:DATABASE_URL -or $env:QX_ADMIN_PASSWORD) { throw 'Usar sesión sin conexiones heredadas' }
docker build -t qx-billing-node:02 -f scripts/qq02-node.Dockerfile .
docker build -t qx-billing-rust:02 -f scripts/qq02-rust.Dockerfile .
docker volume create qx-billing-cargo
docker volume create qx-billing-target
docker run --rm -v "$((Resolve-Path rust).Path):/src" -v qx-billing-cargo:/usr/local/cargo -v qx-billing-target:/target -w /src -e CARGO_TARGET_DIR=/target qx-billing-rust:02 sh -ec 'cargo fmt --check && cargo build --release --locked && cargo test --locked --release && cargo clippy --locked --release --all-targets -- -D warnings'
Get-ChildItem rust/lab -Filter '*.cjs' | ForEach-Object { node --check $_.FullName }
node --env-file=.env.qubix.local rust/lab/run.cjs
```

El arranque de la referencia en Linux monta el [mismo verificador de 01](../scripts/qq01/reference.cjs) en lectura y un archivo [de rutas propio del contenedor](lab/state.md). La verificación de las 343 huellas del origen impide medir una variante no fijada. Regenerar la imagen de referencia desde la revisión de 02 si cambia el código original en el worktree. Solo NestJS necesita Prisma.

## Comprobación de disponibilidad

El contrato heredado de Terminus conserva HTTP 200 y `status=ok` al fallar PostgreSQL. La lectura de `details.database.status` es obligatoria. [isReady](lab/docker.cjs) exige el valor `up` tanto al arrancar como después de la recarga. Con `down` se considera el servicio no disponible. Si la base está caída al autenticar, el GET por ID devuelve el error genérico de la guarda v1. Un 502 o 504 del proxy tras una escritura de prueba corresponde a otra situación y requiere recuperar la misma identidad.

## Compatibilidad del GET por ID · 02-R1

La prueba de concurrencia añade una lectura de control y tres GET simultáneos desde el cliente con la misma clave, factura y correlación `qa-pilot-id`. Se verifica la proyección íntegra de cada respuesta antes de continuar. El ensayo va fuera de las rondas de rendimiento. Se mantienen dos plazas Argon2 y un máximo de 1500 ms de espera asíncrona por plaza, por debajo de los 5 s de lectura de Nginx. No queda una conexión SQL prestada mientras se espera. Si vence el plazo se retira la espera y se responde 503 con correlación. Cada tarea bloqueante conserva la plaza hasta terminar, incluso si se desconecta el cliente. Se vuelve a validar cada clave sin caché.

Con clave válida, la [fila 99 de la matriz](../scripts/qq01/contracts.csv) enumera 400 genérico de formato. El controlador de STAG recibe una cadena sin validar el UUID y el acceso por Prisma falla con 500 para `not-a-uuid`. Prevalece la observación HTTP del controlador de referencia. El piloto reproduce el 500 con la respuesta pública del filtro original. Para ese único caso el ensayo compara el mensaje de Rust con la rama pública del filtro ejecutada en aislamiento, porque el modo test de Nest puede exponer detalles de Prisma. Se conserva el 404 para un UUID válido ausente o ajeno y el 401 de la guarda antes de interpretar el ID cuando falta la clave.

## Acceso previo a la emisión · QQ 03

Desde la misma carpeta y con los requisitos del piloto, ejecutar las pruebas de acceso en una sesión sin conexiones heredadas.

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:DATABASE_URL -or $env:QX_ADMIN_PASSWORD) { throw 'Conexiones heredadas' }
docker run --rm --network none -v "$((Resolve-Path rust).Path):/src:ro" -v qx-billing-cargo:/usr/local/cargo -v qx-billing-target:/target -w /src -e CARGO_TARGET_DIR=/target qx-billing-rust:02 sh -ec 'cargo fmt --check && cargo check --locked --offline && cargo test --locked --offline && cargo clippy --all-targets --features lab --locked --offline -- -D warnings && cargo build --release --locked --offline'
node --env-file=.env.qubix.local rust/lab/issuer.cjs
```

El [ensayo](lab/issuer.cjs) crea una base privada en Qx-Suite con las migraciones de referencia y ejecuta [la prueba de integración](tests/issuer.rs) en Linux con la función `lab` habilitada. El token del laboratorio identifica la base antes de escribir. El ensayo utiliza solo empresas, claves y secretos sintéticos y libera los recursos temporales. Para repetir la regresión de 02 ejecutar `node --env-file=.env.qubix.local rust/lab/run.cjs` por separado después de compilar en release.

### Interfaz interna

[access::check](src/access/mod.rs) recibe el pool, las cabeceras, la empresa y el ambiente de la operación, una variante tipada y el proveedor de secretos. Requiere SELECT de identidad y configuración e INSERT en `audit_logs`. La cuenta del piloto carece de esos permisos de escritura. El tenant y actor provienen de la clave verificada. La autorización corresponde a una operación y un ámbito, sin permitir por sí sola recuperar un documento arbitrario. Para leer un recurso hay que limitar además la consulta por tenant, empresa y ambiente. Las lecturas históricas no requieren certificado vigente.

Para una nueva orden, la biblioteca informa `readyToIssue`, `reasonCodes`, `warnings`, `checkedAt`, `companyId` y `environment`. Un fallo de auditoría impide autorizar. La respuesta positiva es una comprobación previa. La reserva transaccional de 04 deberá revalidar permisos, configuración y titularidad. Las restricciones de envío de STAG continúan vigentes. QQ 03 no instala rutas de emisión.

- El proveedor `EnvironmentSecrets` consulta las referencias v1 de conexión y certificado exclusivamente dentro del ámbito y la huella esperados. El aprovisionamiento sigue a cargo de la aplicación existente. La extracción y verificación criptográfica del material de firma pertenecen a 06.
- La identidad para MR se obtiene de la FE 4.4 original mediante XMLTABLE. Se admite XML UTF-8 de hasta 1 MiB con comentarios y secciones CDATA. Antes del análisis se bloquean NUL, DTD y declaraciones de entidades. El XML debe estar bien formado y contener un único receptor directo con tipo y número de identificación coincidentes. La capa fiscal debe comprobar por separado la firma, los datos y la aceptación de la factura. Los permisos de lectura y escritura de MR son independientes.
- El esquema original carece de series 05, 06 y 07. `FISCAL_SEQUENCE_NOT_FOUND` bloquea cada tipo hasta que exista su serie. El ensayo de 03 mantiene el control previo y el de 04 instala las tres series mediante migraciones.

## Identidad transaccional · QQ 04

El [router de emisión](src/emission/http.rs) se prueba en memoria con Axum y PostgreSQL real. Es independiente del proceso y el proxy de lectura. Las escrituras quedan en SANDBOX y las notas requieren la característica `lab`. Ninguna ruta de creación está publicada. No hay llamadas a Hacienda.

Desde la raíz del worktree y con las mismas condiciones de aislamiento de 02, ejecutar la prueba siguiente. Construir antes la imagen de la sección 05 para incluir la validación XML. La primera ejecución de Cargo tras incorporar las dependencias de 04 requiere `cargo check --locked` para poblar el volumen local. A partir de entonces el laboratorio usa `--offline`.

```powershell
if ($env:DATABASE_URL -or $env:QX_ADMIN_PASSWORD) { throw 'Usar sesión sin conexiones heredadas' }
node --env-file=.env.qubix.local rust/lab/issuer.cjs emission
```

El ejecutor crea su base y rol efímeros en Qx-Suite, instala las 34 migraciones de referencia y genera ventas sintéticas y una NC total con STAG. Después ejecuta el [ensayo SQLx](tests/emission.rs) en la imagen Rust de 02. Repite las órdenes históricas por HTTP con una credencial distinta y comprueba identidad, huellas y efectos SQL. El [contraste con STAG](lab/emission.cjs) vuelve a leer y repetir una FE creada por Rust. Prisma solo se utiliza en el proceso de control. El proceso Rust trabaja sin Prisma.

### Contratos

- Desde `D=/api/v1/companies/{companyId}/fiscal-documents/{environment}`, usar `POST D/invoices` o `POST /api/v1/invoices` con empresa y ambiente en el cuerpo. La clave obligatoria `Idempotency-Key` conserva el ámbito histórico de tenant, empresa y operación. El emisor y la fecha se toman del servidor. La serie del punto queda bloqueada hasta confirmar documento, reserva y auditoría. La consulta de una identidad ya emitida sigue requiriendo autorización aunque el certificado haya caducado.
- Con `invoices:read`, usar `GET D/identity-by-idempotency` con `operation=fiscal-document.create.invoice`, `idempotencyKey` y `requestHash`, o `POST D/identity-by-fiscal-evidence` con la operación, la clave, `equivalenceContractVersion=fiscal-payload-equivalence.v1` y `fiscalPayload`. Una prueba no coincidente devuelve 404. La recuperación no asigna números. La evidencia decimal acepta hasta 13 dígitos enteros significativos y cinco fraccionarios. Los ceros iniciales se conservan para la huella de escritura y se omiten al comparar valores.
- En `POST /api/v1/invoices`, el controlador público v1 valida el formato de `issuancePoint` y usa el punto predeterminado. En `POST D/invoices` el punto explícito participa en la huella y selecciona la serie.
- `POST D/credit-notes` conserva la NC total de laboratorio. La huella incluye las líneas, el punto y los datos fiscales de la FE original. La ruta admite el motivo del DTO de STAG (`reason`) o el del servicio (`referenceReason`) y rechaza ambos juntos. `POST D/debit-notes` exige líneas explícitas. Ambas exigen una FE aceptada del mismo ámbito, referencia, motivo y evidencia de XML firmado verificado. Las reglas de correcciones parciales corresponden a 08.
- `POST D/receiver-messages` conserva el XML de entrada y la respuesta en Base64 dentro de la orden protegida. Comprueba identidad del comprador, clave, identificaciones, aceptación e importes. Las decisiones 05/06/07 crean una identidad y una intención persistente de preparación sin ejecutar el trabajo. La consulta `GET D/receiver-messages/{operationId}` requiere permiso de lectura. No hay correcciones automáticas. Los XML sintéticos de entrada acreditan correspondencia de datos, sin validar firma ni XSD en esta etapa.

### Esquema, conciliación y repetición

Una serie inicial de STAG puede comenzar en un valor configurado con `last_assigned` nulo. Un último asignado positivo debe corresponder al mayor número registrado en el mismo ámbito. El esquema de origen no incluye un saldo de apertura acreditado independiente. Una serie sin respaldo detiene la transferencia y el POST de esa serie devuelve 409 sin modificar datos. La migración no completa ni corrige numeración a partir de los contadores.

La [prueba de continuidad](tests/evidence/mod.rs) copia [un XML sintético de nueve bytes](tests/sample.xml) al almacenamiento temporal del contenedor desechable. Antes de migrar, tras migrar y en las repeticiones se consulta la referencia histórica, se lee el archivo y se cotejan su tamaño, SHA-256, documento, ámbito y certificado con los metadatos de artefacto, XML y envío. Se ensayan ausencia, alteración de igual tamaño, referencia rota y cambio de certificado. Al finalizar se elimina la copia temporal. El laboratorio no firma, valida XSD ni transmite.

El [mapa físico](schema.md) vincula los campos de Prisma al catálogo de PostgreSQL. Incluye los tipos SQL, nulabilidad, valores por defecto, precisión, restricciones, índices y enumeraciones. El comando anterior lo comprueba con el esquema migrado. Solo para regenerarlo tras una revisión de esquema, añadir `--write-map`. El directorio de trabajo Rust es `/src`, que contiene [migrations](migrations). SQLx registra versión y huella en `_sqlx_migrations`. No ejecutar dos autoridades de migración a la vez.

El esquema conserva las 32 tablas de STAG, incluido el tipo `FiscalDocumentType` que entiende su cliente Prisma. [0401](migrations/0401_receiver_series.sql) crea `receiver_sequences` con los tres tipos de MR restringidos por CHECK. La función `provision_receiver_sequences()` prepara los puntos activos de SANDBOX y se vuelve a ejecutar en cada llamada a `emission::migrate` para incorporar nuevos puntos. Las filas existentes conservan el contador. La reserva y la comprobación de acceso usan la tabla de la operación.

El laboratorio contrasta filas completas de `prisma.fiscalSequence.findMany({where:{tenantId,companyId,environment}})` con SQL antes de migrar, tras migrar y después de las operaciones y la repetición final. Utiliza notificaciones locales de PostgreSQL para pausar al escritor en cada control. La muestra contiene 11 series en `fiscal_sequences` y 9 en `receiver_sequences` (tres por punto habilitado). Compara sin exclusiones los conteos y las huellas de las 32 tablas originales, y las 38 tablas en las repeticiones. Las seis adicionales son las series MR, los mensajes, sus claves, trabajos, intentos y el registro de migraciones SQLx.

La vista [fiscal_sequence_review](migrations/0403_reconciliation.sql) concilia ambos grupos de series. Detener la transferencia si `SELECT * FROM fiscal_sequence_review WHERE reconciled IS NOT TRUE` devuelve filas. Las migraciones no reinician la numeración ni toman control de trabajos previos. Los trabajos históricos se mantienen bajo su responsable, incluso si existe una solicitud sin trabajo. No se modifica pg-boss.

## 05 · XML sin firma

[La función interna de preparación](src/emission/xml/mod.rs) recibe el pool, las cabeceras de autenticación, empresa y ambiente, tipo e ID de la orden de 04. Solo opera en SANDBOX y mantiene las notas detrás de la opción `lab`. Revalida ámbito, permiso de escritura, configuración del punto y certificado en una misma transacción de lectura y auditoría. No consume números ni modifica trabajos. Devuelve los bytes sin firma en memoria únicamente tras la validación. La firma, el almacenamiento de artefactos y las rutas públicas de preparación quedan fuera de este ensayo.

En FE, NC y ND los importes se recalculan en enteros de cinco decimales y se cotejan con los totales almacenados. Las cantidades deben poder representarse con tres decimales exactos. El IVA 01/10 conserva la base, impuesto y desglose a cero. La tarifa 08 con base cero permanece gravada. Con base positiva e impuesto que redondea a cero se conserva el bloqueo del clasificador de STAG. La tarifa 01/01 se reconoce en la preparación de datos históricos, separada de las altas v1.

El MR usa la fecha de confirmación guardada, el consecutivo del comprador y la clave del proveedor. Coteja la orden con su huella, la FE y la respuesta de Hacienda. Verifica receptor, emisor, decisión, motivo e importes. Conserva el total original aun en la aceptación parcial. Los XML entrantes de la muestra permiten verificar esa correspondencia. La validación XSD de esta etapa se aplica al XML generado por el conector.

La [imagen del laboratorio](../scripts/qq05-rust.Dockerfile) deriva de `qx-billing-rust:02`. Instala los dos paquetes de Python fijados por la referencia. Copia únicamente el validador, el manifiesto y los XSD. Reconstruye la ruta relativa de XMLDSig y normaliza sus saltos de línea a los del archivo versionado. El [validador](../src/modules/fiscal-documents/infrastructure/xml/xsd11/xmlschema-validator.py) recibe el XML por stdin, verifica las huellas locales y exige como única ausencia la firma de la raíz. Los errores XSD son locales. Un motor ausente, un esquema alterado o un tiempo de espera agotado se informan como errores técnicos 503. Se limita la concurrencia a dos procesos, con diez segundos y 64 KiB de salida por validación. No se heredan credenciales del proceso padre.

Desde el worktree, una vez preparada la imagen y los volúmenes de 02, ejecutar en orden. La compilación de la imagen puede requerir acceso al índice Python. Las comprobaciones XSD se ejecutan sin depender de la red.

```powershell
docker build -t qx-billing-rust:05 -f scripts/qq05-rust.Dockerfile .
docker build -t qx-billing-rust:06 -f scripts/qq06-rust.Dockerfile .
docker run --rm --network none -v "$((Resolve-Path rust).Path):/src:ro" -v qx-billing-cargo:/usr/local/cargo -v qx-billing-target:/target -w /src -e CARGO_TARGET_DIR=/target qx-billing-rust:05 cargo test --features lab --lib --release --offline --locked
if ($env:DATABASE_URL -or $env:QX_ADMIN_PASSWORD) { throw 'Conexiones heredadas' }
node --env-file=.env.qubix.local rust/lab/issuer.cjs emission
```

[La integración](tests/xml/mod.rs) comprueba XSD, errores locales, líneas y resúmenes. [El control Node](lab/emission.cjs) vuelve a serializar cinco documentos y [las variantes del receptor](tests/xml/variants.rs) con STAG. Compara las huellas SHA-256 del XML completo de cada par válido. Prisma se ejecuta solo en el control de referencia.

En el receptor v1, `name` sigue siendo obligatorio aunque se haya declarado `legalName` para el XML. La FE exige un correo de texto. La actividad opcional, los códigos de ubicación, el barrio y el nombre comercial admiten números o texto. Se conservan los ceros iniciales del texto y los tipos de la orden almacenada. Una ubicación parcial bloquea la preparación.

El laboratorio comprueba el DTO, el servicio y la fila persistida. Para las tres variantes de nombre, actividad y provincia comprueba también que agregar un hijo antes del cierre de la raíz produce un error. Otras quince facturas cubren presencia, ausencia y longitud de Barrio y NombreComercial. El [control de referencia sin red](lab/receiver_cases.py) ejecuta el mismo validador instalado en un proceso nuevo por XML. Un valor demasiado corto bloquea localmente la preparación con 422.

## 06 · Firma y evidencia

La integración de emisión ahora requiere [la imagen 06](../scripts/qq06-rust.Dockerfile) construida sobre 05. Añade paquetes mantenidos por Debian 12, la política v4.4 ya versionada y [el firmador](signing/xades.py). El proceso Rust envía por tubería el P12 y el PIN del proveedor de entorno de 03. Comprueba el SHA-256 del P12, la clave RSA de 2048 o 4096 bits, la vigencia y la identidad fiscal del titular. Para MR esa identidad es la del comprador. El aprovisionador conserva la responsabilidad de custodiar y revocar los secretos. La función interna `signing::activate` valida una huella ya aprovisionada en SANDBOX y registra el relevo en una sola transacción.

El [Anexo 2 de Hacienda](https://www.hacienda.go.cr/docs/ANEXOS_Y_ESTRUCTURAS_V4.4.pdf#page=84) y el contrato STAG fijan el perfil XAdES-EPES enveloped. libxmlsec procesa XPath, canonicalización exclusiva, dos referencias SHA-256 y firma RSA-SHA256. La identificación del certificado sigue el ejemplo de la página 88. [El verificador independiente JSR 105](signing/Verify.java) recibe únicamente el certificado público y los dos XML. Comprueba la política, las referencias, la firma y la igualdad del contenido fiscal. Se valida luego el XML firmado con XSD 1.1 estricto. El firmador Nest se conserva intacto.

El router de emisión expone `POST /api/v1/fiscal-documents/{id}/prepare-xml` para FE y, con la opción lab, para las notas. Las evidencias se leen en las rutas de empresa y ambiente de 04. Para invoices, credit-notes y debit-notes se usa `GET {recurso}/{id}/artifacts` y `GET {recurso}/{id}/artifacts/{artifactId}/download` con el permiso de lectura de cada recurso. Para MR se usa `GET receiver-messages/{id}/artifacts/{kind}` según el anexo OpenAPI. La consulta muestra los tipos disponibles. El almacenamiento local requiere `LOCAL_STORAGE_PATH` y respeta `LOCAL_STORAGE_REQUIRED_MARKER`. El conector verifica tamaño y huella antes de servir bytes. Las claves internas permanecen privadas. La migración 0601 incorpora la tabla número 39, `receiver_artifacts`, vinculada exclusivamente al MR. El piloto de lecturas continúa aislado.

El [ensayo](tests/evidence/signing.rs) reutiliza la integración de emisión indicada en 05. El lanzador [certificates.py](lab/certificates.py) crea material efímero en el contenedor y un almacén temporal. Se prueban las seis órdenes, la rotación, los fallos de credenciales, los accesos cruzados y la relectura posterior al vencimiento. La interfaz interna `record_response` recibe el resultado simulado con el identificador de operación y el consecutivo ya resueltos por el trabajador. Conserva los bytes sin decidir el estado ni realizar llamadas a Hacienda. El ensayo no establece confianza en certificados de producción ni habilita envíos.

### 06-R1-A · Factura de proveedor

La reserva conserva los bytes originales y el cotejo con la aceptación de la FE. Al firmar un MR, el trabajador recupera ese mismo XML de la orden bloqueada. Antes de solicitar la firma de la compradora, comprueba la firma XAdES del proveedor con JSR 105, el perfil y la política, el XSD firmado y la identidad fiscal del emisor mediante el tipo y número obtenidos de la misma factura. Una orden guardada sin firma verificable queda bloqueada localmente. El fallo no representa una respuesta de Hacienda.

En SANDBOX el servidor fija la confianza en certificados públicos concretos mediante `BILLING_SUPPLIER_CERT_SHA256`, una lista de huellas SHA-256 del DER en hexadecimal minúsculo separadas por comas. Si falta la configuración, se bloquea la firma del MR. Los datos de la orden no configuran la confianza. En el ensayo, [el lanzador](lab/certificates.py) genera un proveedor B y un segundo titular C para el control de identidad, fija sus dos huellas y deja fuera una tercera hoja con la identificación de B. No entrega los P12 ni los PIN de estos proveedores al proceso Rust. Se usan únicamente datos sintéticos dentro del contenedor.

La [prueba VA](tests/evidence/signing.rs) cubre las tres decisiones sobre FE firmadas, el original sin firma, el detalle modificado tras firmar, el titular C en una factura que declara B y una firma fuera de la lista de confianza. Los cuatro errores se comprueban después de persistir la orden y su trabajo. Se cotejan tablas, auditoría y archivos antes y después.

### 06-R1-B · Continuar una preparación v1

La FE puede continuar en READY_FOR_XML o, con su intento pendiente de `v4.4/serializer-v1`, en XML_GENERATED, XML_VALIDATED o SIGNED. La preparación bloquea el documento y el intento, compara el XML original y su SHA-256 con la reconstrucción y conserva la clave de almacenamiento. Una discrepancia bloquea la firma. Al completar, actualiza la misma fila y suma un intento. Una repetición autorizada devuelve la evidencia verificada ya existente.

El almacén registra los archivos nuevos de cada transacción de firma o respuesta. En una reversión elimina únicamente los enlaces que creó, verificando el dispositivo y el inodo. Si falla la confirmación de PostgreSQL, consulta el estado de la transacción antes de limpiar. Si el estado queda indeterminado, conserva los archivos para evitar borrar una operación confirmada. El [ensayo de reanudación](tests/evidence/resume.rs) compara IDs, contadores, archivos, auditoría y descargas en dos conexiones y provoca errores SQL durante la escritura y la confirmación.

### 06-R1-C · Preparación v1

En el router de ensayo, `POST /api/v1/fiscal-documents/{id}/prepare-xml` responde 201 al preparar, reanudar o repetir con éxito. Devuelve el identificador de documento y de artefacto, estado, versión de esquema, ambas huellas, fechas UTC de firma y verificación e identificador del certificado. El estado de la FE es READY_TO_SUBMIT. La interfaz no solicita entrega ni crea envíos.

La [habilitación de notas](src/emission/signing/preparation.rs) se comprueba también al recuperar una firma. Requiere la compilación `lab` y SANDBOX. La integración usa `NODE_ENV=test`, proveedores simulados y la habilitación de NC desactivada. NC y ND quedan en XML_VALIDATED. Una NC total puede pasar a READY_TO_SUBMIT cuando cumple la habilitación de referencia y coincide con la FE aceptada. Si la firma ya existe, se conserva al cambiar de estado. La ND nunca obtiene esa excepción.

El ensayo contrasta [ocho configuraciones](tests/evidence/notes.json) con la función de STAG en un contexto aislado sin clientes de red. Los valores de esa matriz solo se usan para evaluar condiciones. Los procesos que prueban la promoción y la denegación HTTP tienen proveedores simulados y carecen de secretos de firma. La ruta permanece fuera del piloto de lectura.

## 07 · Ejecución durable en el laboratorio

Desde `billing`, con Docker Linux y el mismo Qx-Suite desechable de 06, ejecutar `node --env-file=.env.qubix.local rust/lab/issuer.cjs delivery`. El lanzador crea su propia base, rol, firmas y almacenes temporales. Instala las migraciones SQLx, ejecuta las pruebas de [entrega](tests/delivery/mod.rs) y destruye exclusivamente esos recursos al finalizar. La prueba usa la imagen de 06 y `nginx:stable-alpine`. El verificador de cada llamada consulta PostgreSQL por otra conexión antes de responder. Las pruebas de 04–06 siguen ejecutándose por separado con el argumento `emission`.

El binario predeterminado conserva el piloto de lectura. La compilación con `--features lab` habilita dos procesos independientes. `billing-read` con `BILLING_PROCESS=api` monta las rutas de escritura y lectura. `billing-worker` consume una partición de empresa. Ambos requieren `NODE_ENV=test`, proveedores reales desactivados y la empresa SANDBOX indicada por `BILLING_STAG_ALLOWED_COMPANY_ID`. Una empresa protegida mediante `DEMO_STAG_PROTECTED_COMPANY_ID` queda excluida. La ND permanece bloqueada para transmisión y la NC conserva la habilitación de 06. La API conserva los permisos v1, incluido `invoices:write` para consultar un envío. El identificador de la orden inicial sobrevive a rotaciones de clave. El trabajador comprueba si la clave que autorizó el envío sigue habilitada antes de cada llamada.

[Nginx](delivery.conf) dirige las rutas del conector a la API, hereda [los límites](proxy.inc) y no almacena ni reenvía respuestas o solicitudes. El ensayo reemplaza solo la dirección interna del backend por un enlace de prueba en el espacio de red privado de Rust. Este enlace puede retener un 202 ya confirmado para obtener un 504 real. Después de un 502 o 504 el cliente recupera la misma identidad. No solicita otro documento ni cambia la clave idempotente.

### Política, historial y recuperación

[0701](migrations/0701_delivery.sql) amplía los trabajos de 04. Cada operación mantiene un único cursor. El trabajador reserva con bloqueo por empresa durante la admisión, bloqueo de fila con `SKIP LOCKED`, UUID de propietario y versión creciente. Confirma el intento antes del HTTP y libera la conexión. El resultado, los archivos, la fecha siguiente y el cambio de estado se confirman juntos tras verificar de nuevo propietario, versión y vigencia. Una reserva de POST perdida solo permite consultar. La vista `fiscal_work` conserva el estado actual y `fiscal_attempts` registra la secuencia por fase. `fiscal_queue_metrics` expone profundidad, edad, vencidos, resultados inciertos, consultas, errores, revisiones y tiempo de decisión por empresa y ambiente.

La política se fija al admitir la orden o al adoptar un pendiente. Prefijo `BILLING_QUEUE_` para todos los ajustes siguientes.

| Parámetro | Valor predeterminado | Función |
|---|---:|---|
| PREPARE_MR, TOKEN, VALIDATE, POST, QUERY | 2, 6, 3, 3, 10 | Presupuestos acumulados por fase |
| AGE | 86400 | Segundos hasta revisión |
| LEASE | 30 | Segundos de reserva |
| DELAY_MS, CAP_MS | 1000, 60000 | Espera exponencial con variación, respetando Retry-After |
| CONCURRENCY | 1 | Máximo de reservas concurrentes por empresa y ambiente |

`SPEC10_SINGLE_STAG_POST` conserva un único POST fiscal por defecto. Solo el ensayo con valor explícito `false` en API y worker permite reanudar un POST descartado de forma concluyente. Los callbacks se registran como avisos y recuperan el cursor existente. No cambian el dictamen ni acortan esperas.

### Autorizar una revisión

El worker registra `submission.review-required` y deja una alerta persistente en la vista. Para continuar la misma orden usar la ruta autorizada `POST …/{id}/submission/reconcile` con `X-Review-Reason` igual a `VERIFY_RECEIPT`, `CREDENTIALS_RESTORED` o `PROVIDER_RECOVERED`. La conciliación de MR exige lectura y escritura. Un trabajo activo conserva su curso. Los terminales permanecen cerrados. [La autorización](src/emission/delivery/review.sql) bloquea el cursor y deja una sola concesión por revisión, con actor, operación, motivo, número, fase, continuación, límites y vencimiento auditados en la misma transacción.

Antes de un POST se puede volver a preparar el MR o renovar TOKEN y continuar en VALIDATE o POST, según la evidencia. Se exige un historial completo sin consultas ni transmisiones posibles. Cada reserva previa de POST debe acreditar que no hubo escritura. Tras un acuse, una consulta previa, un resultado incierto o historial incompleto solo se permite TOKEN seguido de QUERY con la identidad original. El worker vuelve a validar al actor y los requisitos de ejecución.

[La migración 0702](migrations/0702_review.sql) guarda en el cursor el límite de la concesión por fase y su vencimiento. Cada fase necesaria que haya agotado su presupuesto dispone de un intento más sobre el total ya utilizado, incluido el importado. Las fases que aún disponen de intentos mantienen su presupuesto original. No se acumulan ampliaciones sin usar. La fecha más temprana es la mayor entre la programación anterior y la autorización. Desde ahí se concede el mayor entre AGE y dos reservas LEASE, para permitir la preparación y renovación incluso con AGE menor que una reserva. El primer límite alcanzado vuelve a exigir revisión. Se preservan creación, política de admisión y contadores. [El ensayo VE](tests/delivery/resume.rs) cubre concesión simultánea, credencial revocada, espera previa al POST, fallos persistentes, pérdida de reserva y consulta posterior al envío.

El único [transporte](src/emission/delivery/provider.rs) de este ensayo es HTTP de bucle local en `BILLING_SIMULATOR_PORT`. No usa DNS, redirecciones ni reintentos internos. Las credenciales se obtienen de referencias de empresa y ambiente. Los tokens del simulador se conservan en un directorio privado efímero `BILLING_TOKEN_DIR` separado de los XML, fuera de los trabajos y registros. Si falta el token se programa otra autenticación. Para MR el simulador exige clave y consecutivo, identidad de la compradora y evidencia con el consecutivo correcto. El formato de consulta por clave y consecutivo es exclusivo del ensayo. No acredita el contrato de un proveedor real. Una respuesta de la FE sola exige revisión.

### Intentos y transmisiones

El vencimiento de `AGE` provoca una revisión local aunque la fecha mínima de red siga en el futuro o estén ocupadas las plazas de envío de la empresa. Se respeta una reserva vigente. Si también ha caducado la reserva, el intento conserva su error de vencimiento y el cursor registra la revisión por edad en la misma transacción. Durante la revisión y al autorizar la continuación se mantiene cualquier plazo de red pendiente, incluido `Retry-After`. [El ensayo VD](tests/delivery/age.rs) contrasta las marcas de tiempo con el primer acceso real al simulador después de la autorización.

Para admitir una reserva, el worker cuenta las reservas vigentes de la empresa en el mismo ambiente. Tras la admisión, ese total debe respetar tanto el tope de la candidata como el menor tope de las reservas vigentes. La consulta se ejecuta con el bloqueo transaccional por empresa ya adquirido. Las órdenes sin reserva y las reservas caducadas o liberadas dejan la capacidad disponible. [El ensayo V6](tests/delivery/concurrency.rs) comprueba los dos órdenes de llegada con topes distintos, plazas simultáneas, revisión por edad y relevo de pg-boss.

Cada reserva consume un intento de fase en `fiscal_attempts`. Los contadores `post_count` y `attemptCount` reflejan transmisiones posibles o efectivas, incluida una reserva en curso. Si falta el token antes del POST se programa TOKEN con continuación POST. Si falla la conexión antes de escribir se reprograma la misma fase. Solo el cierre con propietario y versión vigentes puede liberar el cupo de transmisión, al registrar el fallo local en la misma transacción. El intento y su espera se mantienen. Las fechas de transmisión se toman de la reserva cuando se confirma una transmisión posible o efectiva.

Una reserva perdida, un error al escribir o una respuesta ambigua conservan el cupo consumido. Solo se puede consultar la identidad original o pasar a revisión. [El ensayo VC](tests/delivery/recovery.rs) contrasta PostgreSQL con el simulador, un puerto de loopback cerrado y un receptor que corta la conexión tras leer una parte de la petición.

### Relevo controlado

Antes del primer reclamo, transferir junto a cada orden una copia completa de la política de admisión como quinto parámetro de `adopt.sql`. La transferencia valida los diez límites enteros, el tope respecto de la espera y el booleano `single`. Si falta un valor, la inserción no crea exactamente un cursor o pg-boss no confirma exactamente un trabajo, revertir la transacción completa. Una vez confirmada, contrastar política, fechas, identidad y contadores antes de reactivar el consumo. Un cursor importado sin política queda bloqueado. Los workers pueden imponer POST único aunque la política transferida permita repetir.

[El control de ensayo](lab/delivery.cjs) llama al servicio de STAG y a su adaptador pg-boss en una partición detenida. El mismo cliente PostgreSQL ejecuta la reserva pública de pg-boss, [la adopción](lab/adopt.sql) y la confirmación pública. El ensayo revierte una transferencia y la repite. El ID de origen es único. Solo se permite envío con trabajo confirmado y estado QUEUED sin intento previo. Los estados inciertos pasan a consulta, respetando presupuestos y fechas del registro anterior. Ninguna consulta escribe en tablas privadas de pg-boss. El ensayo integral de ida y retorno de particiones corresponde a 09.

## Evidencia del piloto de lectura

- [Acceso temporal](lab/access.sql) limitado a cinco tablas y columnas concretas. [Pruebas](lab/run.cjs) de denegación incluso sin el valor predeterminado de solo lectura. Comparación de todas las filas y columnas antes y después de Rust. NestJS registra auditoría y uso de claves, por lo que la comprobación de NestJS omite esas dos tablas. No registrar por consola las filas ni las credenciales.
- [Cabeceras, métodos y comparación por campo](lab/checks.cjs). Se valida cada fecha de error y se normaliza solo esa marca temporal. El identificador de correlación es fijo en la comparación. El código SQL devuelve exclusivamente la proyección pública y vuelve a comprobar la autorización al obtener el documento. La empresa y el ambiente proceden de las relaciones en PostgreSQL. La comprobación adicional del ambiente en el recurso cubre la ausencia de ambiente en la ruta de lectura v1.
- [Límites compartidos](proxy.inc) fijados antes de comparar. Para la sonda aislada se admiten dos XML sintéticos de 1 MiB cada uno, en Base64, con envoltura JSON hasta 3 MiB. El límite es del laboratorio, pendiente del contrato externo del MR. Un servidor desechable [independiente](lab/transport.conf) procesa el POST de prueba, guarda un trabajo ajeno a las tablas fiscales y pierde la respuesta. La recuperación se hace con la misma identidad. La sonda nunca se monta en el servidor de lectura. Esta comprobación mide el transporte, no acredita aún el trabajador fiscal de 07.
- [Medidas](lab/measure.cjs) con los límites previos de [01](../scripts/qq01/fixtures.json). Mismas FE en la misma base durante toda la serie. Dos procesos nuevos por versión en orden Nest, Rust, Rust, Nest. Límites comunes de 2 CPU y 1 GiB, Nginx y cliente idénticos. Cuatro calentamientos y dos rondas de 20 GET por proceso con dos clientes. Percentiles por rango superior. Mediana de las cuatro rondas para cada métrica. Arranque desde la señal de inicio del proceso hasta la primera respuesta lista a través del proxy. Excluye creación de contenedores. CPU de proceso de usuario y sistema y RSS muestreada del servidor por `/proc/1/stat`, incluyendo todos los hilos. El cliente se mide aparte. Las cifras no se comparan directamente con Windows en 01, donde ts-node y el cliente compartían proceso.

## 08 · NC y ND por orden expresa

Desde `billing` ejecutar `node --env-file=.env.qubix.local rust/lab/issuer.cjs adjustments`. El ensayo crea su propio rol, base y certificados sintéticos en Qx-Suite. Usa la imagen Rust 06, Nginx y el proveedor de loopback de 07. La API y el worker requieren la compilación `lab`, `BILLING_SIMULATED_ADJUSTMENTS=true`, `NODE_ENV=test`, `USE_REAL_HACIENDA=false`, `EMAIL_USE_REAL=false`, SANDBOX y la empresa explícitamente permitida de 07. Una empresa protegida queda excluida. Sigue desactivado `CORRECTIVE_NOTES_STAG_ENABLED`. La referencia NestJS, el piloto de solo lectura y el laboratorio v2 conservan sus restricciones.

Usar `D = /api/v1/companies/{companyId}/fiscal-documents/SANDBOX`. Enviar a `POST D/credit-notes` o `POST D/debit-notes` con `X-API-Key`, `Idempotency-Key` y JSON. Sustituir el ID del ejemplo por el de la FE aceptada de esa empresa. La orden puede ser una devolución parcial como esta.

```json
{
  "sourceDocumentId": "00000000-0000-4000-a000-000000000001",
  "adjustment": "PARTIAL",
  "referenceCode": "02",
  "referenceReason": "Ajuste de cantidad",
  "lines": [{
    "lineNumber": 1,
    "cabysCode": "8313100000100",
    "description": "Ajuste",
    "unitMeasure": "Unid",
    "quantity": "1",
    "unitPrice": "400",
    "taxAmount": "52",
    "taxCode": "01",
    "taxRateCode": "08",
    "taxRate": "13"
  }]
}
```

| Recurso | adjustment | Verificación |
|---|---|---|
| credit-notes | TOTAL | Incluir todas las líneas en orden y cubrir exactamente la FE, con igualdad decimal. Omitir el atributo de FE `transactionType`. Se conserva el bloqueo de una segunda NC total. |
| credit-notes | PARTIAL | Cada línea identifica el número, CABYS y unidad del original. Se admiten varias órdenes parciales con claves distintas. La aplicación establece las cantidades, los importes y el máximo comercial. |
| debit-notes | INCREASE | Cada línea identifica por su número, CABYS y unidad una misma línea de la FE. No se permite repetir su número dentro de la ND. La aplicación decide la cantidad y el precio válidos del incremento, que pueden diferir de la FE. |

El vínculo de la ND se comprueba al crear, preparar y admitir la orden y antes de transmitirla. Una discrepancia en el alta devuelve 400 `INVALID_ADJUSTMENT_LINE` sin reservar numeración. La consulta autorizada de un envío anterior conserva su identidad y evidencia firmada. No se infiere ninguna ND de un resultado de cobro o de Hacienda. [VC](tests/delivery/adjustments/debit_lines.rs) contrasta las líneas de la orden con el XML firmado que recibe el simulador.

El código y el motivo siguen el contrato de referencia. Las cantidades son cadenas con hasta tres decimales, los importes admiten cinco. La empresa, el ambiente, el emisor, el receptor, la moneda, las condiciones y el punto se cotejan con los datos persistidos. La referencia guarda el tipo 01, la clave y la fecha de emisión. El [control de origen](src/emission/accepted.sql) exige una FE con envío aceptado, XML firmado verificado y huellas coincidentes con el perfil v4.4 de este ensayo. Se comprueba el XSD antes de confirmar la asignación. Un error revierte la operación. La misma clave por empresa y operación recupera el documento con 201, un cambio de contenido devuelve 409.

Con el permiso `credit-notes:write` o `debit-notes:write` correspondiente, preparar mediante `POST /api/v1/fiscal-documents/{id}/prepare-xml` y solicitar el envío mediante `POST D/{recurso}/{id}/submit`. La preparación síncrona dispone de 60 s de espera en Nginx para dos comprobaciones XSD, firma y verificación independiente. Las otras rutas conservan 5 s y el proxy mantiene desactivado el reenvío. El 202 entrega la identidad del envío. Consultar `GET D/{recurso}/{id}/submission` y conciliar mediante `POST D/{recurso}/{id}/submission/reconcile` con las mismas reglas de 07. Usar el permiso de lectura específico `credit-notes:read` o `debit-notes:read` para `GET D/{recurso}/{id}/artifacts` y `GET D/{recurso}/{id}/artifacts/{artifactId}/download`.

El [ensayo de ajustes](tests/delivery/adjustments.rs) usa dos FE originales, una NC total, dos parciales y dos ND. Compara identidades, XSD, firma, huellas, respuestas y cambios de tablas. Los resultados fiscales terminales no cambian la factura original ni crean otros documentos.

### Código de referencia de NC y ND

En cada orden, `referenceReason` expresa el motivo obligatorio. El contrato de líneas de venta admite los siguientes códigos para NC total, NC parcial y ND de incremento.

| `referenceCode` | `referenceCodeOther` | Condición |
|---|---|---|
| 01, 02, 04, 05, 06, 07, 08 | Omitir el campo | Se conserva el formato de las órdenes anteriores. |
| 99 | Texto obligatorio | Al menos 5 caracteres útiles y hasta 100 caracteres Unicode en la entrada completa. |

Para contar el mínimo se excluyen los caracteres de la propiedad `Default_Ignorable_Code_Point` de Unicode 17, incluso intercalados, y después los espacios en ambos extremos. El [validador local](src/emission/adjustment.rs) usa los intervalos de esa propiedad sin consultar la red. El máximo incluye caracteres de formato, espacios y saltos de línea. Este conteo conserva el texto original en la orden, la huella y la firma.

El texto de 99 se conserva íntegro en la huella y en `referenceSnapshot.codeOther`. El XML lo incluye una sola vez en `CodigoReferenciaOTRO`, entre `Codigo` y `Razon`. El motivo sigue siendo independiente. Un valor nulo o un campo improcedente da 400. Al cambiar solo el detalle y repetir la clave se obtiene 409.

Este contrato carece de las modalidades financieras de NC (09), ND (10) y NC por exoneración posterior (12). Rechaza los tres códigos en ambas notas. Se conserva la recuperación autorizada de órdenes previas. El conector no completa ni vuelve a firmar referencias históricas incompletas. [VB](tests/delivery/adjustments/reference.rs) comprueba los casos por HTTP y lee las referencias del XML firmado.

### Antigüedad de la factura de referencia

La FE propia y aceptada se puede referenciar hasta su décimo aniversario inclusive, con la misma hora local de Costa Rica (UTC−06) y precisión de milisegundos, como en la base. Si la fecha de origen es el 29 de febrero, el aniversario en un año no bisiesto cae el 28 de febrero. Se suman 120 meses de calendario. `FechaEmisionIR` conserva el instante de la FE.

El [control de fecha](src/emission/reference_age.rs) usa el reloj del servicio. Desde el siguiente milisegundo, el alta, la preparación y la admisión de una NC o ND devuelven 409 `CORRECTION_REFERENCE_EXPIRED`. El trabajador vuelve a comprobar el límite y deriva a revisión el trabajo vencido antes de transmitir. Siguen disponibles las consultas autorizadas, la conciliación de envíos, los archivos y las repeticiones idempotentes.

[VD](tests/delivery/adjustments/anniversary.rs) ejecuta procesos desechables con un instante fiscal fijo solo en la compilación `lab` del simulador de ajustes. La API no acepta una fecha del cliente. Los certificados, las reservas de trabajos y los reintentos conservan su propio reloj.

### Límite fiscal de las NC

Billing compara en la moneda original y con cinco decimales los importes con impuestos. Por factura deben cumplirse `NC aceptadas + NC comprometidas + nueva NC ≤ FE + ND aceptadas`. El [cálculo](src/emission/credit_limit.rs) incluye las notas históricas de la misma empresa y ambiente. Cuenta una sola vez cada documento, aunque existan varias credenciales, consultas o descargas. Las ND pendientes, inciertas o rechazadas no dan margen. El importe comercial y las cantidades siguen a cargo de la aplicación.

El alta confirmada reserva el importe de la NC, incluso antes de firmar. La reserva se mantiene durante el envío, ante incertidumbre y en revisión manual. Una aceptación la confirma sin duplicarla. Solo se libera con rechazo acreditado o descarte definitivo auditado sin envío. El exceso devuelve 409 `CREDIT_NOTE_FISCAL_LIMIT_EXCEEDED`. Una contradicción fiscal devuelve 409 `CREDIT_NOTE_HISTORY_INCONSISTENT`. La autorización y la recuperación idempotente preceden al cálculo para una orden nueva. Se vuelve a comprobar antes de firmar y transmitir. El exceso no impide conciliar lo ya enviado. El [ensayo de acumulación](tests/delivery/adjustments/accumulated.rs) se ejecuta al final de `adjustments`, separado de los conteos de las siete operaciones iniciales.

## 09 · Relevo local reversible

En la rama `qubix/billing`, desde `billing-rust/billing`, con el entorno, las imágenes y los volúmenes de 02 y 06, Qx-Suite saludable y las variables locales de QQ, ejecutar los comandos en serie. La prueba utiliza el target de Cargo compartido.

```powershell
node --env-file=.env.qubix.local rust/lab/issuer.cjs transition
```

[Controlador del ensayo](lab/transition.cjs) · [barrera de escritura](lab/transition.sql) · [verificación HTTP y SQLx](tests/delivery/transition.rs) · [inventario de contratos](../scripts/qq01/contracts.csv).

La prueba abarca la partición desechable completa. Crea una base y un rol privados, instala las 34 migraciones de referencia y las de SQLx y monta un volumen anónimo de objetos. Cada arranque Nest verifica el manifiesto de ce9a74c y copia desde el volumen de solo lectura a su almacén temporal marcado, conservando las claves y bytes. El módulo de prueba utiliza el adaptador pg-boss original en lugar de la cola efímera de test. Mantiene deshabilitados el consumidor Node, el correo, Hacienda real y las capacidades fiscales de STAG. El servicio de simulación y Nginx comparten el espacio de red de prueba, sin publicar puertos.

### Salud del consumidor durante la escritura

El comando `transition` anterior incluye VB. A través de Nginx, `GET /health/live` comprueba la API y `GET /health/ready` indica la base en `details.database.status` incluso cuando el HTTP es 200. El piloto de solo lectura conserva su contrato. Para observar al consumidor de escritura, abrir una conexión nueva a **la misma base** y escuchar `billing_sandbox_` seguido del UUID de la empresa en minúsculas sin guiones. Ejemplo en psql para la empresa B del ensayo, con autocommit y sin agrupar las sentencias en una transacción.

```sql
LISTEN billing_sandbox_bbbbbbbb00004000a000000000000001;
SELECT pg_sleep(3);
```

[El bucle de consumo](src/emission/delivery/worker.rs) envía una notificación al terminar una vuelta correcta, incluso si no hay filas, con frecuencia máxima de una por segundo. Solo comunica un UUID técnico nuevo en cada arranque, independiente de credenciales y reservas. El envío tiene 500 ms de presupuesto y ocurre fuera de las transacciones fiscales. Un error o una espera en el bucle no emiten señal. El observador no crea trabajo. En esta base privada la notificación es telemetría, sin valor de autenticación ni de autorización.

Esperar una notificación nueva durante 3 s tras confirmar `LISTEN`, con límite total de 4 s por observación incluida la conexión local. Abrir una sesión nueva en cada control para descartar mensajes anteriores. En reposo, si la base sigue disponible y el plazo vence, marcar el consumo sin confirmar. Tras un reinicio exigir otra identidad. Si se supervisa continuamente, repetir sin pausas y descartar cada resultado al terminar la ventana siguiente. Un error de conexión invalida la medición. Con varias réplicas una señal acredita únicamente a su emisor. Durante una operación larga comprobar también fases, reservas e intentos antes de diagnosticar una parada. Nunca retransmitir a partir de la sonda.

[VB](tests/delivery/transition/health.rs) observa a B sin filas de cola, antes del arranque, en reposo, después de SIGKILL, con el nuevo proceso bloqueado en PostgreSQL y tras liberarlo. Contrasta el canal de A y la identidad del emisor. Mantiene la API activa y comprueba el estado HTTP completo, huellas, archivos y contadores del simulador durante la prueba.

### Procedimiento y criterios de detención

1. Comprobar la configuración contra `nginx -t` y `-T`. El indicador local `/qx-state` acredita la configuración recargada después de drenar las conexiones anteriores. El proxy no admite seleccionar el escritor desde la petición. Al pausar devuelve 503 a una nueva escritura. En caso de respuesta dudosa recuperar la misma identidad, sin inventar una orden.
2. Detener admisión, productores y consumo anterior. La fila `qx_owner` se bloquea contra los escritores de las tablas fiscales durante el relevo. Comprobar reservas e intentos sin concluir, trabajos sin dueño y diferencias de series con `fiscal_sequence_review`. Un intento no concluido detiene este procedimiento. Conservar el registro para conciliación por identidad según 07. Un `REQUESTED` histórico sin trabajo se registra en custodia manual en `qx_hold`. Carece de permiso para retransmitir.
3. Con ambos servicios retirados, reservar la tarea de pg-boss, comprobar su vínculo y presupuesto y aplicar [adopt.sql](lab/adopt.sql) y `complete` por el adaptador público en la misma transacción. Confirmar el saldo, el historial, el hash y el tamaño de los objetos antes de activar Rust. Un trabajo extra, faltante o inconsistente bloquea la reapertura. Las rutas de escritura se activan en Nginx solo para la autoridad elegida.
4. Mantener una empresa autorizada por proceso. Tras completar las operaciones compartidas, pausar y detener Rust para la reversión. Mantener las reservas económicas y trabajos de MR, NC parcial y ND, incluidas las fechas y los contadores. No admitir altas exclusivas ni callbacks mientras están suspendidos. Nest recupera las ventas y los XML compatibles desde el estado actual. Para consultar o reanudar las operaciones exclusivas, el operador debe devolver la partición a Rust con la misma barrera de admisión, comprobar la identidad y reanudar los cursores persistidos. Nunca recuperar una instantánea antigua sobre la venta nueva.

### Continuidad y límites del ensayo

| Consumidor o función | Tratamiento |
|---|---|
| Integración v1 de 3082 e Inventori | Mantener el contrato y recuperar por la clave de la misma orden. En la ventana Nest de este ensayo solo se reabren FE, consulta por ID, listado y descarga, seguimiento y solicitud de envío FE. La preparación, conciliación y las rutas distintas se bloquean. Las nuevas FE quedan registradas sin envío hasta una orden posterior. |
| Ajustes y Mensaje Receptor | Responsable Rust. En pausa, responder 503 y conservar la orden. Las consultas de sus entregas y evidencias vuelven por su ruta al reabrir Rust. Verificar que un rechazo del comprador no genera una nota ni una FE. |
| Usuarios, JWT, administración, alta, catálogos, tiquetes, PDF y correo | Conservar código, autorizaciones, datos y almacenes v1. Fuera del proxy fiscal de prueba. Para consumidores históricos mantener la referencia en un acceso separado, con permisos de consulta y sin asignación ni consumo sobre la partición transferida. No retirar ese acceso sin inventario, validación del solicitante y alternativa probada. |
| Laboratorio v1 y módulos v2 | Siguen aislados y sin promoción. El ensayo no presupone consumidores nuevos ni migra sus decisiones comerciales. |

Suspender ante doble envío, pérdida de archivos, discrepancia en serie o histórico, regresión de autorización, titularidad dudosa o superación de los umbrales del piloto. La [comparación de lecturas](lab/measure.cjs) conserva la carga y los límites fijados en 01. Los tiempos de esta prueba incluyen esperas físicas del laboratorio y no son un SLA. No equiparar el proveedor local con una aceptación oficial.

El control de la instalación desechable combina procesos excluyentes, Nginx, una barrera SQL y etiquetas de conexión definidas en el lanzador. `application_name` no autentica un rol. No exportar esos disparadores como seguridad de un servidor compartido. Para un despliegue se necesitarían roles exclusivos, permisos y operadores propios y validación externa independiente. El proceso Rust carece de Prisma. La preparación de la referencia, el control del laboratorio y el traspaso por la biblioteca pública de pg-boss requieren Node. Permanecen Python, el validador de esquemas y los verificadores de firma de la imagen 06.

### Reanudación del lote de cinco operaciones

El [observador de transición](tests/delivery/transition/batch.rs) sigue los mismos tres MR y dos notas de A que se congelaron antes de volver a Nest. Coteja sus identidades, políticas, reservas, intentos y POST del simulador. Con una sola plaza, las tres firmas de MR y las cuatro fases de red de cada orden comparten el mismo trabajador. El límite de 250 sondeos de la primera operación no abarcaba las 23 fases del lote.

Se usan dos límites de observación. Una reserva completa de 30 s sin avanzar en reservas o intentos terminados produce `BATCH_STALLED` si hay trabajo exigible. Las fechas futuras se respetan. El lote entero tiene un límite monotónico de 150 s desde la reapertura, equivalente a cinco ventanas de reserva. Ningún avance reinicia ese límite. Un cambio de identidad, una reserva vencida, una duplicación o un terminal incompatible generan un error con el diagnóstico de los cinco trabajos. Después se mantienen los controles de aceptación por identidad, XML, referencia y secuencias.

Para reproducir el borde temporal, ejecutar en serie desde `billing` los siguientes comandos sobre bases desechables distintas.

```powershell
node --env-file=.env.qubix.local rust/lab/issuer.cjs transition slow-resume
node --env-file=.env.qubix.local rust/lab/issuer.cjs transition
```

Solo el primer comando verifica en pausa que, sin consumidor, el observador devuelve `BATCH_STALLED` y las tablas fiscales y los contadores permanecen intactos. Al reanudar, introduce dos segundos de latencia local por confirmación de intento mediante un disparador limitado a la base temporal. La demora mínima de las 23 confirmaciones es de 46 s. Compara los 250 sondeos originales y la observación de conjunto sobre la misma ejecución. La prueba ordinaria carece de ese disparador y de la pausa de control. Ninguna variante cambia las políticas de entrega, los tiempos HTTP o el presupuesto del lanzador.

## VT04 · Una FE consolidada y su seguimiento

Esta ruta es distinta del piloto de lectura. El cliente local de Afiliaciones usa el API v1 de Rust en `http://billing-api:3000`. Desde la vista de períodos, la confirmación registra la orden con su punto de emisión, líneas y receptor. El despachador crea la FE por idempotencia, prepara el XML con validación XSD, firma y verificación, solicita una entrega y sigue el mismo expediente. En Pagos → Por cobrar se puede recuperar el XML firmado y, tras una resolución autenticada, el de respuesta. Se requieren los permisos de pagos y de consulta fiscal. El estado de preparación conserva su función comercial. La decisión fiscal y la referencia externa se actualizan junto con la auditoría.

### Componentes y condiciones de arranque

- Construir desde este directorio completo. [build.rs](build.rs) verifica las huellas de los cortes congelados con saltos LF. Extrae el protocolo y libcurl de [VT03](vt03/main.rs) y [su transporte](vt03/tls.rs), que mantienen la validación del token y destinos de VT01. Solo al compilar el laboratorio extrae la preparación del emisor de [VT02](vt02/vt02.rs). No se ejecutan programas de diagnóstico en el servicio. Para el flujo de FE, se conserva [la firma habitual](src/emission/signing) y el almacenamiento local. El [trabajador](src/emission/delivery/worker.rs) decide la fase, y [el adaptador HTTPS](src/emission/delivery/https.rs) llama directamente a libcurl.
- Imagen de herramientas `qx-billing-rust:06`, base Linux Debian con libcurl, validador XML Schema 1.1, xmlsec, lxml, cryptography y verificación Java. Se necesitan todas las migraciones del esquema de Billing y las de [SQLx](migrations), incluida `0703_tls_orders.sql`. El emisor de prueba se crea solo en una base nueva denominada `vt04` con `cargo build --release --offline --locked --features lab --example vt04_seed`. Recibe material sintético por stdin. La aplicación conserva la clave M2M. El aprovisionador recibe solo su prefijo y hash Argon2id. La salida `/exchange/app.json` es privada de Billing. No imprimir el archivo ni los secretos.
- Los servicios son `billing-read` con `BILLING_PROCESS=api` y `billing-worker`. Usan `DATABASE_URL`, un almacén compartido persistente `LOCAL_STORAGE_PATH`, las referencias de secretos de la empresa, un directorio restringido `BILLING_TOKEN_DIR` para los trabajadores, `BILLING_STAG_ALLOWED_COMPANY_ID` y `SPEC10_SINGLE_STAG_POST=true`. El trabajador exige en `BILLING_HACIENDA_CERT_SHA256` la huella SHA-256 de los bytes DER del certificado firmante autorizado, obtenida por una vía confiable independiente para ese entorno. Es distinta de la confianza de TLS y debe renovarse de forma controlada. Nunca adoptar el certificado incluido en una respuesta como nueva ancla.
- `--features lab` sustituye las dos autoridades por el único origen fijo `https://vt04-sim:8443` y requiere `BILLING_TRANSPORT=SIMULATOR_TLS`, `NODE_ENV=test`, `USE_REAL_HACIENDA=false`, `EMAIL_USE_REAL=false`. Montar la CA TLS de prueba exclusivamente en los contenedores aislados. Usar credenciales sintéticas. El perfil sin selector conserva el simulador HTTP anterior para regresión. No se cambia de transporte tras un fallo.
- Afiliaciones requiere el perfil local de prepago v1 SANDBOX y el punto autorizado. Activar `BILLING_CONSOLIDATED_SIMULATED=true` junto con el interruptor de despacho consolidado solo en LAB. Se separan las filas `V1_SIMULATOR_TLS` y las órdenes `sim-cobros-` de los expedientes sin simulación.

### Autorización, continuidad y límites

En VT04, Afiliaciones limitaba la FE consolidada a un solo período a crédito y a coincidencia exacta de cliente, punto, período e importe. CL02 mantiene las condiciones comerciales de ese origen y añade el permiso concreto del operador definido al inicio. El identificador por sí solo resulta insuficiente.

Las filas de `fiscal_attempts` se confirman antes de cada solicitud. La ausencia previa exige clave coincidente en 404 o el 400 literal observado, sin cuerpo y con causa única. `fiscal_tls_orders` vincula la orden a la clave y al SHA del firmado. La reserva incluye la versión del arrendamiento y no vuelve a liberarse. Tras acuse, incertidumbre o caída durante POST solo caben consulta o revisión. Un 401 del GET renueva el token por una fase con presupuesto propio. Un 401 repetido de la misma fase se escala. La vista `fiscal_tls_timing` muestra tiempos y el aviso −53 sin alterar la fecha fiscal.

La respuesta se verifica antes de proyectar un estado terminal. Se exige la firma del documento y de las propiedades XAdES, la clave de FE, ambas identificaciones, importes e indicador de resolución. Se conservan bytes y huellas de ambos XML. El anclaje por certificado no consulta revocación en línea. El resultado simulado no acredita STAG.

### Regresión aislada

Usar la imagen y el caché de Cargo locales, `--pull never --network none` y temporales privados. Ejecutar `cargo test --release --locked --offline --lib` y repetir con `--features lab`. Para el doble TLS añadir exclusivamente al contenedor `--add-host vt04-sim:127.0.0.1 --tmpfs /etc/ssl/certs`. Allí, con `/tmp` y target escribibles, ejecutar `python3 -IB tests/vt04_authority.py` y `python3 -IB tests/vt04_tls.py`. El segundo programa genera su CA efímera, llama al adaptador Rust mediante su prueba de integración explícita y comprueba la secuencia HTTP exacta.
