# Billing Rust RF-01 · Arquitectura del punto funcional STAG R2

[Integrar un backend](RF01-INTEGRACION.md) · [Código Rust](../rust/) · [Configuración Nginx](../rust/delivery.conf) · [Migraciones](../rust/migrations/)

**Referencia Git** `rf01-stag-r2` sobre `qubix/billing-rf01`. El motor de la rama parte de `4c684b4d` y este corte incorpora la utilidad administrativa de adopción de VT05, sus pruebas y las dos guías. La etiqueta identifica código. Las bases de datos, credenciales, binarios, XML y permisos de emisión pertenecen a la instalación y quedan fuera del repositorio.

La aplicación consumidora decide qué cobrar, a quién, cuándo corregir y cómo contabilizar el resultado. Billing controla la autorización por empresa y operación, reserva la identidad fiscal, genera los comprobantes, los firma, gestiona la comunicación con Hacienda y conserva la evidencia. El flujo RF-01 funciona sin un servicio NestJS, Prisma ni un intermediario histórico. La etiqueta anterior conserva el sistema de referencia y sus scripts. El [Dockerfile actual](../Dockerfile) prepara el entorno de compilación y QA de Rust con los recursos de esta rama.

## 1. Mapa de componentes

```mermaid
flowchart LR
    app["Backend consumidor"] -->|"HTTP privado · 8080"| nginx["Nginx · delivery.conf"]
    nginx -->|"HTTP · 3000"| api["billing-read · modo api"]
    api -->|"SQLx"| db[("PostgreSQL 15 · 5432 o socket")]
    worker["billing-worker"] -->|"Reserva y confirma trabajos"| db
    api --> sign["XML 4.4 · XSD · XAdES"]
    worker -->|"Preparación de MR"| sign
    api --> store[("Volumen XML compartido")]
    worker --> store
    worker --> token["Directorio privado de tokens"]
    worker -->|"TLS · 443"| oauth["OAuth · rut-stag"]
    worker -->|"TLS · 443"| hac["Recepción y consulta SANDBOX"]
    hac -->|"Respuesta firmada"| verify["Verificador de Hacienda"]
    verify --> worker
    setup["fiscal_setup · mantenimiento"] -->|"Socket Unix · con admisión detenida"| db
```

El dibujo muestra la topología de servicio. R2 ejercitó la API de Rust directamente en una red aislada y arrancó los procesos del servicio por orden. No acredita una publicación continua por Nginx ni un despliegue en producción.

### Puertos, fronteras y propietarios

| Origen → destino | Dirección o puerto | Función y límite |
|---|---|---|
| Backend → Nginx | HTTP interno `:8080` | Entrada de la guía. Configurar DNS y publicación según la instalación. El fichero no termina TLS. Usar una red privada y proteger el tránsito con TLS en la frontera que corresponda. |
| Nginx → API | `http://billing-api:3000` | DNS del servicio. Axum escucha en `0.0.0.0:3000` dentro de su espacio de red. Mantenerlo fuera del acceso público. |
| API y worker → PostgreSQL | `DATABASE_URL`, normalmente TCP privado `:5432` o socket | Roles separados con permisos mínimos. SQLx en esta compilación carece de transporte TLS para PostgreSQL. Usar un socket local o un canal privado protegido. |
| Host de ensayo → Qx-Suite | `127.0.0.1:55482 → 5432` | Solo el PostgreSQL sintético de [compose.qubix.yaml](../compose.qubix.yaml). Este Compose no arranca ni Nginx, ni el worker, ni el entorno fiscal R2. |
| Mantenimiento → PostgreSQL | `/var/run/postgresql` | [fiscal_setup](../rust/examples/fiscal_setup.rs) usa un socket Unix y exige base y rol dedicados. |
| Worker → OAuth STAG | `idp.comprobanteselectronicos.go.cr:443` | Realm `rut-stag`, obtención y renovación del token. |
| Worker → Hacienda STAG | `api-sandbox.comprobanteselectronicos.go.cr:443` | Recepción y consulta por identidad bajo `/recepcion/v1/recepcion`. |
| Worker LAB → simulador TLS | `vt04-sim:8443` | Destino de la compilación con la característica `lab`. Sin salida fiscal. |

