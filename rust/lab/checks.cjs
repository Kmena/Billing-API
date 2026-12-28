'use strict';
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const { setTimeout: sleep } = require('node:timers/promises');
const { withServer, isReady } = require('./docker.cjs');
const root = '/api/v1/fiscal-documents/';
const publicMessage = 'An unexpected error occurred.';

async function contract(
  { endpoint, reload },
  { keys, invoice, exempt, unknown },
  kind,
  reference,
  outage,
) {
  assert.equal(kind, 'rust');
  const correlation = 'pilot-private-correlation';
  const responses = {};
  async function check(label, path, key, status, requestId = correlation) {
    const headers = { 'X-Correlation-Id': requestId, 'X-Company-Id': randomUUID() };
    if (key) headers['X-API-Key'] = key;
    const res = await fetch(endpoint + path, {
      headers,
      redirect: 'error',
      signal: AbortSignal.timeout(7000),
    });
    const body = await res.json();
    console.log(kind, label, res.status, body.error?.code || 'ok');
    assert.equal(res.status, status);
    assert.match(res.headers.get('cache-control'), /no-store/);
    if (label === 'invalidId') {
      assert.equal(res.headers.get('x-correlation-id'), requestId);
      assert.deepEqual(Object.keys(body.error).sort(), [
        'code',
        'correlationId',
        'message',
        'timestamp',
      ]);
      assert.equal(body.error.code, 'INTERNAL_SERVER_ERROR');
      assert.equal(body.error.correlationId, requestId);
      assert.equal(body.error.message, publicMessage);
    }
    if (label === 'invalidIdNoKey') {
      assert.equal(res.headers.get('x-correlation-id'), null);
      assert.equal(body.error.code, 'UNAUTHORIZED');
      assert(!Object.hasOwn(body.error, 'correlationId'));
    }
    if (label === 'unknown' || label === 'foreign')
      assert.equal(body.error.code, 'FISCAL_DOCUMENT_NOT_FOUND');
    assert(
      !/bk_(test|live)_|postgresql:|argon2id|securityCode|requestHash|keyHash/.test(
        JSON.stringify(body),
      ),
    );
    if (status >= 400) {
      assert.deepEqual(Object.keys(body), ['error']);
      assert.equal(new Date(body.error.timestamp).toISOString(), body.error.timestamp);
      body.error.timestamp = 'ISO-8601';
    }
    const reply = { status: res.status, correlation: res.headers.get('x-correlation-id'), body };
    if (reference && label !== 'live') {
      const diff = [];
      function compare(left, right, field) {
        if (left === right) return;
        if (
          left &&
          right &&
          typeof left === 'object' &&
          typeof right === 'object' &&
          Array.isArray(left) === Array.isArray(right)
        ) {
          for (const name of new Set([...Object.keys(left), ...Object.keys(right)]))
            compare(left[name], right[name], field + '.' + name);
        } else diff.push(field);
      }
      compare(reference[label], reply, 'response');
      console.log(label, 'diff', diff);
      assert.deepEqual(diff, []);
    }
    responses[label] = reply;
    return reply;
  }
  await check('ready', '/health/ready', null, 200);
  const path = root + invoice.id;
  await check('taxable', path, keys.active, 200);
  const qaId = 'qa-pilot-id';
  async function authorized(label) {
    const result = await check(label, path, keys.active, 200, qaId);
    const idMatches = result.body.id === invoice.id;
    const correlationMatches = result.correlation === qaId;
    console.log(kind, label, { idMatches, correlationMatches });
    assert(idMatches && correlationMatches);
    assert.deepEqual(result.body, responses.taxable.body);
  }
  await authorized('control');
  await Promise.all([authorized('burst1'), authorized('burst2'), authorized('burst3')]);
  await check('invalidId', root + 'not-a-uuid', keys.active, 500, qaId);
  await check('invalidIdNoKey', root + 'not-a-uuid', null, 401, qaId);
  await check('exempt', root + exempt.id, keys.active, 200);
  await check('unknown', root + unknown, keys.active, 404);
  for (const [name, status] of Object.entries({
    missing: 401,
    malformed: 401,
    wrong: 401,
    unassigned: 403,
    foreign: 404,
    writeOnly: 403,
    revoked: 401,
    expired: 401,
    v2: 403,
  }))
    await check(name, path, keys[name], status);
  if (kind === 'rust') {
    await check('live', path, keys.live, 403);
    assert.equal(responses.live.body.error.code, 'API_KEY_ENVIRONMENT_NOT_AUTHORIZED');
    for (const [method, target, status] of [
      ['POST', path, 405],
      ['PUT', path, 405],
      ['HEAD', path, 405],
      ['POST', '/api/v1/invoices', 404],
      ['GET', '/api/v2/fiscal-documents/' + invoice.id, 404],
      ['POST', path + '/prepare-xml', 404],
      ['GET', '/health/live', 404],
    ]) {
      const res = await fetch(endpoint + target, { method, redirect: 'error' });
      assert.equal(res.status, status);
      await res.text();
    }
  }
  reload();
  await sleep(400);
  await check('afterReload', '/health/ready', null, 200);
  assert.equal(isReady(responses.afterReload.status, responses.afterReload.body), true);
  await check('afterReloadFE', path, keys.active, 200);
  await outage(kind, async () => {
    await check('outage', '/health/ready', null, 200);
    assert.equal(isReady(responses.outage.status, responses.outage.body), false);
    assert.equal(responses.outage.body.details.database.status, 'down');
    assert.equal(responses.outage.body.info.database.status, 'down');
    console.log(kind, 'database down confirmed');
    await check('outageDocument', path, keys.active, 401);
    assert.equal(responses.outageDocument.body.error.message, 'API key authentication failed.');
  });
  // Never replay a POST. Once the Rust pool reports ready, the first GET must work.
  const start = performance.now();
  for (;;) {
    assert(performance.now() - start < 30000, 'Read recovery timed out');
    const ready = await fetch(endpoint + '/health/ready', {
      redirect: 'error',
      signal: AbortSignal.timeout(7000),
    });
    if (isReady(ready.status, await ready.json())) {
      const read = await fetch(endpoint + path, {
        headers: { 'X-API-Key': keys.active },
        redirect: 'error',
        signal: AbortSignal.timeout(7000),
      });
      const data = await read.json();
      assert.equal(read.status, 200);
      assert.equal(data.id, invoice.id);
      break;
    }
    await sleep(250);
  }
  console.log(kind, 'recovered ms', Math.round(performance.now() - start));
  await check('recovered', '/health/ready', null, 200);
  assert.equal(isReady(responses.recovered.status, responses.recovered.body), true);
  await check('recoveredFE', path, keys.active, 200);
  return responses;
}

