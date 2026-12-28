# CL02 · Alcance actual de RF-01

**Punto funcional STAG R2** · [Arquitectura y operación](../docs/RF01-ARQUITECTURA.md) · [Guía de integración API v1](../docs/RF01-INTEGRACION.md)

El perfil nativo de Billing procesa FE, NC total o parcial y ND sobre FE, TE con o sin receptor y MR 05, 06 o 07. Las notas sobre TE siguen bloqueadas antes de reservar numeración. El perfil de laboratorio utiliza simuladores. Ninguna compilación, prueba, clave M2M o configuración equivale a autorización fiscal. No existe ruta de producción en este conector.

La orden en SANDBOX requiere permiso expreso del operador, restringido por inquilino, empresa, actor, origen, operación, familia, variante, identidad idempotente, huella de contenido, importe y ventana temporal. Una repetición exige la misma identidad y contenido. El documento y el firmado se cotejan con evidencia transaccional antes de proseguir. Tras una reserva de POST, renovar una ventana vencida solo permite consulta con un permiso expreso de consulta, con inicio posterior o igual al vencimiento y el mismo expediente. Se conserva la reserva original, también ante incertidumbre.

## Custodia y recuperación

Congelar API, trabajadores y admisión antes del mantenimiento. La herramienta privada [fiscal_setup](examples/fiscal_setup.rs) exige una base dedicada, rol de mantenimiento aislado y ninguna operación pendiente. Los roles de aplicación carecen de acceso a `rf01_maintenance`, incluido por herencia. La sustitución individual o conjunta comprueba únicamente el material resultante y sus referencias, vigencia y titularidad. El historial Argon2id permanece en el esquema privado. Solo el commit confirmado y una relectura en proceso nuevo permiten considerar lista la configuración local. La revocación y la rotación externas requieren su propia gestión y evidencia.

Si falta el historial privado o resulta incompleto, quedan bloqueados la comprobación y el cambio de referencias. Mantener la congelación. Restaurar el conjunto coherente desde respaldo protegido y verificar todas las versiones, auditoría, reservas, XML, series y máximos antes de revalidar. Para instalaciones antiguas sin ese historial, exigir una migración de custodia aprobada con conciliación independiente de las versiones y pruebas de no reutilización. Si falta evidencia, conservar el bloqueo. Nunca reinicializar una instalación poblada, retroceder series, volver a asignar números ni reciclar referencias. Las órdenes previas sin sellos de contenido requieren conciliación separada.

## Compilación y comprobación

El [Dockerfile de QA](../Dockerfile) prepara en Linux la herramienta de Rust, la caché de Cargo y los recursos fiscales para las pruebas. La construcción inicial requiere las imágenes y dependencias de la receta. La [CI](../.github/workflows/ci.yml) ejecuta los controles siguientes desde la raíz del repositorio. El contenedor de pruebas funciona sin red, servicios, credenciales ni acceso a una base de datos.

```sh
docker build -t billing-rust-qa .
docker run --rm --network none --pull=never billing-rust-qa sh -ec '
  cargo check --offline --locked --all-targets
  cargo test --offline --locked --lib
  cargo check --offline --locked --all-targets --features lab
  cargo test --offline --locked --lib --features lab
'
```

`cargo check` verifica también los ejemplos y las suites de integración. `cargo test --lib` ejecuta las pruebas unitarias del perfil correspondiente y deja fuera los casos marcados `ignore`. En LAB se valida XML contra los esquemas reales del paquete. El resultado no acredita integración con PostgreSQL, operación de servicios ni aceptación fiscal.