El worker carece de puerto HTTP. Obtiene trabajo de PostgreSQL. El código no necesita que la aplicación publique un servidor de colas. Los puertos internos anteriores tampoco determinan el puerto externo del integrador.

## 2. Entrada y autorización

[Nginx de entrega](../rust/delivery.conf) incluye [proxy.inc](../rust/proxy.inc) desde `/src/proxy.inc`. La configuración [nginx.conf](../rust/nginx.conf) pertenece al piloto de lectura. Aplicar el fichero de entrega para las operaciones de escritura.

- Lista de rutas y métodos permitidos, límite de cuerpo de 3 MiB, conexión al upstream de 1 s, envío y lectura ordinarios de 5 s. La lectura de `prepare-xml` admite 60 s para validación y firma.
- `proxy_next_upstream off`, caché desactivada y `Cache-Control: no-store`. Un 502 o 504 deja el resultado de la petición por determinar. Recuperar la misma identidad antes de actuar.
- El log de acceso registra identificador de Nginx, método, estado, resultado del upstream y duración. El identificador de correlación de API se transporta por cabecera. No registrar cuerpos, cabeceras de autenticación ni URLs con datos fiscales.
- La expresión de rutas heredada reconoce algunos caminos con `PRODUCTION`. El transporte nativo limita emisión a `SANDBOX` y destinos STAG. Mantener además el bloqueo de producción en la red y denegar rutas ajenas a la instalación en la entrada exterior.

[API Axum](../rust/src/runtime/http.rs) usa un pool de hasta 8 conexiones. En `billing api` y `billing standalone` valida el modo de transporte y añade [las rutas fiscales](../rust/src/emission/http.rs). El comando compatible `billing-read` sin `BILLING_PROCESS` activa el piloto de lectura con `GET /health/ready` y `GET /api/v1/fiscal-documents/{id}`. [Autenticación](../rust/src/auth.rs) valida la clave M2M. [Autorización](../rust/src/access/mod.rs) y [disponibilidad fiscal](../rust/src/access/readiness.sql) comprueban tenant, empresa asignada, ambiente, permisos, actividad, perfil, certificado y serie según la operación.

El [punto de composición](../rust/src/runtime/mod.rs) mantiene en una misma imagen el servidor y el [supervisor](../rust/src/runtime/supervisor.rs). `billing worker` conserva el pool de cinco conexiones sin abrir puerto comercial. `billing api` carece de ejecutor de cola. `billing` usa ambos roles de forma predeterminada. Los enlaces `billing-read` y `billing-worker` preservan las entradas anteriores, incluido el preflight nativo. Consultá la [transición entre modalidades](RF01-DOCKER.md) antes de cambiar la instalación.

En STAG el operador aporta además un [permiso limitado a una orden](../rust/src/emission/delivery/permit.rs). El cliente HTTP no puede habilitarlo ni extenderlo. El servicio coteja el actor, origen, clase, variante, importe, huella de contenido, identidad y ventana. La política instalada limita la empresa y la orden que el worker puede tomar. **Esta versión no habilita despacho STAG irrestricto para varias empresas en un mismo proceso.**

## 3. Qué ocurre al emitir

```mermaid
sequenceDiagram
    participant C as Consumidor
    participant A as Nginx y API
    participant D as PostgreSQL
    participant W as Worker
    participant H as Hacienda STAG
    C->>A: Crear con Idempotency-Key
    A->>D: Autorizar, reservar serie y registrar documento
    A-->>C: Identidad del documento
    C->>A: POST prepare-xml
    A->>A: Generar, validar, firmar y verificar
    A->>D: Vincular XML y huellas
    C->>A: POST submit
    A->>D: Envío, trabajo y orden TLS
    A-->>C: 202 y submissionId
    W->>D: Tomar trabajo y registrar intentos por fase
    W->>H: OAuth y consulta previa de existencia
    alt Ausencia inequívoca y permiso vigente
        W->>D: Reservar único POST antes de salir
        W->>H: Transmitir XML firmado
        H-->>W: Acuse o resultado incierto
    else Documento ya conocido
        W->>D: Pasar a conciliación sin POST
    end
    loop Hasta resolución o revisión
        W->>H: Consultar estado
        H-->>W: Estado y respuesta cuando exista
    end
    W->>W: Validar firma, identidad, importes y resultado
    W->>D: Guardar resultado y referencias de evidencia
    C->>A: Consultar estado y recuperar ambos XML
```

