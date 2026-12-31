# BA-01 · Instalación y verificación

[Inicio](../README.md) · [Arquitectura](BA01-ARQUITECTURA.md) · [Perfiles privados](BA01-LAB.md)

| Entrega | Qué instala | Resultado verificable |
|---|---|---|
| Código de `qubix/billing-ba01` | Laboratorio con PostgreSQL, API, worker, Nginx, simulador TLS y cliente sintético | Recorrido local de integración |
| ZIP privado `ba01-mono-stag-rc.1.zip` | Imagen Release sin características de laboratorio | Identidad de la candidata instalada en el motor Docker local |

Las dos entregas usan compilaciones y requisitos de arranque distintos. No cargués la imagen STAG en el Compose de laboratorio. No montés datos de otra instalación en un proyecto nuevo.

## Instalar desde Git

### Requisitos del laboratorio ordinario

- Git y acceso al repositorio, Docker con contenedores Linux, BuildKit y Compose v2 reciente. En Windows, usar Docker Desktop en modo Linux. Para las composiciones con `!override`, usar Compose 2.24.4 o posterior.
- Espacio para la compilación en varias etapas y para PostgreSQL y los volúmenes. La primera construcción necesita acceso a las imágenes de base y a las dependencias declaradas en el [Dockerfile](../Dockerfile). No se necesita un servidor Rust, Java o PostgreSQL instalado en el host.
- Puerto TCP local 8080 disponible. Si está ocupado, fijá `BILLING_LAB_PORT`, por ejemplo `export BILLING_LAB_PORT=18080` en una shell POSIX o `$env:BILLING_LAB_PORT = '18080'` en PowerShell. Conservá el mismo valor en todos los comandos.
- Directorio limpio, sin archivos de configuración heredados ni secretos. Conservá los finales de línea del repositorio, sobre todo en [migraciones SQLx](../rust/migrations/).

### Elegir la referencia de Git

Para reproducir el punto de control con la documentación, cloná la etiqueta `ba01-mono-stag-checkpoint`. Git deja el HEAD separado. Es la opción para lectura y verificación. La candidata binaria privada se construyó desde la revisión previa indicada al final de esta guía.

```sh
git clone --single-branch --branch ba01-mono-stag-checkpoint https://github.com/Kmena/Billing-API.git billing-ba01
```

Para editar, elegí en cambio la rama de trabajo. Su punta puede avanzar después del punto de control.

```sh
git clone --single-branch --branch qubix/billing-ba01 https://github.com/Kmena/Billing-API.git billing-ba01
```

### Levantar el laboratorio

Ejecutá un solo comando de clonación de los anteriores. Desde el directorio que contiene el clon, verificá la revisión y el estado antes de construir. Si elegiste la etiqueta, `git branch --show-current` no imprime una rama.

```sh
cd billing-ba01
git branch --show-current
git rev-parse HEAD
git status --short
docker compose version
docker compose -p ba01-local config --quiet
docker compose -p ba01-local up -d --build --wait
docker compose -p ba01-local ps -a
```

Elegí otro valor de `-p` si `ba01-local` ya identifica un proyecto ajeno. Mantené el mismo proyecto y los mismos archivos Compose al verificar, reiniciar y detener. El [Compose de Qx-Suite](../compose.qubix.yaml) proporciona PostgreSQL de pruebas independiente. No se requiere en este recorrido.

**Qué ocurre al arrancar**

1. [bootstrap](../lab/bootstrap.py) prepara material sintético y los volúmenes. El servicio `db` aplica [init.sql](../lab/init.sql) y el [esquema base](../rust/bootstrap/baseline.sql) en un volumen nuevo.
2. [init](../lab/run.py) prepara las migraciones ordinarias hasta 0707 y la identidad de prueba. Los servicios `bootstrap` e `init` deben terminar con código 0.
3. `vt04-sim`, `db`, `billing-api`, `worker` y `nginx` deben quedar saludables. La inicialización y el calentamiento de los verificadores pueden demorar en un host compartido.
4. El objetivo de construcción de Compose es `lab` con optimización Release y transporte simulado. `docker build .` sin objetivo selecciona `qa`, una imagen de desarrollo. Optimización Release y transporte real son decisiones independientes.

## Comprobar el laboratorio

Con el puerto predeterminado, comprobá las dos sondas locales y ejecutá el cliente de prueba.

```sh
curl --fail --silent --show-error http://127.0.0.1:8080/health/live
curl --fail --silent --show-error http://127.0.0.1:8080/health/ready
docker compose -p ba01-local run --rm --no-deps -T client
```

En PowerShell se puede usar `curl.exe`. Comprobá `status=ok` y `details.database.status=up`. El código HTTP por sí solo no verifica la base. El worker separado usa su propia [sonda](../lab/check.py).

El [cliente sintético](../lab/smoke.py) usa los datos de [invoice.json](../lab/invoice.json) y el volumen privado del cliente. Repite el alta con la misma clave para comprobar que se conserva la identidad, prepara la firma, encola el trabajo y verifica estado y descargas. La salida esperada incluye un `documentId` de laboratorio y la línea siguiente.

```text
PASS_LAB simulator=TLS status=ACCEPTED posts=1 xml=2 anonymous=401
```

Guardá ese identificador para una comprobación posterior. Para **solo lectura**, asigná a `LAB_DOC_ID` el UUID sintético mostrado por el cliente y usá este comando POSIX.

```sh
docker compose -p ba01-local run --rm --no-deps -T client python3 -IB /lab/smoke.py --check "$LAB_DOC_ID"
```

El chequeo comprueba los dos artefactos y la denegación de acceso anónimo. Si la ejecución inicial se interrumpe, revisá primero la orden existente. Ejecutar de nuevo el cliente sin `--check` crea una orden diferente.