async function transport(owner, settings) {
  await owner.query(
    'CREATE TABLE transport_probe (id text PRIMARY KEY, attempts int NOT NULL DEFAULT 1, done boolean NOT NULL DEFAULT false)',
  );
  await withServer('transport', settings, async ({ endpoint, stopProxy }) => {
    const id = randomUUID();
    const headers = {
      'X-API-Key': 'pilot-private-key',
      'Content-Type': 'application/json',
      'X-Correlation-Id': 'pilot-private-correlation',
      'Idempotency-Key': id,
    };
    const xml = Buffer.from('<xml>' + 'x'.repeat(1048565) + '</xml>').toString('base64');
    const body = JSON.stringify({ invoice: xml, answer: xml }).padEnd(3 * 1024 * 1024);
    const send = (payload, options) =>
      fetch(endpoint + '/synthetic', {
        method: 'POST',
        body: payload,
        headers: { ...headers, ...options },
        redirect: 'error',
        signal: AbortSignal.timeout(8000),
      });
    const count = async () => (await owner.query('SELECT * FROM transport_probe ORDER BY id')).rows;
    assert.equal((await send(body + ' ')).status, 413);
    assert.deepEqual(await count(), []);
    const start = performance.now();
    assert.equal((await send(body)).status, 502);
    assert.deepEqual(await count(), [{ id, attempts: 1, done: false }]);
    console.log('3 MiB post + commit + lost response ms', Math.round(performance.now() - start));
    await sleep(1000);
    assert.equal((await send(body)).status, 200);
    assert.deepEqual(await count(), [{ id, attempts: 2, done: false }]);
    const timeoutId = randomUUID();
    const timeout = { 'X-Probe': 'timeout', 'Idempotency-Key': timeoutId };
    assert.equal((await send(body, timeout)).status, 504);
    assert.equal((await count()).find((x) => x.id === timeoutId).attempts, 1);
    assert.equal((await send(body, timeout)).status, 200);
    stopProxy();
    const result = await owner.query(
      'UPDATE transport_probe SET done=true WHERE NOT done AND attempts=2 RETURNING id',
    );
    assert.deepEqual(result.rows.map((row) => row.id).sort(), [id, timeoutId].sort());
    console.log(
      '413 before write, 502 and 504 without replay, same identity recovered and committed jobs processed with proxy off',
    );
  });
}
module.exports = { contract, transport };