La secuencia cubre FE, TE y notas sobre FE. **Mensaje receptor** sigue otra entrada. La creación guarda la decisión del comprador, la clave de la factura de proveedor, el consecutivo propio y una intención durable. El worker comienza en `PREPARE_MR` y utiliza la misma infraestructura de autorización, firma, consulta y evidencia. La decisión del comprador y la aceptación del mensaje por Hacienda son estados distintos.

### Motor, firma y transporte

| Componente | Responsabilidad |
|---|---|
| [Documentos](../rust/src/emission/document.rs), [importes](../rust/src/emission/payload.rs), [ajustes](../rust/src/emission/adjustment.rs) | Validan estructura, cálculos y referencia. El saldo de una nota se controla contra el original y los ajustes aplicables. |
| [Generación XML](../rust/src/emission/xml/) y [recursos fijados](../rust/bootstrap/) | Serialización por familia y validación XSD 1.1 local del perfil 4.4. El XSD cubre estructura y se complementa con reglas semánticas. |
| [Motor de firma](../rust/src/emission/signing/engine.rs) | Rust orquesta [XAdES con Python](../rust/signing/xades.py) y verificación independiente con [Java](../rust/signing/Verify.java). En MR comprueba también el documento de entrada. |
| [Transporte](../rust/src/emission/delivery/https.rs) | Rust y libcurl efectúan una acción por intento. [build.rs](../rust/build.rs) incorpora secciones verificadas de fuentes VT02/03 al compilar. No ejecuta diagnósticos en el recorrido fiscal. |
| [Respuesta de Hacienda](../rust/src/emission/signing/authority.py) | Verifica XMLDSig y certificado fijado por huella, identidad, resolución, partes, importes y secuencia cuando aplica. Una discrepancia requiere revisión. |

## 4. PostgreSQL, objetos y cola persistente

[Esquema inicial](../rust/bootstrap/baseline.sql) y [once migraciones](../rust/migrations/) · 0401–0403, 0601 y 0701–0707. Preservar [atributos de Git](../.gitattributes) y bytes de las migraciones. SQLx registra sumas de verificación. Antes de actualizar una instalación, identificar su versión y conciliar reservas, series y trabajos. El esquema base se instala únicamente sobre una base vacía.

La API de LAB utiliza `BILLING_LAB_PREPARE=atomic` por defecto. Para ensayar únicamente FE sintéticas se puede seleccionar `split` de forma expresa en Compose. TE, NC, ND y mensajes receptores conservan sus rutas anteriores. El experimento aumentó la cantidad de consultas y la latencia en las muestras medidas. Mantener `atomic` en el uso normal. El modo `split` prepara la FE de forma síncrona, con una [reserva por documento](../rust/migrations/0707_document_preparations.sql). Libera la conexión durante los validadores y el firmante. Si se interrumpe la API, volver a solicitar `prepare-xml` para el mismo ID. El servidor recupera la evidencia existente o adquiere una nueva versión una vez vencida la reserva anterior. La preparación no ordena un envío.

Para volver al modo `atomic`, detener nuevas preparaciones, dejar terminar las solicitudes y esperar que `SELECT count(*) FROM fiscal_preparations WHERE lease_until > clock_timestamp()` devuelva cero. Tras una caída, conciliar primero las solicitudes inciertas mediante la misma ruta con `split`. Evitar instancias simultáneas con modos distintos. Recrear únicamente la API de LAB con el selector elegido. Conservar migraciones, series, evidencias y volúmenes. Fuera del laboratorio, la preparación mantiene su transacción original.

