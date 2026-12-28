'use strict';
// Local control plane only, without public ports or Node workers.
const assert = require('node:assert/strict');
const path = require('node:path');
const { randomUUID, createHash } = require('node:crypto');
const { execFileSync } = require('node:child_process');
const { setTimeout: sleep } = require('node:timers/promises');
const { fromRoot } = require('../../scripts/qq01/reference.cjs');
const container = 'qx09-' + randomUUID(),
  proxy = container + '-nginx',
  nest = container + '-nest';
const queue = 'fiscal-documents.submit-to-hacienda';
const read = (f) => require('node:fs').readFileSync(path.join(__dirname, f), 'utf8');
const mount = (f, to) => ['-v', path.resolve(__dirname, f) + ':' + to + ':ro'];
const start = (name, ...args) => [
  'run',
  '-d',
  '--name',
  name,
  '--network',
  'container:' + container,
  ...args,
];
const command = (args, options = {}) =>
  execFileSync('docker', args, {
    encoding: 'utf8',
    timeout: 30000,
    stdio: 'pipe',
    ...options,
  }).trim();
const docker = (...args) => command(args);

async function route(mode) {
  const port = mode === 'rust' ? 3000 : 3002;
  const marker = 'location = /qx-state { return 200 "' + mode + '"; }';
  let config = read('../delivery.conf').replaceAll('billing-api:3000', '127.0.0.1:' + port);
  if (mode !== 'rust') {
    const allow =
      mode === 'pause'
        ? ''
        : `
      location ~ ^/(health/ready|api/v1/(invoices|fiscal-documents/[0-9A-Fa-f-]+|companies/[0-9A-Fa-f-]+/fiscal-documents/SANDBOX/invoices(/[0-9A-Fa-f-]+/(submit|submission|artifacts(/[0-9A-Fa-f-]+/download)?))?))$ {
        if ($request_method !~ ^(GET|POST)$) { return 405; }
        proxy_pass http://127.0.0.1:3002;
      }`;
    config =
      config.slice(0, config.indexOf('# One synchronous')) +
      allow +
      '\nlocation / { return 503; }\n}}';
  }
  const input = config.replace('listen 8080;', 'listen 8080; ' + marker);
  command(
    [
      'exec',
      '-i',
      proxy,
      'sh',
      '-ec',
      'cat >/tmp/next && nginx -t -c /tmp/next && mv /tmp/next /tmp/cut.conf && nginx -s reload -c /tmp/cut.conf',
    ],
    { input },
  );
  const live = docker('exec', proxy, 'nginx', '-T', '-c', '/tmp/cut.conf');
  for (const directive of [
    marker,
    'proxy_next_upstream off;',
    'proxy_cache off;',
    'client_max_body_size 3m;',
  ])
    assert(live.includes(directive));
  const targets = new Set(Array.from(live.matchAll(/proxy_pass (\S+);/g), (m) => m[1]));
  assert.deepEqual([...targets], mode === 'pause' ? [] : ['http://127.0.0.1:' + port]);
  for (let i = 0; i < 40; i++) {
    try {
      const active = docker(
        'exec',
        proxy,
        'sh',
        '-ec',
        'wget -qO- http://127.0.0.1:8080/qx-state; ! ps | grep -q "[w]orker process is shutting down"',
      );
      if (active === mode) {
        console.log('09 nginx -t/-T', mode, createHash('sha256').update(live).digest('hex'));
        return;
      }
    } catch {}
    await sleep(100);
  }
  throw Error('Nginx did not drain');
}

