# Billing Rust en Docker para integración local

Esta instalación crea una empresa ficticia, una clave M2M propia y un simulador TLS. Permite integrar un backend sin disponer de una cuenta de Hacienda. No necesita los repositorios, volúmenes ni credenciales de otro equipo.

## Primer arranque

Instalá Git y Docker con contenedores Linux y Compose v2 reciente. En Windows usá Docker Desktop con WSL 2. La primera compilación necesita internet para descargar imágenes y dependencias. La operación fiscal del laboratorio queda en una red interna.

```sh
git clone --single-branch --branch qubix/billing-rf01 https://github.com/Kmena/Billing-API.git billing-rust
cd billing-rust
docker compose up -d --build --wait
docker compose ps -a
```

Los procesos `bootstrap` e `init` terminan con código 0. PostgreSQL, el simulador, la API, el worker y Nginx permanecen en ejecución. El control de salud del worker solo comprueba el proceso. El cliente de prueba comprueba el procesamiento efectivo. Si ya usás el puerto 8080, definí `BILLING_LAB_PORT` antes de levantar el proyecto. En PowerShell, por ejemplo, `$env:BILLING_LAB_PORT = '18080'`. Conservá el valor para las siguientes invocaciones.

Comprobá [la disponibilidad local](http://127.0.0.1:8080/health/ready). Deben aparecer `status: ok` y `details.database.status: up`. El puerto del ejemplo supone la configuración predeterminada.

### Perfil de compilación de BA-01

En el código que incorpora BA-01, Compose construye el target `lab` con el perfil Cargo `release` convencional para la API, el worker y los auxiliares `vt04_seed` y `lab_m2m`. El simulador queda fijado al compilar. El target por defecto de `docker build .` sigue siendo `qa`. Para verificar el perfil y el ID de la imagen en uso, ejecutá desde el mismo proyecto:

```sh
docker image inspect -f '{{.Id}} {{index .Config.Labels "io.qubix.billing.lab-profile"}}' "$(docker compose images -q billing-api)"
```

Antes de cambiar de perfil, conservá la imagen anterior con una etiqueta local y registrá su ID. Detené las nuevas solicitudes, dejá que el worker drene la cola y conciliá las órdenes con acuse. Para reproducir el perfil anterior desde el mismo código, con el mismo nombre de proyecto y sus volúmenes, ejecutá:

```sh
docker compose build --build-arg LAB_PROFILE=dev bootstrap
docker compose down
docker compose up -d --no-build --wait
```

Para volver a Release, repetí el procedimiento con `LAB_PROFILE=release`. Conservá los volúmenes en ambos cambios. Verificá el perfil, la salud de los servicios, el estado y las huellas de los XML anteriores, y comprobá que no hubo otro POST para los acuses previos. Ejecutá el cliente de ejemplo sólo si querés generar una nueva FE sintética.

### Si Docker agotó las subredes automáticas

Ante `all predefined address pools have been fully subnetted`, podés usar el [archivo opcional de redes](../lab/subnets.yaml). Antes comprobá que `10.253.116.0/28` y `10.253.116.16/28` no estén en uso en tu Docker, red local o VPN. Si coinciden, definí otros rangos privados libres en `BILLING_LAB_SUBNET` y `BILLING_INGRESS_SUBNET`. No elimines las redes de otros proyectos.

```sh
docker compose -f compose.yaml -f lab/subnets.yaml up -d --build --wait
docker compose -f compose.yaml -f lab/subnets.yaml run --rm --no-deps -T client
```

Si elegís esta alternativa, mantené ambos argumentos `-f` después de `docker compose` en los demás comandos, incluido `down`. Para otro laboratorio simultáneo necesitás también otro par de subredes libres.

## Probar sin conocer la clave

```sh
docker compose run --rm --no-deps -T client
```

Cada ejecución de este comando crea una FE ficticia de ₡113. El [cliente de ejemplo](../lab/smoke.py) repite el alta con la misma identidad, comprueba que obtiene el mismo documento, solicita la firma y encola el envío una sola vez. Después consulta el resultado y verifica las huellas y la protección de los dos XML. El mensaje esperado es `PASS_LAB simulator=TLS status=ACCEPTED posts=1 xml=2 anonymous=401`. Es una aceptación del simulador.

Guardá el UUID impreso como `documentId`. Para consultar esa misma orden tras reiniciar, sustituí `UUID_DE_LA_FE` por su valor. Esta variante no crea documentos.

```sh
docker compose down
docker compose up -d --wait
docker compose run --rm --no-deps -T client python3 -IB /lab/smoke.py --check UUID_DE_LA_FE
```

## Conectar el backend de tu proyecto

| Configuración del consumidor | Valor |
|---|---|
| URL base desde la máquina anfitriona | `http://127.0.0.1:8080` |
| URL base desde el servicio client | `http://nginx:8080` |
| Empresa de laboratorio | `00000000-0000-4000-8000-000000000606` |
| Ambiente de la API | `SANDBOX` |
| Sucursal y terminal de FE | `001` y `00006` |
| Autenticación | Cabecera `X-API-Key` con la clave TEST de esta instalación |
| Ejemplo de petición | [invoice.json](../lab/invoice.json) |

Desde un backend iniciado **en el anfitrión** podés cargar la clave en la sesión de desarrollo sin imprimirla. Los nombres de las variables del consumidor son ilustrativos. No incorporés estos valores al frontend ni al repositorio.

**PowerShell**

```powershell
$env:BILLING_BASE_URL = 'http://127.0.0.1:8080'
$env:BILLING_COMPANY_ID = '00000000-0000-4000-8000-000000000606'
$env:BILLING_API_KEY = (docker compose run --rm --no-deps -T client cat /client/api-key)
if ($LASTEXITCODE -ne 0 -or !$env:BILLING_API_KEY) { throw 'Clave LAB no disponible' }
```

**Bash**

```bash
export BILLING_BASE_URL=http://127.0.0.1:8080
export BILLING_COMPANY_ID=00000000-0000-4000-8000-000000000606
BILLING_API_KEY="$(docker compose run --rm --no-deps -T client cat /client/api-key)" && test -n "$BILLING_API_KEY" && export BILLING_API_KEY
```

Arrancá el backend desde esa sesión. Quitá la variable al terminar. Si el backend se ejecuta en otro contenedor, su propio localhost no apunta a Billing. Conectalo a la red de entrada del mismo proyecto (`billing-rust-lab_ingress` por defecto) y usá `http://nginx:8080`. Inyectá la clave en el backend por un canal privado. No lo conectés a la red interna de PostgreSQL.

Seguí el [contrato de integración](RF01-INTEGRACION.md). Para una factura generá una sola `Idempotency-Key` con prefijo `sim-cobros-` y UUID. Persistí el ID de la venta antes de solicitar el envío. HTTP 202 acredita la recepción de la solicitud en Billing. Usá `submission` para conocer el resultado. Si se pierde la respuesta, retomá la consulta por la misma identidad.

## Arquitectura y límites

```mermaid
flowchart LR
    backend[Backend consumidor] -->|127.0.0.1:8080| nginx[Nginx]
    subgraph lab[Red interna de laboratorio]
      nginx -->|3000| api[API Rust]
      api --> db[(PostgreSQL)]
      db --> worker[Worker Rust]
      worker -->|8443 TLS| sim[Simulador local]
      api --> store[(XML)]
      worker --> store
    end
```

- Este Compose usa binarios compilados con `--features lab` y destinos de simulador fijos. No se deben montar datos fiscales, P12 o credenciales externas. La URL SANDBOX por sí sola no acredita aislamiento en otras instalaciones.
- El simulador local está orientado a FE, TE y notas sobre FE. No equivale a la validación tributaria de Hacienda. No incluye un escenario de facturas de proveedor para MR. Las correcciones sobre TE siguen bloqueadas.
- Los volúmenes de Docker conservan la base, XML, identidad de laboratorio, tokens y simulador. No uses `down -v` si querés conservarlos. No copies volúmenes entre instalaciones. La inicialización verifica el conjunto y evita reemplazar silenciosamente credenciales existentes.
- Una interrupción durante el primer aprovisionamiento puede dejar una identidad incompleta. Ante ese bloqueo o si vence la verificación del emisor ficticio, conservá el proyecto y creá otro con un nombre y puerto nuevos. Por ejemplo, configurá `BILLING_LAB_PORT=18081` y usá `docker compose -p billing-lab-2 up -d --build --wait`. Repetí el mismo `-p` en los comandos del nuevo laboratorio.
- Para diagnóstico local, usá `docker compose ps -a` y `docker compose logs --tail 40 bootstrap init billing-api worker vt04-sim`. Revisá cualquier salida antes de compartirla. No publiques configuraciones, claves, XML, volcados ni la salida completa de inspección de contenedores.
- Para detener todo manteniendo datos, ejecutá `docker compose down` desde el mismo directorio. El archivo alternativo `compose.qubix.yaml` corresponde al laboratorio anterior de PostgreSQL y no es necesario aquí.