El [planificador](../rust/src/emission/delivery/worker/wake.rs) usa `BILLING_WORKER_WAKE=events` de forma predeterminada. La [migración 0706](../rust/migrations/0706_worker_wake.sql) anuncia los cambios confirmados de `fiscal_jobs` por el canal común `billing_work_changed` con carga vacía. Una conexión del pool escucha los avisos. El worker calcula la siguiente fecha con el reloj de PostgreSQL y revisa la cola al reconectar o tras esperar hasta ocho segundos con fecha conocida o diez con cola confirmada vacía. Cada reserva sigue requiriendo autorización, cupo y bloqueo en la base.

Para revertir la espera por eventos en LAB, definir `BILLING_WORKER_WAKE=poll` y recrear únicamente el worker. Este modo vuelve a consultar cada 100 ms de inactividad. Conservar la migración y los volúmenes. Para reactivar los eventos, restablecer `events` y recrear el worker. Los demás valores, incluido el vacío, impiden iniciar el proceso.

| Datos | Dónde viven |
|---|---|
| Acceso y emisor | `tenants`, `companies`, `api_keys`, `api_key_companies`, `company_fiscal_profiles`, `company_economic_activities`, `hacienda_connections`, `fiscal_signing_certificates` |
| Numeración | `fiscal_branches`, `fiscal_terminals`, `fiscal_issuance_points`, `fiscal_sequences` y `receiver_sequences`. La reserva transaccional protege la relación entre orden, tipo, punto e identidad. |
| Ventas y ajustes | `fiscal_documents`, `fiscal_xml_artifacts`, `fiscal_submissions`. La nota conserva vínculo con el documento fuente. |
| Recepción | `receiver_messages`, `receiver_message_keys`, `receiver_artifacts` |
| Ejecución | `fiscal_jobs` contiene fase, propietario, versión, vencimiento, política y próxima ejecución. `fiscal_attempts` conserva los intentos y `fiscal_tls_orders` vincula identidad, permiso, reserva de POST y respuesta. |
| Seguimiento | `audit_logs` y vistas `fiscal_work`, `fiscal_tls_timing`. Auditar no equivale a recibir una aceptación. |

El [almacén de objetos](../rust/src/emission/signing/storage.rs) conserva los bytes en `LOCAL_STORAGE_PATH`, compartido entre API y worker. El modo admitido es `local`. Una marca opcional `LOCAL_STORAGE_REQUIRED_MARKER` ayuda a detectar un montaje ausente. Los archivos se publican con identificadores opacos y referencias con huella y tamaño. Proteger y respaldar el volumen junto con PostgreSQL. Nunca servirlo como directorio público de Nginx.

### Concurrencia, reintentos y recuperación

[Selección SQL](../rust/src/emission/delivery/claim.sql) · [ejecución y recuperación](../rust/src/emission/delivery/worker.rs) · [políticas](../rust/src/emission/delivery/mod.rs)

1. El worker usa hasta 5 conexiones, filtra empresa, entorno, transporte y autorización. Selecciona un trabajo elegible con `FOR UPDATE ... SKIP LOCKED`. Una reserva temporal asigna propietario y versión. Un proceso vencido pierde la posibilidad de confirmar resultados.
2. Se registra cada intento antes de la salida. `TOKEN` consigue acceso. `VALIDATE` consulta si la clave ya existe. Solo una respuesta de ausencia reconocida y correlacionada habilita el POST. Un 400 o 404 arbitrario no lo autoriza.
3. Un acuse válido conduce a `QUERY`. Si la salida pudo ocurrir o se perdió el acuse, también se consulta. La reserva persistente impide un segundo POST. Las consultas sucesivas legítimas conservan intentos propios.
4. Una expiración recuperable permite renovar. Los 429 y 5xx recuperables aplican espera creciente con variación aleatoria y respetan la indicación de espera del proveedor. Una respuesta contradictoria, agotamiento o falta de evidencia deja el caso para revisión.
5. El aviso entrante en `/api/v1/hacienda/callback` no sustituye la verificación de la respuesta. Una conciliación conserva el historial y exige los permisos correspondientes.

| Política guardada al admitir | Valores por defecto de `BILLING_QUEUE_*` |
|---|---|
| Intentos de fase | `PREPARE_MR=2`, `TOKEN=6`, `VALIDATE=3`, `POST=3`, `QUERY=10` |
| Tiempo y ocupación | `AGE=86400` s, `LEASE=30` s, `CONCURRENCY=1` |
| Espera | `DELAY_MS=1000`, `CAP_MS=60000` |

