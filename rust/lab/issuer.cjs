'use strict';
// Reuse the 01 guard, 34 pinned migrations, private DB and disposable role.
const assert = require('node:assert/strict');
const path = require('node:path');
const { randomBytes } = require('node:crypto');
const { execFile } = require('node:child_process');
const { disposable } = require('../../scripts/qq01/database.cjs');

disposable(async (lab) => {
  const url = new URL(lab.BILLING_TEST_DATABASE_URL);
  assert.match(url.pathname, /^\/billing_p0_qx[a-f0-9]{12}_test$/);
  url.host = 'Qx-Suite:5432';
  const values = { QX_TEST_DB: url.href, QX_TEST_TOKEN: lab.BILLING_TEST_RUN_TOKEN };
  const transition = process.argv[2] === 'transition';
  const adjustments = transition || process.argv[2] === 'adjustments';
  const queue = transition ? require('./transition.cjs') :
    adjustments || process.argv[2] === 'delivery' ? require('./delivery.cjs') : null;
  if (transition) values.QX_TRANSITION = 'true';
  const emission = queue || process.argv[2] === 'emission' ? require('./emission.cjs') : null;
  if (emission) Object.assign(values, await emission.seed(lab), {
    NODE_ENV: 'test',
    CORRECTIVE_NOTES_STAG_ENABLED: 'false',
    USE_REAL_HACIENDA: 'false',
    EMAIL_USE_REAL: 'false',
  });
  for (const company of ['a', 'b']) {
    const id = company.repeat(8) + '-0000-4000-a000-000000000001';
    for (const env of ['sandbox', 'production']) {
      const dummy = () => 'private-marker-' + randomBytes(18).toString('hex');
      const credentials = () => JSON.stringify({ username: dummy(), password: dummy() });
      const connection = 'hacienda-conn/' + id + '/' + env.toUpperCase();
      values[connection] = credentials();
      values[connection + '/00000000-0000-4000-a000-000000000099'] = credentials();
      const base = 'fiscal-certs/' + id + '/' + env + '/';
      values[base + 'cert-' + 'a'.repeat(64)] = JSON.stringify({
        pkcs12Base64: Buffer.from(dummy()).toString('base64'),
      });
      values[base + 'pin-' + 'a'.repeat(64)] = dummy();
    }
  }
  if (queue) Object.assign(values, {
    QX_DELIVERY: 'true', BILLING_STAG_ALLOWED_COMPANY_ID:'aaaaaaaa-0000-4000-a000-000000000001',
    // Delivery deliberately expires short leases. Corrections use the
    // worker's ordinary thirty-second lease, including during XSD checks.
    BILLING_QUEUE_LEASE:adjustments ? '30' : '4', BILLING_QUEUE_DELAY_MS:'150', BILLING_QUEUE_QUERY:'3', BILLING_QUEUE_TOKEN:'4',
    BILLING_SIMULATOR_PORT:'9751', SPEC10_SINGLE_STAG_POST:'true',
    BILLING_SIMULATED_ADJUSTMENTS:String(adjustments),
  });
  const run = () =>
    new Promise((resolve) =>
      execFile(
        'docker',
        [
          'run',
          '--rm',
          ...(queue ? ['--name',queue.container] : []),
          ...(transition ? ['-v','/qx-store'] : []),
          '--network',
          'qubix-billing_default',
          '-v',
          path.resolve(__dirname, '..') + ':/src:ro',
          '-v',
          'qx-billing-cargo:/usr/local/cargo',
          '-v',
          'qx-billing-target:/target',
          '-w',
          '/src',
          ...Object.keys(values).flatMap((name) => ['-e', name]),
          emission ? 'qx-billing-rust:06' : 'qx-billing-rust:02',
          ...(emission ? ['python3', '-I', 'lab/certificates.py'] : []),
          'cargo',
          'test',
          '--release',
          '--offline',
          '--locked',
          '--features',
          'lab',
          '--test',
          emission ? 'emission' : 'issuer',
          '--',
          '--nocapture',
        ],
        { env: { ...process.env, ...values }, encoding: 'utf8', timeout: queue ? 600000 : emission ? 600000 : 180000 },
        (error, stdout, stderr) =>
          resolve({ status: error ? (error.code ?? 1) : 0, stdout, stderr }),
      ),
    );
  const result = queue ? await queue.exercise(lab,run,values) : emission ? await emission.withSeries(lab, run) : await run();
  const log = (result.stdout || '') + (result.stderr || '');
  assert(
    !/bk_(test|live)_|postgresql:|argon2id|private-marker-|fiscal-certs\/|hacienda-conn\//i.test(
      log,
    ),
  );
  console.log(log.replace(/detail: Some\(.*\), hint:/g, 'detail: [redacted], hint:').trim());
  assert.equal(result.status, 0);
  assert(log.includes('1 passed'));
  if (!queue && emission) await emission.review(lab, log);
}).catch((err) => {
  console.error('Issuer validation failed', err.name, err.code || '');
  process.exitCode = 1;
});