- [build.rs](build.rs) coteja las huellas de `vt02/vt02.rs`, `vt03/main.rs` y `vt03/tls.rs` y reutiliza secciones verificadas. Mantenga esas fuentes, el [lockfile](Cargo.lock) y los finales de línea de las [migraciones](migrations/) según [.gitattributes](../.gitattributes).
- El [validador](src/emission/xml/validation.rs) ejecuta `/usr/bin/python3 -I` con `xmlschema` 4.3.2. El servicio requiere además libcurl, los [recursos fiscales](bootstrap/) en `/opt/billing` y los [auxiliares de firma y verificación](signing/). La guía de arquitectura detalla el empaquetado, la confianza y las diferencias entre perfiles.
- El [contrato parcial de LAB](lab/rf01.openapi.json) se comprueba desde `rust/` con Node 20 o posterior mediante `node lab/generate-rf01.mjs --check` y `node lab/rf01-contract.test.mjs`. El segundo sustituye `fetch` localmente. Ninguna de estas dos pruebas necesita instalar paquetes de Node.
- Los ensayos explícitos de [TLS](tests/vt04_tls.py), [autoridad](tests/vt06_authority.py), [mantenimiento](tests/cl02_setup.ps1) y [adopción](tests/adopt_vt05.ps1) requieren entornos desechables propios. Revise sus precondiciones de aislamiento, imágenes, nombres de volúmenes, binarios y material sintético antes de usarlos. No ejecutarlos contra una instalación con datos.

## Pruebas de integración conservadas

La etiqueta `rf01-stag-r2` conserva los lanzadores completos de comparación entre sistemas y sus dependencias originales. Consulte allí `rust/lab/run.cjs` para las lecturas y `rust/lab/issuer.cjs` para los ensayos de emisor, emisión, entrega, ajustes y transición. Esos lanzadores dependían de la referencia NestJS, de Prisma y de `scripts/qq01`. Para reproducir una comparación histórica hay que usar la revisión completa en un entorno separado.

| Suite de esta rama | Entradas adicionales requeridas |
|---|---|
| [Emisor](tests/issuer.rs) y [emisión](tests/emission.rs) | El [control de base desechable](tests/common/mod.rs) exige `QX_TEST_DB` y `QX_TEST_TOKEN`, el patrón de base de Qx-Suite y un marcador vigente ligado al rol y la sesión de ensayo. |
| Emisión y [variantes XML](tests/xml/variants.rs) | Las órdenes y resultados de referencia incluyen `QX_BODY`, `QX_ID`, `QX_REQUEST`, `QX_EVIDENCE`, `QX_VB`, `QX_VC` y `QX_XML_ORDERS`. El último conjunto se conserva en [las entradas sintéticas](lab/receiver-orders.cjs). Para ese campo use `JSON.stringify(require('./lab/receiver-orders.cjs').optionalOrders())` desde `rust/`. También se requieren las series iniciales, los puntos de control y [certificados sintéticos](lab/certificates.py). |
| [Entrega](tests/delivery/mod.rs) y [transición](tests/delivery/transition.rs) | `QX_DELIVERY` y `QX_TRANSITION` seleccionan escenarios que requieren un coordinador externo, transferencia de cola y barrera de escritura. [transition.sql](lab/transition.sql) se incluye al compilar la suite. Los SQL de laboratorio no son migraciones. |

Por eso `cargo test --features lab` sin seleccionar `--lib` necesita más recursos que la CI. Conserve las verificaciones de seguridad del laboratorio y use solo datos sintéticos.

Los auxiliares [docker.cjs](lab/docker.cjs), [checks.cjs](lab/checks.cjs) y [measure.cjs](lab/measure.cjs) son módulos para el piloto de lectura y el doble de transporte. El llamador aporta una base desechable con datos y permisos de lectura, los casos de prueba y el control de interrupciones. `withServer` solo admite `rust` y `transport`. `compare` recibe las series `rust` y `reference` calculadas por separado. Se requieren la red de prueba aislada `qubix-billing_default`, Nginx y, según el caso, el binario `release/billing-read` en `qx-billing-target` con `rust:1-bookworm` o una imagen local `qx-billing-node:02` con Node y `pg` para el [doble sintético](lab/transport.cjs). No forman parte de la imagen de QA ni del servicio fiscal.