En modo TLS prevalece la reserva única de transmisión, incluso con `POST=3`. Para preparar MR el worker contempla una reserva más larga. La programación se conserva en la base. El reinicio recupera la fase permitida y no vuelve a crear el documento.

## 5. Instalación y operación

### Qué se construye

Usar Linux, Rust compatible con la edición 2024, Cargo con el lockfile del proyecto, libcurl y sus bibliotecas de desarrollo. Desde el repositorio se pueden construir los dos perfiles en directorios distintos. Estos comandos solo compilan.

```sh
cd rust
cargo build --locked --release --features lab --bins --example fiscal_setup --target-dir target/lab
cargo build --locked --release --bins --example fiscal_setup --target-dir target/native
```

Los binarios quedan en `target/{lab,native}/release/` y la utilidad en su subdirectorio `examples/`. Empaquetar la misma versión para API y worker. Montar el contenido de [bootstrap](../rust/bootstrap/) en `/opt/billing`, añadir `xades.py` y las clases compiladas con `javac -d /opt/billing signing/Verify.java`. Instalar `/usr/bin/python3` con xmlschema, cryptography, lxml y xmlsec disponibles en modo aislado, `/usr/bin/java` compatible con las clases y las CA de confianza. Conservar las huellas de los esquemas y la política de firma. Los auxiliares reciben datos por entrada privada y carecen de puertos de servicio.

### Configuración por función

| Componente | Configuración |
|---|---|
| API y worker | `DATABASE_URL` por rol, `LOCAL_STORAGE_PATH`, empresa en `BILLING_STAG_ALLOWED_COMPANY_ID`, mismo perfil y referencias protegidas. Los procesos de mantenimiento tienen un contrato diferente. |
| LAB TLS | Compilación `lab`, `NODE_ENV=test`, `USE_REAL_HACIENDA=false`, `EMAIL_USE_REAL=false`, `BILLING_TRANSPORT=SIMULATOR_TLS`. Para [NC y ND simuladas](../rust/src/emission/adjustment.rs) habilitar `BILLING_SIMULATED_ADJUSTMENTS=true`. Sin variables de autorización STAG ni puerto del simulador HTTP. Red sin egreso fiscal. |
| STAG | Compilación nativa, `NODE_ENV=staging`, `BILLING_TRANSPORT=STAG`, `USE_REAL_HACIENDA=true`, `EMAIL_USE_REAL=false`, `SPEC10_SINGLE_STAG_POST=true`. Omitir por completo `BILLING_SIMULATED_ADJUSTMENTS` y `BILLING_SIMULATOR_PORT`, incluso con valor `false`. El operador inyecta `BILLING_STAG_ORDER_IDEMPOTENCY` y `BILLING_STAG_AUTHORIZATION` por orden vigente, fuera del HTTP. |
| Confianza | `BILLING_HACIENDA_CERT_SHA256` identifica el certificado de respuesta validado por fuente independiente. MR requiere además la confianza del proveedor en `BILLING_SUPPLIER_CERT_SHA256`. La huella del firmante y la validación TLS protegen etapas distintas. |
| Worker | `BILLING_TOKEN_DIR` privado, sin permisos de grupo ni de otros, separado del almacén de XML. Los tokens se vinculan a ámbito, versión de acceso y orden. |
| API | `BILLING_PROCESS=api`. Controlar configuración, empresa y autorización antes de admitir comandos. |
| Mantenimiento | `BILLING_SETUP_FROZEN=true`, `BILLING_SETUP_COMPANY` y `NODE_ENV=maintenance` en el perfil nativo. Sin configuración de transporte, proceso API ni URL de base heredada. |

Los nombres de variables describen el contrato de proceso. Proporcionar las referencias y valores sensibles mediante un gestor de secretos. No persistirlos en Git, imágenes, líneas de comandos, trazas ni documentación.

### Secuencia de puesta en servicio

