# Billing Rust · RF-01

Conector fiscal de Costa Rica para aplicaciones que emiten comprobantes o registran la decisión del comprador. El backend consumidor define la operación. Billing autoriza, numera, genera XML 4.4, firma, gestiona la entrega y conserva la respuesta.

| Para empezar | Contenido |
|---|---|
| [Arquitectura y operación](docs/RF01-ARQUITECTURA.md) | Puertos, Nginx, API, PostgreSQL, workers, almacenamiento, recuperación y diagramas. |
| [Integración de un backend](docs/RF01-INTEGRACION.md) | Permisos, contrato v1, ejemplos JSON, idempotencia, estados y descarga de XML. |
| [Desarrollo y pruebas](rust/README.md) | Perfiles de compilación, recursos y límites del laboratorio. |

## Alcance verificable

El punto de referencia `rf01-stag-r2` acredita cuatro casos en Hacienda STAG, FE gravada, TE sin receptor, NC total y ND sobre FE. TE identificado, NC parcial y mensajes receptores 05, 06 y 07 tienen evidencia en laboratorio. Las correcciones sobre TE siguen bloqueadas. Este corte mantiene las restricciones de SANDBOX y exige una autorización independiente por orden.

## Comprobación local sin emitir

Desde la raíz, con Docker Linux, construir la imagen de desarrollo y ejecutar pruebas unitarias sin acceso a la red. La construcción descarga herramientas y dependencias. No requiere una cuenta fiscal, PostgreSQL ni un certificado.

```sh
docker build -t billing-rust-qa .
docker run --rm --network none billing-rust-qa cargo test --offline --locked --lib
docker run --rm --network none billing-rust-qa cargo test --offline --locked --lib --features lab
```

La imagen contiene compilador y recursos para QA. El [Compose de Qx-Suite](compose.qubix.yaml) solo proporciona PostgreSQL sintético para pruebas aisladas. Consultar las guías antes de preparar un entorno de servicio.

## Estructura

- [API y worker](rust/src/) con [Nginx](rust/delivery.conf) y [política de proxy](rust/proxy.inc).
- [Esquema base y perfiles fiscales](rust/bootstrap/), [migraciones SQLx](rust/migrations/) y [firma](rust/signing/). Conservar los finales de línea fijados en Git.
- [Aprovisionamiento](rust/examples/fiscal_setup.rs) y [pruebas de Rust](rust/tests/).
- [Fuentes fijadas](rust/build.rs) de VT02 y VT03 necesarias durante la compilación.

Esta rama se puede compilar sin el árbol histórico de NestJS y Prisma. El punto anterior y los ensayos comparativos siguen disponibles en la etiqueta `rf01-stag-r2`. Para consultarlos por separado, usar `git worktree add --detach ../billing-referencia refs/tags/rf01-stag-r2`. La etiqueta conserva código y documentación, nunca una autorización para reenviar comprobantes.
