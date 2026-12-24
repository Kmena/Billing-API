# Piloto de lecturas · QQ 02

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

## Evidencia

- [Acceso temporal](lab/access.sql) limitado a cinco tablas y columnas concretas. [Pruebas](lab/run.cjs) de denegación incluso sin el valor predeterminado de solo lectura. Comparación de todas las filas y columnas antes y después de Rust. NestJS registra auditoría y uso de claves, por lo que la comprobación de NestJS omite esas dos tablas. No registrar por consola las filas ni las credenciales.
- [Cabeceras, métodos y comparación por campo](lab/checks.cjs). Se valida cada fecha de error y se normaliza solo esa marca temporal. El identificador de correlación es fijo en la comparación. El código SQL devuelve exclusivamente la proyección pública y vuelve a comprobar la autorización al obtener el documento. La empresa y el ambiente proceden de las relaciones en PostgreSQL. La comprobación adicional del ambiente en el recurso cubre la ausencia de ambiente en la ruta de lectura v1.
- [Límites compartidos](proxy.inc) fijados antes de comparar. Para la sonda aislada se admiten dos XML sintéticos de 1 MiB cada uno, en Base64, con envoltura JSON hasta 3 MiB. El límite es del laboratorio, pendiente del contrato externo del MR. Un servidor desechable [independiente](lab/transport.conf) procesa el POST de prueba, guarda un trabajo ajeno a las tablas fiscales y pierde la respuesta. La recuperación se hace con la misma identidad. La sonda nunca se monta en el servidor de lectura. Esta comprobación mide el transporte, no acredita aún el trabajador fiscal de 07.
- [Medidas](lab/measure.cjs) con los límites previos de [01](../scripts/qq01/fixtures.json). Mismas FE en la misma base durante toda la serie. Dos procesos nuevos por versión en orden Nest, Rust, Rust, Nest. Límites comunes de 2 CPU y 1 GiB, Nginx y cliente idénticos. Cuatro calentamientos y dos rondas de 20 GET por proceso con dos clientes. Percentiles por rango superior. Mediana de las cuatro rondas para cada métrica. Arranque desde la señal de inicio del proceso hasta la primera respuesta lista a través del proxy. Excluye creación de contenedores. CPU de proceso de usuario y sistema y RSS muestreada del servidor por `/proc/1/stat`, incluyendo todos los hilos. El cliente se mide aparte. Las cifras no se comparan directamente con Windows en 01, donde ts-node y el cliente compartían proceso.
