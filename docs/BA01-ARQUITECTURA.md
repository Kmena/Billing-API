# BA-01 · Arquitectura y operación de Billing Rust

[Inicio](../README.md) · [Instalación BA-01](BA01-INSTALACION.md) · [Contrato v1](RF01-INTEGRACION.md)

La aplicación solicitante autoriza la operación comercial, identifica al receptor y determina conceptos, impuestos, referencias y motivos de corrección. El conector comprueba los permisos y el perfil del emisor, numera, valida importes y documentos, firma, entrega, consulta el resultado y conserva evidencia. Un cambio de estado fiscal no registra por sí mismo pagos, saldos o correcciones de períodos en la aplicación de origen.

## Recorrido de laboratorio

```mermaid
flowchart LR
    H[Backend local] -->|127.0.0.1 puerto 8080| N[Nginx]
    C[Cliente sintético] -->|HTTP interno| N
    subgraph lab[Red interna de laboratorio]
        N -->|3000| A[API Rust]
        A -->|Autorización y órdenes| P[(PostgreSQL 15)]
        A --> X[XML 4.4 y validación XSD]
        X --> F[Firma XAdES y verificación]
        F --> S[(Almacén de artefactos)]
        P -->|Aviso y vencimientos| W[Worker Rust]
        W -->|Reservas, intentos y estados| P
        W <-->|XML y respuestas| S
        W -->|TLS 8443| M[Simulador fiscal]
    end
```

La [composición base](../compose.yaml) conecta Nginx con las redes de ingreso y laboratorio. El cliente sintético se ejecuta bajo demanda. [El lanzador de LAB](../lab/run.py) construye un entorno explícito y restringe el destino al simulador. La compilación de laboratorio no se convierte en la candidata STAG cambiando variables.

| Servicio | Puerto y visibilidad | Función |
|---|---|---|
| `nginx` | Loopback del host, `BILLING_LAB_PORT` o 8080, hacia 8080 interno | Limita rutas, métodos y tamaño. No hay reintentos automáticos del proxy. |
| `billing-api` | 3000 interno | API HTTP de escritura y lectura, salud y preparación síncrona. |
| `worker` | Sin puerto HTTP propio | Procesa órdenes y fases reservadas. En modo integrado comparte proceso con la API. |
| `db` | 5432 interno en Compose | Catálogo de ámbito, secuencias, registros persistentes, cola y auditoría. |
| `vt04-sim` | 8443 TLS interno | Proveedor sintético de autenticación, recepción y estado. |
| `bootstrap`, `init`, `client` | Sin puertos publicados | Preparación de volúmenes, alta sintética y comprobación funcional. |

[Reglas de Nginx](../rust/delivery.conf) y [política común](../rust/proxy.inc) fijan un máximo de 3 MiB, conexión de 1 s, lectura ordinaria de 5 s y lectura de hasta 60 s para preparar XML. El cliente debe contemplar el coste de la firma. Un timeout en el borde no prueba que una operación haya fallado o quedado sin registrar. Los controles de acceso y destino permanecen en Rust independientemente de las rutas reconocidas por el proxy.

## Procesos y perfiles

[Un binario](../rust/src/runtime/mod.rs) admite tres modos con Tokio. Sin argumentos selecciona `standalone`. `BILLING_PROCESS` debe ser compatible con el modo. Los [servicios HTTP](../rust/src/runtime/http.rs) usan un pool SQLx de hasta ocho conexiones y el procesador utiliza otro de hasta cinco. La escucha de eventos requiere una conexión dedicada durante su uso. Presupuestá además conexiones de administración y procesos externos.

| Perfil | Composición | Consideraciones |
|---|---|---|
| Base de integración | API y worker separados, Nginx en loopback | Permite conectar una aplicación del host. |
| Minimal privado | `standalone`, sin Nginx ni cliente de recorrido | Comprobaciones internas de salud. |
| Standard privado | `standalone` y Nginx interno | Comparte memoria y ámbito de proceso. La escala del servicio worker externo queda en cero. |
| Distributed privado | `api` y `worker` independientes con Nginx interno | Roles separados en un host y un almacén compartido. |
| `lab-multi` optativo | Distributed y catálogo sintético preaprovisionado | FE por asociación, migración 0708 y permisos v2. Fuera del cierre monoempresa. |

Los [perfiles privados](BA01-LAB.md) no exponen puertos del host. El [supervisor](../rust/src/runtime/supervisor.rs) controla el progreso y el drenaje. Ante pérdida de progreso del procesador integrado se restringen nuevas admisiones y se mantienen lecturas. Al cambiar de topología, detené el ingreso, drená y comprobá que no queden dos consumidores por error.

## Persistencia y cola

El [esquema base](../rust/bootstrap/baseline.sql) y las [migraciones](../rust/migrations/) forman una sola base de Billing. La aplicación consumidora conserva su propia base comercial. No necesita acceso SQL a Billing ni participa en una transacción compartida.

