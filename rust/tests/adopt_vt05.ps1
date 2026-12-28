$ErrorActionPreference='Stop'
Set-Location -LiteralPath (Join-Path $PSScriptRoot '..')
$pg = docker run -d --pull never --rm --name "rf01-setup-$([guid]::NewGuid().ToString('N'))" --network none --read-only --user postgres --cap-drop ALL --security-opt no-new-privileges --tmpfs /tmp:rw,mode=1777 --mount type=volume,destination=/var/run/postgresql postgres:15-alpine sh -ec 'initdb --auth=trust --encoding=UTF8 --locale=C -D /tmp/test >/dev/null; exec postgres -D /tmp/test -c listen_addresses= -k /var/run/postgresql'
if ($LASTEXITCODE -ne 0 -or $pg -notmatch '^[0-9a-f]{64}$') { throw 'isolated PostgreSQL failed to start' }
try {
    for ($i=0;$i -lt 20;$i++) {
        docker exec $pg pg_isready -h /var/run/postgresql -U postgres *> $null
        if ($LASTEXITCODE -eq 0) { break }
        Start-Sleep -Milliseconds 500
    }
    if ($LASTEXITCODE -ne 0) { throw 'socket not ready' }
    docker exec $pg psql -X -v ON_ERROR_STOP=1 -U postgres -c 'CREATE ROLE rf01_setup LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE' -c 'CREATE DATABASE rf01_sandbox OWNER rf01_setup'
    if ($LASTEXITCODE -ne 0) { throw 'failed to create temporary role' }
    # Preserve the separate DDL transactions (PostgreSQL enum additions).
    Get-Content -Raw bootstrap/baseline.sql | docker exec -i $pg psql -X -q -v ON_ERROR_STOP=1 -U rf01_setup -d rf01_sandbox
    if ($LASTEXITCODE -ne 0) { throw 'baseline failed' }
    docker exec $pg psql -X -q -v ON_ERROR_STOP=1 -U rf01_setup -d rf01_sandbox -c 'CREATE TABLE rf01_disposable_test_only(id int)'
    if ($LASTEXITCODE -ne 0) { throw 'fixture marker failed' }
    tar.exe -cf - migrations bootstrap signing/xades.py tests/adopt_vt05.py | docker run -i --rm --network none --pull never --read-only --cap-drop ALL --security-opt no-new-privileges --tmpfs /tmp:rw,exec,size=64m --tmpfs /opt/billing:rw,size=24m,mode=1777 --volumes-from "$($pg):ro" --mount type=volume,source=rf01-vt05-adopt-bin-20261228,target=/build,readonly sha256:cccb87688e7c3f186548d383f3e6b7fe412472721171b0ff5982d88c984c549b sh -ec 'cd /tmp; tar -xf -; mv migrations all; cp -r bootstrap/* signing/xades.py /opt/billing/; python3 -IB tests/adopt_vt05.py'
    if ($LASTEXITCODE -ne 0) { throw 'VT05 synthetic adoption test failed' }
} finally {
    docker stop -t 4 $pg | Out-Null
}
