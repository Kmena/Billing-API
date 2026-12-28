// Node >= 20, no network. Compile a restricted client for these OpenAPI operations.
import { readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
const raw = readFileSync(new URL('./rf01.openapi.json', import.meta.url));
const spec = JSON.parse(raw);
const endpoints = spec.servers.map(server => server.url);
assert.deepEqual(endpoints, ['http://cl01-proxy:8080', 'http://billing-api:3000']);
const operations = {};
for (const [path, verbs] of Object.entries(spec.paths)) {
  assert.match(path,/^\/api\/v1\/[a-zA-Z0-9{}/-]+$/);
  for (const [verb, op] of Object.entries(verbs)) {
    assert.ok(['get', 'post'].includes(verb) && !operations[op.operationId]);
    const body = op.requestBody?.content['application/json'].schema.$ref.split('/').pop();
    if (body) assert.ok(spec.components.schemas[body]);
    const params = op.parameters.map(p => [p.name, p.in, p.required, p.schema.enum?.length === 1 ? p.schema.enum[0] : null]);
    operations[op.operationId] = { method:verb.toUpperCase(), path, params, body };
  }
}
const evidence = spec.components.schemas.Evidence.properties;
const source = '// Generated from rf01.openapi.json SHA-256 ' + createHash('sha256').update(raw).digest('hex') +
  '\nconst endpoints = ' + JSON.stringify(endpoints) + ';\nconst operations = ' + JSON.stringify(operations,null,2) +
  ';\nconst evidence = ' + JSON.stringify({ operation:evidence.operation.enum[0],
    equivalenceContractVersion:evidence.equivalenceContractVersion.enum[0] }) +
  ';\nexport ' + billingLab.toString() + '\n';
const file = new URL('./rf01-client.mjs', import.meta.url);
if (process.argv.includes('--check')) assert.equal(readFileSync(file, 'utf8').replaceAll('\r\n','\n'), source);
else writeFileSync(file, source);

function billingLab({ baseURL, apiKey }) {
  if (!endpoints.includes(baseURL) || typeof apiKey !== 'string' || !apiKey) throw Error('INVALID_LAB_CONFIGURATION');
  return Object.fromEntries(Object.entries(operations).map(([name, def]) => [name, async args => {
    let path = def.path;
    const params = new URLSearchParams();
    const headers = { 'X-API-Key':apiKey };
    for (const [field, location, required, fixed] of def.params) {
      const key = { 'Idempotency-Key':'key', idempotencyKey:'key', 'X-Review-Reason':'reason',
        'X-Correlation-Id':'correlationId' }[field] ?? field;
      const value = fixed ?? args[key] ?? (key === 'correlationId' ? crypto.randomUUID() : undefined);
      if (value == null && !required) continue;
      if (typeof value !== 'string') throw Error('INVALID_ARGUMENT_' + field);
      if (location === 'path') {
        if (!/^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(value)) throw Error('INVALID_UUID');
        path = path.replace('{' + field + '}', value);
      } else if (location === 'query') params.set(field,value);
      else headers[field] = value;
    }
    if (params.size) path += '?' + params;
    let body;
    if (def.body) {
      headers['Content-Type']='application/json';
      body = JSON.stringify(def.body === 'Evidence' ? { ...evidence,
        idempotencyKey:args.key, fiscalPayload:args.body } : args.body);
    }
    const response = await fetch(baseURL + path, { method:def.method, headers, body,
      redirect:'error', signal:AbortSignal.timeout(30000) });
    const raw = await response.text();
    let result;
    try { result = JSON.parse(raw); }
    catch { result = null; } // Never echo unstructured transport diagnostics.
    return { status:response.status, body:result, correlationId:response.headers.get('x-correlation-id') };
  }]));
}