async function transfer(lab, db, { sid, actor, policy }) {
  const boss = new (fromRoot('pg-boss'))({
    connectionString: lab.BILLING_TEST_DATABASE_URL,
    schema: 'pgboss',
  });
  const txn = { db: { executeSql: (q, v) => db.query(q, v) } };
  await boss.start();
  try {
    assert.equal(await boss.getQueueSize(queue), 1);
    await db.query('BEGIN');
    try {
      await db.query("SET LOCAL application_name='qx09_transfer'");
      const jobs = await boss.fetch(queue, {
        ...txn,
        ignoreStartAfter: true,
        includeMetadata: true,
        batchSize: 2,
      });
      assert.equal(jobs.length, 1);
      const [job] = jobs;
      assert.equal(job.data.submissionId, sid);
      assert.equal(job.retryCount, 0);
      assert.equal(
        (await db.query(read('adopt.sql'), [job.id, sid, actor, job.startAfter, policy])).rowCount,
        1,
      );
      assert.equal(
        (
          await db.query(
            `SELECT FROM fiscal_jobs j JOIN fiscal_submissions s ON s.id=j.submission_id
        WHERE j.submission_id=$1 AND legacy_job=$2 AND j.policy=$3 AND j.run_at >= $4
        AND j.created_at=s.created_at AT TIME ZONE 'UTC' AND j.run_at>=coalesce(s.next_attempt_at AT TIME ZONE 'UTC',j.run_at)
        AND j.post_count=s.attempt_count AND j.query_count=s.reconciliation_attempt_count AND j.continuation='VALIDATE'
        AND NOT j.uncertain AND j.owner_id IS NULL AND j.actor_id=$5`,
            [sid, job.id, policy, job.startAfter, actor],
          )
        ).rowCount,
        1,
      );
      assert.equal((await boss.complete(queue, job.id, { transferred: true }, txn)).affected, 1);
      await db.query('COMMIT');
    } catch (err) {
      await db.query('ROLLBACK');
      throw err;
    }
    assert.equal(await boss.getQueueSize(queue), 0);
    console.log('09 pg-boss 1 -> 0, Rust 0 -> 1, identity, dates, policy and attempts matched');
  } finally {
    await boss.stop();
  }
}

