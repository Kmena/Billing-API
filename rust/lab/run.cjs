'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { fork } = require('node:child_process');
const path = require('node:path');
const { randomBytes } = require('node:crypto');

const { fromRoot } = require('../../scripts/qq01/reference.cjs');
const { disposable } = require('../../scripts/qq01/database.cjs');
const { withServer } = require('./docker.cjs');
const { benchmark, compare } = require('./measure.cjs');
const { contract, transport } = require('./checks.cjs');
const { Client } = fromRoot('pg');
const password = process.env.QX_ADMIN_PASSWORD;
const admin = new Client({
  host: '127.0.0.1',
  port: 55482,
  database: 'postgres',
  user: 'qx_admin',
  password,
  connectionTimeoutMillis: 6000,
});

async function seed(env) {
  const child = fork(path.join(__dirname, 'fixtures.cjs'));
  return new Promise((resolve, reject) => {
    let data;
    child.once('message', (x) => {
      data = x;
    });
    child.once('error', reject);
    child.once('exit', (code) =>
      code === 0 && data ? resolve(data) : reject(new Error('Seeding failed')),
    );
    child.send(env);
  });
}

async function snapshot(owner, all) {
  const tables = (
    await owner.query("SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY 1")
  ).rows;
  const result = {};
  for (const { tablename } of tables) {
    assert.match(tablename, /^[A-Za-z0-9_]+$/);
    if (!all && ['api_keys', 'audit_logs'].includes(tablename)) continue;
    result[tablename] = (
      await owner.query(
        "SELECT md5(coalesce(string_agg(to_jsonb(t)::text,chr(10) ORDER BY to_jsonb(t)::text),'')) AS digest FROM \"" +
          tablename +
          '" t',
      )
    ).rows[0].digest;
  }
  return result;
}

async function run(env) {
  const ownerURL = new URL(env.BILLING_TEST_DATABASE_URL);
  const db = ownerURL.pathname.slice(1);
  assert.match(db, /^billing_p0_qx[a-f0-9]{12}_test$/);
  const owner = new Client({ connectionString: ownerURL.href });
  await owner.connect();
  const fixtures = await seed(env).catch(async (err) => {
    await owner.end();
    throw err;
  });
  const role = 'qx02_' + randomBytes(8).toString('hex');
  const secret = randomBytes(32).toString('hex');
  const containerURL = new URL(ownerURL);
  containerURL.host = 'Qx-Suite:5432';
  const nest = {
    ...env,
    CI: 'true',
    BILLING_TEST_ALLOWED_HOSTS: 'qx-suite',
    BILLING_TEST_DATABASE_URL: containerURL.href,
  };
  containerURL.username = role;
  containerURL.password = secret;
  let created = false;
  try {
    await admin.query(
      'CREATE ROLE ' +
        role +
        " LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT PASSWORD '" +
        secret +
        "'",
    );
    created = true;
    await admin.query('ALTER ROLE ' + role + ' SET default_transaction_read_only=on');
    await owner.query('REVOKE TEMPORARY ON DATABASE ' + db + ' FROM PUBLIC');
    await owner.query(
      fs.readFileSync(path.join(__dirname, 'access.sql'), 'utf8').replaceAll('ROLE_NAME', role),
    );
    const reader = new Client({
      host: '127.0.0.1',
      port: 55482,
      database: db,
      user: role,
      password: secret,
    });
    await reader.connect();
    try {
      assert.equal(
        (await reader.query('SHOW transaction_read_only')).rows[0].transaction_read_only,
        'on',
      );
      await reader.query('SET default_transaction_read_only=off');
      for (const query of [
        'UPDATE fiscal_documents SET status=status WHERE false',
        'SELECT request_hash FROM fiscal_documents',
        'SELECT * FROM fiscal_signing_certificates',
      ]) {
        await assert.rejects(reader.query(query), { code: '42501' });
      }
    } finally {
      await reader.end();
    }
    console.log('read-only defaults, no DML and private fields denied');
    const outage = async (kind, fn) => {
      await admin.query('ALTER DATABASE ' + db + ' ALLOW_CONNECTIONS false');
      try {
        await admin.query(
          'SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname=$1 AND usename=$2 AND pid<>$3',
          [db, kind === 'nest' ? ownerURL.username : role, owner.processID],
        );
        await fn();
      } finally {
        await admin.query('ALTER DATABASE ' + db + ' ALLOW_CONNECTIONS true');
      }
    };
    const results = { nest: [], rust: [] };
    let reference;
    for (const kind of ['nest', 'rust', 'rust', 'nest']) {
      const before = await snapshot(owner, kind === 'rust');
      await withServer(kind, kind === 'nest' ? nest : containerURL.href, async (ctx) => {
        const round = await benchmark(ctx, fixtures);
        if (!results[kind].length) {
          const observed = await contract(ctx, fixtures, kind, reference, outage);
          if (kind === 'nest') reference = observed;
        }
        results[kind].push(round);
      });
      assert.deepEqual(await snapshot(owner, kind === 'rust'), before);
      console.log(kind, 'unchanged tables', Object.keys(before).length);
    }
    await transport(owner, nest);
    compare(results);
  } finally {
    try {
      if (created) {
        const cleanup = new Client({
          host: '127.0.0.1',
          port: 55482,
          database: db,
          user: 'qx_admin',
          password,
        });
        await cleanup.connect();
        try {
          await cleanup.query('DROP OWNED BY ' + role);
        } finally {
          await cleanup.end();
        }
        await admin.query('DROP ROLE ' + role);
      }
    } finally {
      await owner.end();
    }
  }
}

(async () => {
  await admin.connect();
  try {
    await disposable(run);
  } finally {
    await admin.end();
  }
})().catch((e) => {
  console.error(
    'Pilot failed',
    e.name,
    e.code || '',
    e.stack
      .split('\n')
      .filter((x) => x.includes('lab') && x.trim().startsWith('at '))
      .slice(-5),
  );
  process.exitCode = 1;
});
