'use strict';
// Provision a private database inside Qx-Suite. The application never receives
// the bootstrap URL. Only objects successfully created by this invocation
// are eligible for cleanup, without forced disconnects or shared-table resets.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { root, fromRoot } = require('./reference.cjs');
const { Client } = fromRoot('pg');
const random = (size) => crypto.randomBytes(size).toString('hex');

async function disposable(run) {
  const adminUrl = new URL(process.env.DATABASE_URL);
  assert.equal(adminUrl.protocol, 'postgresql:');
  assert.equal(adminUrl.host, '127.0.0.1:55482');
  assert.equal(adminUrl.pathname, '/qx_billing_lab');
  assert.equal(adminUrl.username, 'qx_lab');
  assert(!adminUrl.search || adminUrl.search === '?schema=public');
  const config = {
    host: adminUrl.hostname,
    port: Number(adminUrl.port),
    connectionTimeoutMillis: 8000,
  };
  assert(process.env.QX_ADMIN_PASSWORD, 'Qx-Suite administrator not configured');
  const admin = new Client({
    ...config,
    database: 'postgres',
    user: 'qx_admin',
    password: process.env.QX_ADMIN_PASSWORD,
  });
  delete process.env.DATABASE_URL;
  delete process.env.QX_ADMIN_PASSWORD;
  const id = 'qx' + random(6),
    token = random(32),
    password = random(32);
  const db = 'billing_p0_' + id + '_test',
    role = 'billing_p0_' + id + '_role';
  const marker = crypto.createHash('sha256').update(token).digest('hex');
  let createdRole = false,
    createdDb = false,
    ownerOid;
  await admin.connect();
  try {
    await admin.query(
      'CREATE ROLE ' +
        role +
        " LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD '" +
        password +
        "'",
    );
    createdRole = true;
    ownerOid = (await admin.query('SELECT oid FROM pg_roles WHERE rolname=$1', [role])).rows[0].oid;
    await admin.query('CREATE DATABASE ' + db + ' OWNER ' + role);
    createdDb = true;
    const client = new Client({ ...config, database: db, user: role, password });
    await client.connect();
    try {
      const directory = path.join(root, 'prisma/migrations');
      const migrations = fs
        .readdirSync(directory)
        .filter((x) => /^\d+_/.test(x))
        .sort();
      assert.equal(migrations.length, 34);
      for (const dir of migrations) {
        await client.query(
          fs
            .readFileSync(path.join(directory, dir, 'migration.sql'), 'utf8')
            .replace(/^\uFEFF/, ''),
        );
      }
      await client.query(
        'CREATE SCHEMA billing_test_safety; ' +
          'CREATE TABLE billing_test_safety.marker (marker_id smallint PRIMARY KEY CHECK (marker_id=1), ' +
          'run_id text NOT NULL, run_token_hash char(64) NOT NULL, database_name text NOT NULL, ' +
          'role_name text NOT NULL, created_at timestamptz NOT NULL, expires_at timestamptz NOT NULL); ' +
          'CREATE TABLE billing_test_safety.tenant_ownership (tenant_id uuid PRIMARY KEY, run_id text NOT NULL, ' +
          'run_token_hash char(64) NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL)',
      );
      await client.query(
        "INSERT INTO billing_test_safety.marker VALUES (1,$1,$2,$3,$4,now(),now()+interval '2 hours')",
        [id, marker, db, role],
      );
      console.log({
        postgres: (await client.query('SHOW server_version')).rows[0].server_version,
        migrations: migrations.length,
      });
    } finally {
      await client.end();
    }
    await run({
      BILLING_TEST_DATABASE_URL:
        'postgresql://' + role + ':' + password + '@' + config.host + ':' + config.port + '/' + db,
      BILLING_TEST_DATABASE_ROLE: role,
      BILLING_TEST_RUN_ID: id,
      BILLING_TEST_RUN_TOKEN: token,
      RUN_DB_TESTS: '1',
    });
  } finally {
    try {
      if (createdRole) {
        const owner = (await admin.query('SELECT oid FROM pg_roles WHERE rolname=$1', [role]))
          .rows[0];
        assert.equal(owner.oid, ownerOid);
        if (createdDb) {
          const catalog = (
            await admin.query('SELECT datdba FROM pg_database WHERE datname=$1', [db])
          ).rows[0];
          assert.equal(catalog.datdba, ownerOid);
          await admin.query('DROP DATABASE ' + db);
        }
        await admin.query('DROP ROLE ' + role);
      }
      console.log('Temporary database and role released.');
    } finally {
      await admin.end();
    }
  }
}
module.exports = { disposable };
