# Billing Rust · RF-01

Conector fiscal de Costa Rica para aplicaciones que emiten comprobantes o registran la decisión del comprador. El backend consumidor define la operación. Billing autoriza, numera, genera XML 4.4, firma, gestiona la entrega y conserva la respuesta.

| Para empezar | Contenido |
|---|---|
| [Laboratorio Docker](docs/RF01-DOCKER.md) | Arranque desde cero, empresa sintética, M2M y ejemplo de integración con simulador TLS. |
| [BA-01 · Perfiles privados](docs/BA01-LAB.md) | Minimal, Standard, Distributed y candidata multiempresa para un clon sintético ya aprovisionado. |
| [Arquitectura y operación](docs/RF01-ARQUITECTURA.md) | Puertos, Nginx, API, PostgreSQL, workers, almacenamiento, recuperación y diagramas. |
| [Integración de un backend](docs/RF01-INTEGRACION.md) | Permisos, contrato v1, ejemplos JSON, idempotencia, estados y descarga de XML. |
| [Desarrollo y pruebas](rust/README.md) | Perfiles de compilación, recursos y límites del laboratorio. |

## Arranque rápido con Docker Compose

Con Docker Linux y Compose v2, desde la raíz del clon:

```sh
docker compose up -d --build --wait
docker compose run --rm --no-deps -T client
```

El primer comando prepara el laboratorio y publica Nginx en [127.0.0.1:8080](http://127.0.0.1:8080/health/ready). El segundo procesa una FE **ficticia** por el simulador, comprueba idempotencia y descarga ambos XML. No requiere cuenta fiscal. Para detenerlo conservando datos usá `docker compose down`. Consultá [la guía de Docker](docs/RF01-DOCKER.md) para conectar tu aplicación.

## Alcance verificable

El punto de referencia `rf01-stag-r2` acredita FE gravada, TE sin receptor, NC total y ND sobre FE en STAG. Las rondas posteriores de la rama acreditaron TE identificado, NC parcial y dos TE avanzados. Los mensajes receptores 05, 06 y 07 tienen evidencia de laboratorio independiente. Las correcciones sobre TE siguen bloqueadas. Ninguna autorización de STAG se incluye en el paquete.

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