| Registros | Responsabilidad |
|---|---|
| `api_keys`, `api_key_companies`, catálogo fiscal | Identidad M2M, tenant, empresa, permisos, estado, perfil y referencias de material autorizado. |
| `fiscal_issuance_points`, `fiscal_sequences` | Selección del punto y reserva de numeración por emisor, ambiente, sucursal, terminal y tipo. |
| `fiscal_idempotency_keys`, `fiscal_documents` | Identidad de petición, instantánea fiscal y referencia a la FE original. |
| `fiscal_xml_artifacts`, `fiscal_artifacts` | Validación, firma, ubicaciones y huellas. Los archivos se conservan en el almacén privado. |
| `fiscal_submissions`, `fiscal_jobs`, `fiscal_work` | Estado consultable, trabajo durable y vista de selección de trabajo. |
| `fiscal_attempts`, `fiscal_tls_orders` | Registro individual de fases y reserva de transporte vinculada al documento y al XML firmado. |
| `audit_logs`, `fiscal_note_audit` | Decisiones de acceso, autorizaciones, revisiones y vínculo de las notas con su origen. |

El [disparador de 0706](../rust/migrations/0706_worker_wake.sql) publica un aviso sin datos en `billing_work_changed` al modificar trabajos. PostgreSQL entrega la notificación tras el commit y descarta la de una transacción revertida. El aviso puede agruparse o perderse. La fuente de verdad es la fila persistida.

1. [El worker](../rust/src/emission/delivery/worker/wake.rs) escucha antes del barrido inicial en el recorrido ordinario. `BILLING_WORKER_WAKE=events` es la opción predeterminada. La alternativa controlada es `poll`.
2. [La elegibilidad](../rust/src/emission/delivery/eligible.sql) comprueba emisor, ruta, límites y ocupación. [El plazo SQL](../rust/src/emission/delivery/deadline.sql) combina próxima ejecución, expiración de la reserva y revisión por antigüedad. Tokio espera la primera señal o plazo aplicable. Hay barridos de respaldo de 8 s y de 10 s en vacío confirmado, además del pulso de salud. Son intervalos programados, no una garantía de latencia bajo saturación.
3. Bajo exclusión por emisor, [la selección](../rust/src/emission/delivery/claim.sql) y [la reserva](../rust/src/emission/delivery/reserve.sql) usan `FOR UPDATE OF j SKIP LOCKED`. Se registra propietario, versión y vencimiento. Una tarea antigua no puede concluir una reserva posterior.
4. El procesador persiste el intento antes de la operación externa. Actualiza el cursor y la proyección del estado al terminar. PostgreSQL soporta tanto la cola como la auditoría. La instalación no requiere Redis.

## Integrar una aplicación

El cliente debe ser un backend de confianza. La [referencia v1](RF01-INTEGRACION.md) contiene los campos y formatos de las operaciones. Usá con ella el [arranque de BA-01](BA01-INSTALACION.md). Para una prueba reproducible consultá el [cliente de laboratorio](../lab/smoke.py), que lee la identidad sintética desde su propio volumen.

- Guardá una sola clave de idempotencia por operación comercial y conservá el contenido exacto junto con su ámbito. Una llamada nueva lleva su propio `X-Correlation-Id`. La misma operación mantiene `Idempotency-Key` al recuperar una respuesta perdida.
- Usá `X-API-Key` desde el almacén privado del backend y JSON para el cuerpo. El servidor comprueba vigencia, asociación y permisos de familia. Los importes decimales se expresan mediante cadenas. No incluyás secretos fiscales en el cuerpo ni en registros.
- Para ventas, **D** representa `/api/v1/companies/{empresa}/fiscal-documents/SANDBOX` y **R** representa `invoices`, `tickets`, `credit-notes` o `debit-notes`. Reemplazá los marcadores por los identificadores de Billing. El cliente no selecciona el destino externo mediante la URL.

| Contrato v1 de ventas | Resultado o control |
|---|---|
| `POST D/R` | Alta local 201. Conservar el identificador devuelto. |
| `POST /api/v1/fiscal-documents/{id}/prepare-xml` | Preparación síncrona. Verificar `READY_TO_SUBMIT` y firma. |
| `POST D/R/{id}/submit` | Respuesta 202 al admitir el trabajo. El acuse externo llega por separado. |
| `GET D/R/{id}/submission` | Estado de entrega. Esta consulta de venta requiere permiso de escritura de la familia. |
| `GET D/R/{id}` y `GET D/R/{id}/artifacts` | Lectura autorizada del documento y sus artefactos. |
| `GET D/R/{id}/artifacts/{artefacto}/download` | Descargar cada archivo y cotejar su SHA-256 con los metadatos. |

El [enrutador](../rust/src/emission/http.rs) delega en [creación](../rust/src/emission/document.rs) y [seguimiento](../rust/src/emission/delivery/api.rs). El TE se emite con el punto predeterminado. La FE puede indicar un punto autorizado. NC y ND heredan el de la factura referenciada. El conector exige una instrucción de ajuste explícita, verifica la referencia aceptada, coteja las líneas y controla el límite de crédito. El cliente debe decidir si corresponde corregir la operación.

El alta de un mensaje receptor ya encola el trabajo y requiere decisión expresa del comprador. No aplicar la secuencia de ventas a ese contrato. La disposición de FE sin envío es una ruta exclusiva de LAB.

