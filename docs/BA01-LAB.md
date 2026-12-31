# BA-01 · Instalación privada de laboratorio

Esta guía requiere un clon limpio de la misma revisión para imagen, scripts, SQL y proxy. Usá Docker con contenedores Linux, BuildKit, Compose v2.24.4 o posterior con `!override` y Python 3.11 o posterior para las comprobaciones locales. Los perfiles privados asignan CPU 0–5 y reservan 6–7 al simulador y cliente. Requieren ocho CPU visibles y más de 10 GiB de memoria disponible contando procesos auxiliares.

El [Dockerfile](../Dockerfile) usa Rust Bookworm fijado por digest, Cargo.lock, libcurl, Python, XMLSec, cryptography, lxml, xmlschema 4.3.2, elementpath 5.1.4 y Java 17. La primera construcción necesita bases locales o acceso a sus registros y a las dependencias públicas declaradas. El procesamiento LAB solo usa el simulador TLS interno. PostgreSQL 15 conserva órdenes, reservas e intentos. No se requiere Redis.

## Instalar un laboratorio nuevo de una empresa

Desde la raíz, con `postgres:15-alpine` y `nginx:stable-alpine` disponibles localmente para los perfiles que los necesitan, elegí una composición.

| Perfil | Proceso de Billing | Borde | Archivos después de compose.yaml, en orden |
|---|---|---|---|
| Minimal | standalone | Salud interna, sin cliente ni Nginx | compose.standalone.yaml, private, minimal |
| Standard | standalone | Nginx interno | compose.standalone.yaml, private, standard |
| Distributed | api y worker separados | Nginx interno | private, distributed |

Las abreviaciones de la tabla corresponden a `qa/ba01-lab/compose.<nombre>.yaml`. Ejemplo Standard en una terminal POSIX, con un nombre de proyecto nuevo y exclusivo.

```sh
docker build --target lab -t ba01-profile:lab .
python3 -B scripts/check_lab_profiles.py
docker compose -p ba01-local-standard -f compose.yaml -f compose.standalone.yaml -f qa/ba01-lab/compose.private.yaml -f qa/ba01-lab/compose.standard.yaml up -d --no-build --pull never --wait --wait-timeout 480
```

Usá la misma lista de archivos y proyecto con `ps` para verificar salud y con `down` para detener sin borrar volúmenes. Mantené una instalación por proyecto. El objetivo `lab` inicializa la identidad sintética y las migraciones ordinarias hasta 0707. Los perfiles privados no publican puertos. API escucha en 3000, Nginx en 8080 donde aplica y PostgreSQL en 5432. El [laboratorio ordinario](RF01-DOCKER.md) sigue disponible por separado.

## Candidata multiempresa con clon preaprovisionado

La imagen `lab-multi` requiere un catálogo de laboratorio existente. Esta opción solo soporta la ruta multiempresa FE en Distributed sobre un host. No uses el inicializador de empresa única contra el catálogo v2.

```sh
docker build --pull=false --target lab-multi -t ba01-candidate:lab .
python3 -B scripts/check_lab_candidate.py --config --image ba01-candidate:lab
```

El verificador inspecciona modelos y abre un contenedor efímero de solo lectura, sin red, datos montados ni ejecución de Billing. La imagen contiene el binario y sus dos enlaces, auxiliares fiscales y SQL 0401–0708. No incluye los asistentes de alta, las identidades ni los volúmenes del laboratorio.

Antes de activar la [variante multiempresa](../qa/ba01-lab/compose.multi.yaml), exigir un clon sintético drenado y verificado con estas condiciones.

- PostgreSQL 15 y base y rol `vt06`. Las doce migraciones instaladas deben coincidir byte a byte por SHA-384, incluida [0708](../qa/ba01-lab/migrations/0708_association_grants.sql). La vista `billing_lab_grants`, las asociaciones y la autorización por punto deben estar vigentes.
- Empresa de control VT06 y emisores de prueba en tenants `ba08-lab-0` o `ba08-lab-1`. Solo TEST, SANDBOX y SIMULATOR_TLS. Cliente v2 ligado a su asociación, con permisos explícitos para la operación y el documento. Sin órdenes reales ni pendientes.
- Volúmenes privados del mismo proyecto y corte para postgres, db-init, signing, mock, client, artifacts y tokens. Verificar su procedencia, marcadores e integridad. El clon debe disponer de `/exchange/issuers/<empresa>/app.json`, contrapartes sintéticas en `/mock/issuers` y actores en `/client/actors`. Los paquetes por emisor son archivos regulares 0600 de UID 10001 sin enlaces. Nunca copiarlos a Git, al contexto de construcción o a los informes.

Si falta el clon, detenerse en la validación del paquete. El overlay verifica marcadores, directorios y PostgreSQL ya inicializado. API y worker verifican el catálogo. Esas comprobaciones no sustituyen la revisión de integridad del clon. Usá el nombre de su proyecto en lugar del ejemplo y asegurá que no haya otros consumidores.

```sh
docker compose -p ba01-clon-lab -f compose.yaml -f qa/ba01-lab/compose.private.yaml -f qa/ba01-lab/compose.distributed.yaml -f qa/ba01-lab/compose.multi.yaml up -d --no-build --pull never --wait --wait-timeout 480
```

La variante fija `BILLING_LAB_SCOPE=ba01-scope` en API, worker y simulador. Por defecto consume en serie. Solo en worker, `BILLING_LAB_ADMISSION=2` permite dos reservas globales y una por empresa. Con esa opción, `BILLING_LAB_LOCAL_SLOTS=1` limita cada réplica a una plaza. Cualquier cambio requiere drenar primero, comprobar el modelo final y conciliar estados, intentos y pares XML. Para revertir, restaurá la imagen y los archivos del mismo corte sobre el clon compatible, sin degradar la base. No hay habilitación de STAG, producción, acceso público ni operación multinodo.
