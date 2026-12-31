# Billing Rust · BA-01

Conector fiscal de Costa Rica. La aplicación consumidora decide la operación comercial. Billing autoriza la solicitud, asigna numeración, genera y firma el XML 4.4, procesa la entrega y conserva los documentos y la respuesta fiscal.

**Punto de control del desarrollo monoempresa.** La ronda BA-01 acreditó en Hacienda STAG dos facturas electrónicas, cuatro tiquetes, dos notas de crédito y una nota de débito. El cierre se limita a los escenarios probados. Las autorizaciones de la ronda se consumieron. Producción permanece bloqueada.

| Objetivo | Guía |
|---|---|
| Levantar un entorno local desde este clon | [Instalación BA-01](docs/BA01-INSTALACION.md) |
| Entender roles, puertos, eventos, cola, seguridad y recuperación | [Arquitectura BA-01](docs/BA01-ARQUITECTURA.md) |
| Integrar un backend y consultar los contratos v1 | [Secuencia de integración](docs/BA01-ARQUITECTURA.md#integrar-una-aplicación) y [referencia v1 de RF-01](docs/RF01-INTEGRACION.md) |
| Comparar Minimal, Standard, Distributed y LAB multiempresa | [Perfiles privados](docs/BA01-LAB.md) |
| Trabajar con Cargo y las pruebas | [Desarrollo en Rust](rust/README.md) |

## Elegir el entorno

- **Clon Git.** Usá la etiqueta `ba01-mono-stag-checkpoint` para reproducir el punto de control con la documentación, o la rama `qubix/billing-ba01` para editar. El [Compose base](compose.yaml) construye el perfil `lab`, crea una empresa ficticia y usa exclusivamente el simulador TLS. Sirve para integrar una aplicación sin cuenta fiscal. La primera compilación necesita imágenes y dependencias públicas.
- **Candidata privada `ba01-mono-stag-rc.1`.** El ZIP se distribuye por separado. Contiene la imagen Release monoempresa basada en `57346dc`, anterior al commit de esta documentación. [Cómo verificar la entrega](docs/BA01-INSTALACION.md#verificar-la-candidata-privada). No incluye activación fiscal, bases de datos ni material de emisor.
- **RF-01.** La etiqueta histórica `rf01-stag-r2` y las guías [Docker](docs/RF01-DOCKER.md) y [arquitectura](docs/RF01-ARQUITECTURA.md) pertenecen al punto de referencia anterior. Para reproducir BA-01, usá la rama y los comandos de esta guía. No necesitás el árbol NestJS ni Prisma para ejecutar Billing Rust.

## Primer recorrido local

Desde la raíz de un clon limpio, con Docker Linux y Compose v2, elegí un nombre de proyecto nuevo. El ejemplo publica solo Nginx en `127.0.0.1:8080`.

```sh
docker compose -p ba01-local up -d --build --wait
docker compose -p ba01-local ps -a
docker compose -p ba01-local run --rm --no-deps -T client
```

El último comando crea **una FE sintética por ejecución**, comprueba su idempotencia, consulta el resultado simulado y coteja ambos XML. Para leer una FE ya creada sin generar otra, seguí [la comprobación por identificador](docs/BA01-INSTALACION.md#comprobar-el-laboratorio). Para detener el entorno conservando volúmenes, esperá a que no queden trabajos en curso y ejecutá `docker compose -p ba01-local down`.

## Límites

Los mensajes receptores tienen evidencia de laboratorio independiente y quedan fuera de la acreditación real monoempresa. Las correcciones de tiquetes siguen bloqueadas. El perfil multiempresa requiere su propio catálogo sintético. La aceptación de los nueve comprobantes no acredita capacidad de carga, uso de múltiples empresas reales ni homologación productiva.