## Parada y recuperación

- Ante una espera agotada, revisá `docker compose -p ba01-local ps -a`. Si la inicialización sigue activa, esperá su finalización. Ante un error, conservá la causa y los volúmenes. No reinicialices una base existente ni alteres la cola a mano.
- Si la instalación quedó incompleta y las dependencias ya se recuperaron, usá `docker compose -p ba01-local up -d --no-recreate --wait` con exactamente los mismos archivos, proyecto e imagen. Comprobá el estado antes de enviar otra orden de laboratorio.
- Para detener, cerrá nuevas solicitudes, esperá a que concluyan los trabajos y ejecutá `docker compose -p ba01-local down`. Los volúmenes se conservan. Para recuperar el mismo entorno, ejecutá `docker compose -p ba01-local up -d --no-build --wait` y verificá la FE anterior por identificador.
- Mantené juntos los volúmenes de base, almacenamiento, inicialización, cliente, firma, tokens y simulador. No edites scripts montados en caliente. Antes de sustituir una versión, conservá la imagen y el directorio originales. Verificá que el esquema sea compatible antes de revertir. No degradés migraciones instaladas.

## Perfiles alternativos

El laboratorio base publica el proxy en loopback. El [archivo standalone](../compose.standalone.yaml) reúne API y worker en el proceso `billing-api` y reduce a cero la escala de `worker`. El ejemplo usa un proyecto separado.

```sh
docker compose -p ba01-unificado -f compose.yaml -f compose.standalone.yaml config --quiet
docker compose -p ba01-unificado -f compose.yaml -f compose.standalone.yaml up -d --build --wait
docker compose -p ba01-unificado -f compose.yaml -f compose.standalone.yaml ps -a
```

No compartás el puerto de otro laboratorio activo. Para los tres perfiles privados sin puertos publicados, consultá [BA01-LAB](BA01-LAB.md). La variante `lab-multi` requiere un clon sintético ya preparado y la migración exclusiva 0708. El inicializador ordinario no prepara ese catálogo.

## Verificar la candidata privada

El paquete privado se identifica como `ba01-mono-stag-rc.1`. Su ejecutable fue construido para Linux amd64 desde la revisión `57346dc138d31d05261366dd2203c5722b84547c`, anterior a este cambio documental, con Cargo bloqueado en Release y sin `lab` ni `lab-multi`. Git conserva el código. El ZIP, la imagen exportada y las evidencias fiscales no se incorporan al repositorio.

| Objeto | Identidad |
|---|---|
| Archivo exportado | `billing.tar` · 471.008.256 bytes |
| SHA-256 del TAR | `23d21e290cd820db88d9e081f51a6aba744c25f87fdcac8c53e22f84453c0292` |
| Etiqueta restaurada por Docker | `ba01-mono:57346dc-r2` |
| ID de imagen local | `sha256:38293776784f73071a92a815c44fa27f41857a6a04e3d605ad50f0b251c75711` |
| SHA-256 de `/usr/local/bin/billing` | `bbee96d2fbcaa0f1c5288d9a7a23789ca16d98cfde7b049417cf093a7d5c5c44` |

Verificá el origen y el manifiesto `SHA256SUMS` de la distribución por un canal confiable. Desde el directorio privado del paquete descomprimido, confirmá que el contexto Docker corresponde al motor local autorizado. Estos comandos de PowerShell cargan e inspeccionan la imagen sin iniciar servicios.

```powershell
docker context show
if ($LASTEXITCODE -ne 0) { throw 'Revisar contexto Docker' }
$tag = 'ba01-mono:57346dc-r2'
$id = 'sha256:38293776784f73071a92a815c44fa27f41857a6a04e3d605ad50f0b251c75711'
$hash = '23d21e290cd820db88d9e081f51a6aba744c25f87fdcac8c53e22f84453c0292'
if ((Get-FileHash -LiteralPath ./billing.tar -Algorithm SHA256).Hash -ne $hash) {
    throw 'El TAR no coincide con la entrega'
}
$prior = docker image ls --quiet --no-trunc --filter "reference=$tag"
if ($LASTEXITCODE -ne 0) { throw 'Inventario no disponible' }
if ($prior -and $prior -ne $id) { throw 'Etiqueta ocupada por otra versión' }
if (-not $prior) {
    docker image load --input ./billing.tar
    if ($LASTEXITCODE -ne 0) { throw 'Carga fallida' }
}
$raw = docker image inspect $tag
if ($LASTEXITCODE -ne 0) { throw 'Imagen ausente' }
$img = ($raw | ConvertFrom-Json)[0]
$labels = $img.Config.Labels
if ($img.Id -ne $id -or $img.Os -ne 'linux' -or $img.Architecture -ne 'amd64' -or
    $img.Config.User -ne '10001:10001' -or $img.Config.WorkingDir -ne '/src' -or
    $labels.'org.opencontainers.image.revision' -ne '57346dc138d31d05261366dd2203c5722b84547c' -or
    $labels.'io.qubix.billing.features' -ne 'none' -or
    $labels.'io.qubix.billing.profile' -ne 'release' -or
    $labels.'io.qubix.billing.environment' -ne 'SANDBOX') {
    throw 'Identidad o perfil inesperados'
}
'Imagen instalada sin iniciar procesos'
```

La verificación termina aquí. La imagen requiere aprovisionamiento externo del esquema base y los roles, emisor, punto, numeración, material de firma, permisos M2M, almacén privado y confianza independiente en la respuesta. Tampoco incluye el servicio de Afiliaciones ni el proxy. Revisá los [controles F01–F03](BA01-ARQUITECTURA.md#controles-de-instalación) antes de planificar un entorno autorizado. Ni cargar el TAR ni disponer del código habilita una nueva emisión.