async function exercise(lab, run, values) {
  const db = new (fromRoot('pg').Client)({ connectionString: lab.BILLING_TEST_DATABASE_URL });
  await db.connect();
  let failure, server, nginx, verified;
  const stopNest = () => {
    docker('stop', '-t', '12', nest);
    docker('rm', nest);
    server = false;
    assert.equal(docker('ps', '-aq', '--filter', 'name=^/' + nest + '$'), '');
  };
  try {
    assert.equal(
      (
        await db.query(
          "SELECT FROM billing_test_safety.marker WHERE database_name=current_database() AND role_name=current_user AND expires_at>now() AND run_token_hash=encode(sha256(convert_to($1,'UTF8')),'hex')",
          [lab.BILLING_TEST_RUN_TOKEN],
        )
      ).rowCount,
      1,
    );
    await db.query('LISTEN qx_action');
    verified = true;
    db.on('notification', async ({ payload }) => {
      const msg = JSON.parse(payload);
      try {
        switch (msg.action) {
          case 'pause':
            if (!nginx) {
              command(
                start(
                  proxy,
                  ...mount('..', '/src'),
                  'nginx:stable-alpine',
                  'sh',
                  '-ec',
                  "echo 'events {} http { server { listen 8080; return 503; } }' >/tmp/cut.conf && exec nginx -c /tmp/cut.conf -g 'daemon off;'",
                ),
              );
              nginx = true;
            }
            await route('pause');
            break;
          case 'nest': {
            assert(!server);
            const url = new URL(lab.BILLING_TEST_DATABASE_URL);
            url.host = 'Qx-Suite:5432';
            const connection = 'hacienda-conn/aaaaaaaa-0000-4000-a000-000000000001/SANDBOX';
            assert(values[connection]);
            const SETTINGS = JSON.stringify({
              ...lab,
              [connection]: values[connection],
              CI: 'true',
              BILLING_TEST_ALLOWED_HOSTS: 'qx-suite',
              BILLING_TEST_DATABASE_URL: url.href,
            });
            command(
              start(
                nest,
                '--read-only',
                '--tmpfs',
                '/tmp',
                '--user',
                '0:0',
                '--cap-drop',
                'ALL',
                '--security-opt',
                'no-new-privileges',
                '--volumes-from',
                container + ':ro',
                ...mount('.', '/app/lab'),
                ...mount('../../scripts/qq01/reference.cjs', '/app/scripts/qq01/reference.cjs'),
                ...mount('state.md', '/.qubix/state.md'),
                ...mount('../../../graphify-out/manifest.json', '/graphify-out/manifest.json'),
                '-e',
                'SETTINGS',
                'qx-billing-node:02',
                'node',
                'lab/transition-nest.cjs',
              ),
              { env: { ...process.env, SETTINGS } },
            );
            server = true;
            let ready = false;
            for (let i = 0; i < 150; i++) {
              assert.equal(docker('inspect', '-f', '{{.State.Running}}', nest), 'true');
              try {
                const body = JSON.parse(
                  docker(
                    'exec',
                    proxy,
                    'wget',
                    '-T',
                    '2',
                    '-qO-',
                    'http://127.0.0.1:3002/health/ready',
                  ),
                );
                if (body.details.database.status === 'up') {
                  ready = true;
                  break;
                }
              } catch {}
              await sleep(150);
            }
            assert(ready);
            await route('nest');
            break;
          }
          case 'retire':
            assert(server);
            stopNest();
            if (msg.sid) await transfer(lab, db, msg);
            else {
              const boss = new (fromRoot('pg-boss'))({
                connectionString: lab.BILLING_TEST_DATABASE_URL,
                schema: 'pgboss',
              });
              await boss.start();
              try {
                assert.equal(await boss.getQueueSize(queue), 0);
                console.log('09 terminal replay, zero pg-boss jobs');
                if (process.argv[3] === 'slow-resume') {
                  // Only after the second Nest shutdown. Model slow local commits
                  // outside the provider exchange without changing any job.
                  await db.query(`
                    CREATE FUNCTION qx09_slow_commit() RETURNS trigger LANGUAGE plpgsql AS $$
                    BEGIN
                      PERFORM pg_sleep(2);
                      RETURN NEW;
                    END $$;
                    CREATE TRIGGER qx09_slow_commit AFTER UPDATE ON fiscal_attempts
                    FOR EACH ROW WHEN (OLD.finished_at IS NULL AND NEW.finished_at IS NOT NULL)
                    EXECUTE FUNCTION qx09_slow_commit()`);
                }
              } finally {
                await boss.stop();
              }
            }
            break;
          case 'rust': {
            assert(!server);
            assert.equal(docker('ps', '-aq', '--filter', 'name=^/' + nest + '$'), '');
            const processes = docker('exec', container, 'sh', '-ec', 'cat /proc/[0-9]*/comm');
            assert(!/node|prisma/i.test(processes));
            assert(processes.includes('billing-read'));
            await route('rust');
            break;
          }
          default:
            throw Error('Unknown transition');
        }
        await db.query("NOTIFY qx_result,'ok'");
      } catch (err) {
        failure = err;
        if (server)
          console.error(
            '09 boot',
            docker('logs', nest)
              .split('\n')
              .filter((s) => /^reference (initialized|ready)$/.test(s)),
          );
        console.error(
          '09 control',
          msg.action,
          err.name,
          err.code || '',
          err.stack?.split('\n').filter((line) => line.includes('transition.cjs')),
        );
        await db.query("NOTIFY qx_result,'failed'");
      }
    });
    const result = await run();
    if (failure) result.status = 1;
    return result;
  } finally {
    if (server) stopNest();
    if (nginx) {
      const logs = docker('logs', proxy);
      docker('rm', '-f', proxy);
      assert(!/bk_(test|live)_|postgresql:|argon2id|private-marker-|<xml/i.test(logs));
    }
    try {
      // If the Rust test aborts first Docker destroys the shared network
      // namespace before clients close. Only our disposable role in this
      // guarded database can have orphaned sessions, never stop other runs.
      if (verified)
        await db.query(`SELECT pg_terminate_backend(pid,3000)
        FROM pg_stat_activity WHERE datname=current_database() AND usename=current_user
        AND pid<>pg_backend_pid() AND state='idle'`);
    } finally {
      await db.end();
    }
  }
}
module.exports = { exercise, container };