## Recuperación sin duplicados

```mermaid
flowchart TD
    Q[Orden durable] --> T[TOKEN]
    T --> V[VALIDATE por clave]
    V -->|Ausencia acreditada| P[Reserva durable de POST]
    V -->|Documento existente| S[Consulta de estado]
    P --> E[Transmisión]
    E -->|Acuse o resultado incierto| S
    S -->|En proceso| S
    S -->|Respuesta definitiva| R[Verificar correspondencia y firma]
    R -->|Válida| A[Persistir aceptación o rechazo]
    R -->|Inconsistente| M[Revisión controlada]
    V -->|Ausencia no acreditada o límites agotados| M
    S -->|Sin evidencia suficiente| M
```

- **Respuesta HTTP de alta perdida.** Consultá la identidad de la orden original. Compará el contenido y la clave antes de cualquier acción. No generes otra operación para resolver la incertidumbre.
- **Antes del POST.** [El procesador](../rust/src/emission/delivery/worker.rs) exige validación previa y una reserva durable. [La clasificación del proveedor](../rust/src/emission/delivery/https.rs) distingue la ausencia por clave de un error HTTP genérico. Un 400 por sí solo no demuestra ausencia.
- **Tras un acuse, vencimiento o interrupción.** Una reserva previa obliga a reconciliar. La renovación de autenticación conserva la continuación. Las consultas pueden repetirse legítimamente para la misma clave y se registran por separado. Un error de consulta no habilita otra transmisión.
- **Revisión manual.** [La política de reanudación](../rust/src/emission/delivery/review.sql) comprueba el historial completo y limita las fases autorizadas. La revisión no se resuelve editando filas ni reiniciando contadores. Conservar la orden, las evidencias y las huellas.
- **Recuperación de almacenamiento.** Restaurar la base y el almacén desde un corte coherente en aislamiento. Antes de admitir trabajo, comparar secuencias, versiones, acuses, intentos, estados definitivos y huellas de los dos XML. No mezclar una copia anterior con series consumidas posteriormente.

## Controles de instalación

La candidata privada usa el binario nativo sin características LAB. En la validación se separaron API y worker, con roles SQL distintos, conexión privada y almacenamiento compartido. El worker fue el único proceso con salida fiscal restringida a los destinos de prueba mediante TLS. El entorno exige [permiso temporal por orden](../rust/src/emission/delivery/permit.rs), material vigente, confianza independiente en la respuesta y custodia externa. La clave M2M por sí sola no concede autorización de despacho.

| Hallazgo | Condición que debe conservar la instalación |
|---|---|
| F01 · bloqueo de metadatos y revisión | El rol del worker necesitó `UPDATE(id)` en `fiscal_xml_artifacts` para el bloqueo compartido, con un disparador que impide cambiar la identidad. El rol API necesitó actualización limitada a las columnas de revisión de trabajos y solicitudes. La recuperación conservó la firma, la orden y el único POST. La FE fue aceptada con observación −53. |
| F02 · auditoría de notas | El rol API necesitó inserción en `fiscal_note_audit`. Antes de retomar el alta local fallida se verificó reversión completa, ausencia de reserva y de envío, misma clave, referencia y saldo. Se comprobó la unicidad de la nota y su auditoría. |
| F03 · lectura en Afiliaciones | El consumidor usaba el código de rol `VT05_OP` para restringir la vista a la única factura autorizada. Se corrigió la correspondencia del rol sin ampliar permisos. Pertenece a esa integración externa. |

Estos controles dependen del aprovisionamiento. Instalar el binario no concede privilegios SQL ni configura la interfaz de Afiliaciones. La aplicación necesita permisos mínimos, roles separados y directorios privados distintos para almacenamiento y tokens. En LAB los volúmenes `artifacts`, `tokens`, `signing`, `mock` y `client` mantienen separados los datos por función. No exportes esos volúmenes con el código ni registres solicitudes completas.

## Alcance aceptado del desarrollo monoempresa

| Casos BA-01 | Evidencia en Hacienda STAG |
|---|---|
| VT01 | Conectividad y autenticación, sin documento nuevo |
| VT02 y VT03 | Dos FE aceptadas, una directa y una desde la interfaz de Afiliaciones |
| VT04 y VT05 | Dos TE aceptados, con y sin receptor |
| VT06 y VT07 | Dos NC aceptadas, una total y otra parcial, sobre FE distintas |
| VT08 | Una ND aceptada sobre una FE elegible |
| VT09 · A2 y A3 | Dos TE avanzados aceptados, con múltiples líneas, descuento y redondeo |

El total es **nueve documentos aceptados**. La cobertura se circunscribe a esos escenarios. Las pruebas reales de mensajes receptores dependen de una contraparte autorizada. Las correcciones de TE siguen pendientes de criterio fiscal y bloqueadas. Quedan separados el cierre de custodia C4, las validaciones comerciales del consumidor, la operación multiempresa real y los objetivos globales de rendimiento. La promoción a producción y cualquier nueva transmisión requieren decisiones independientes.