1. Definir red privada, DNS, permisos de salida y almacenamiento duradero. En LAB usar solo el simulador. Separar empresa, punto, numeración, base y secretos de otros ambientes.
2. Instalar la base y los recursos de la versión. En mantenimiento nativo, la utilidad exige `rf01_sandbox` con rol `rf01_setup` sin privilegio de superusuario. En LAB usa `vt06` y rol `vt06`. El esquema privado `rf01_maintenance` se mantiene fuera de los permisos de API y worker.
3. Para un alta nueva, `--enroll` exige base inicializada sin datos operativos, persona física, actividad y perfil, punto y serie inicial, verificación del emisor y clave M2M representada por prefijo y hash. Leer el contrato exacto en [fiscal_setup.rs](../rust/examples/fiscal_setup.rs). Los modos `--check`, `--rotate-credential`, `--rotate-certificate` y `--rotate-both` requieren la instalación congelada y sin pendientes. Releer en proceso nuevo.
4. La opción [--adopt-vt05](../rust/examples/fiscal_setup/vt05.rs) solo admite la copia específica de VT05 comprobada por sus huellas. Conserva la FE y la serie, completa las migraciones y registra el primer verificador disponible. La adopción cubre FE, TE, NC y ND. MR requiere un aprovisionamiento separado. No utilizarla para importar bases arbitrarias.
5. Dar a la API y al worker permisos SQL y de archivos según función. Iniciar los procesos con el mismo perfil y poner Nginx delante de la API. Confirmar disponibilidad antes de habilitar la aplicación. Para STAG se necesita la autorización concreta de esa ejecución. El repositorio no incluye un orquestador listo para enviar órdenes reales.

## 6. Diagnóstico y continuidad

| Señal | Interpretación y acción |
|---|---|
| `GET /health/live` | Disponible en la API de escritura. Informa de vida del proceso. |
| `GET /health/ready` | Comprobar `details.database.status == "up"`. El contrato puede devolver HTTP 200 con `down`. |
| Worker activo | El [worker](../rust/src/emission/delivery/worker.rs) emite `pg_notify` en `billing_sandbox_<UUID de empresa sin guiones>` tras la primera consulta con bloqueo y cada dos segundos durante la espera normal, incluso sin trabajo. Comparar pulsos recientes, edad de cola y conexión a la base. |
| 202 sin avance | Revisar el estado por API, permiso y ventana, empresa, perfil de transporte, fase, vencimiento y último intento. Si ya hubo reserva de envío, conservarla. Una nueva ventana de solo consulta debe corresponder al mismo expediente. |
| Revisión manual | Comprobar evidencia, propietario y motivo autorizado antes de solicitar conciliación. Nunca editar el estado ni insertar otro trabajo para forzar aceptación. |
| Reinicio o restauración | Congelar la admisión. Verificar base, objetos, claves, huellas, reservas y máximos de serie. Reanudar con un solo propietario por trabajo y conciliar el resultado incierto antes de cualquier otra decisión. |

Consulta de observación agregada para un rol autorizado, sin claves ni contenidos fiscales.

```sql
SELECT phase, count(*) AS pendientes, min(run_at) AS siguiente
FROM fiscal_jobs
WHERE result IS NULL
GROUP BY phase
ORDER BY phase;
```

## 7. Alcance del punto fijo

| Comprobación | Evidencia del corte |
|---|---|
| STAG R2 | FE gravada, TE sin receptor, NC total sobre FE y ND sobre otra FE. Las cuatro fueron aceptadas, con un POST y dos consultas cada una. |
| Laboratorio adicional | TE identificado, NC parcial y MR 05/06/07. Pendientes de aceptación real en estos escenarios. |
| Límites | Correcciones sobre TE bloqueadas por variante. El descarte de FE inequívocamente sin envío está limitado a LAB. Producción fuera del alcance. |

Para obtener una copia de referencia sin mover la rama de trabajo, usar `git worktree add --detach ../billing-rf01-r2 refs/tags/rf01-stag-r2` desde un clon que tenga la etiqueta. La restauración de código y la de datos son procedimientos separados. Una etiqueta de Git no permite retroceder numeración ni reemitir documentos ya aceptados.
