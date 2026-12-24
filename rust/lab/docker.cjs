'use strict';
const assert = require('node:assert/strict');
const { execFileSync, spawn } = require('node:child_process');
const { once } = require('node:events');
const path = require('node:path');
const { createInterface } = require('node:readline');
const { setTimeout: sleep } = require('node:timers/promises');
const { randomBytes } = require('node:crypto');

const docker = (...args) =>
  execFileSync('docker', args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    encoding: 'utf8',
    timeout: 120000,
  }).trim();
const file = (name, at) => ['-v', path.resolve(__dirname, name) + ':' + at + ':ro'];
const nginx = ['nginx:stable-alpine', '-c', '/etc/nginx/nginx.conf'];
const limits = [
  '--read-only',
  '--tmpfs',
  '/tmp:rw,nosuid,size=32m',
  '--cap-drop',
  'ALL',
  '--security-opt',
  'no-new-privileges',
];
const runId = () => 'qx02-' + randomBytes(6).toString('hex');

function metrics(container) {
  // Linux procfs accounts for all threads in the API process. Sample via
  // one persistent shell, excluding docker exec, the client and PostgreSQL.
  const sampler = spawn('docker', [
    'exec',
    '-i',
    container,
    'sh',
    '-c',
    'while read line; do read pid name state ppid pgrp session tty tpgid flags min cmin maj cmaj user sys a b c d e f g h rss rest </proc/1/stat; echo "$user $sys $rss"; done',
  ]);
  const lines = createInterface({ input: sampler.stdout })[Symbol.asyncIterator]();
  const tick = +docker('exec', container, 'getconf', 'CLK_TCK');
  const page = +docker('exec', container, 'getconf', 'PAGESIZE');
  return {
    async sample() {
      sampler.stdin.write('sample\n');
      const line = await lines.next();
      assert(!line.done);
      const [user, sys, rss] = line.value.split(' ').map(Number);
      assert(user + sys > 0 && rss > 0);
      return { cpuMs: (1000 * (user + sys)) / tick, rssMiB: (rss * page) / 1048576 };
    },
    close() {
      sampler.stdin.end();
    },
  };
}

function checkLogs(container) {
  const logs = docker('logs', container);
  const rows = logs.split('\n');
  assert(
    rows.every((x) => /^[a-f0-9]{32} [A-Z]+ \d{3} [0-9.]+ (?:-|[0-9.]+)$/.test(x)),
    'Unexpected access log',
  );
  console.log('sanitized log', rows.length, rows.at(-1));
}

function isReady(status, body) {
  return status === 200 && body.status === 'ok' && body.details?.database?.status === 'up';
}

async function withServer(kind, settings, run) {
  const network = runId();
  const transport = kind === 'transport';
  const config = transport ? 'transport.conf' : '../nginx.conf';
  const apiArgs =
    kind === 'rust'
      ? [
          '--user',
          '1000:1000',
          '-v',
          'qx-billing-target:/target:ro',
          '-e',
          'DATABASE_URL',
          'rust:1-bookworm',
          'sh',
          '-ec',
          'while [ ! -f /tmp/go ]; do sleep .01; done; exec /target/release/billing-read',
        ]
      : [
          ...file('.', '/app/lab'),
          ...file('../../scripts/qq01/reference.cjs', '/app/scripts/qq01/reference.cjs'),
          ...file('state.md', '/.qubix/state.md'),
          ...file('../../../graphify-out/manifest.json', '/graphify-out/manifest.json'),
          '-e',
          'SETTINGS',
          'qx-billing-node:02',
          'sh',
          '-ec',
          'while [ ! -f /tmp/go ]; do sleep .01; done; ' +
            (transport
              ? 'node lab/transport.cjs || { test "$?" -eq 42 && exec node lab/transport.cjs; }'
              : 'exec node lab/nest.cjs'),
        ];
  const env = { ...process.env };
  // Only ephemeral, least-privilege or disposable reference credentials.
  if (kind === 'rust') env.DATABASE_URL = settings;
  else env.SETTINGS = JSON.stringify(settings);
  let api, proxy;
  docker('network', 'create', network);
  try {
    api = execFileSync(
      'docker',
      [
        'run',
        '-d',
        ...limits,
        '--cpus',
        '2',
        '--memory',
        '1g',
        '--network',
        'qubix-billing_default',
        ...apiArgs,
      ],
      { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] },
    ).trim();
    docker('network', 'connect', network, api);
    const address = docker(
      'inspect',
      '-f',
      '{{(index .NetworkSettings.Networks "' + network + '").IPAddress}}',
      api,
    );
    assert.match(address, /^\d+\.\d+\.\d+\.\d+$/);
    const reservation = require('node:net').createServer().listen(0, '127.0.0.1');
    await once(reservation, 'listening');
    const port = reservation.address().port;
    reservation.close();
    await once(reservation, 'close');
    proxy = docker(
      'run',
      '-d',
      ...limits,
      '--user',
      '101:101',
      '--tmpfs',
      '/var/cache/nginx:uid=101,gid=101',
      '--network',
      network,
      '--add-host',
      'billing-api:' + address,
      '-p',
      '127.0.0.1:' + port + ':8080',
      ...file(config, '/etc/nginx/nginx.conf'),
      ...file('../proxy.inc', '/etc/qq02/proxy.inc'),
      '--entrypoint',
      'nginx',
      ...nginx,
      '-g',
      'daemon off;',
    );
    const endpoint = 'http://127.0.0.1:' + port;
    docker('exec', proxy, 'nginx', '-t');
    const effective = docker('exec', proxy, 'nginx', '-T');
    for (const key of [
      'proxy_next_upstream off;',
      'client_max_body_size 3m;',
      'proxy_cache off;',
      'proxy_read_timeout 5s;',
    ])
      assert(effective.includes(key));
    console.log(
      kind,
      'nginx -t/-T OK',
      require('node:crypto').createHash('sha256').update(effective).digest('hex'),
    );
    const start = performance.now();
    docker('exec', api, 'touch', '/tmp/go');
    for (;;) {
      const response = await fetch(endpoint + (transport ? '/synthetic' : '/health/ready'), {
        method: transport ? 'POST' : 'GET',
        signal: AbortSignal.timeout(6000),
        redirect: 'error',
      });
      const text = await response.text();
      if (
        transport
          ? response.status === 400
          : response.status === 200 && isReady(response.status, JSON.parse(text))
      )
        break;
      if (performance.now() - start > 30000) throw new Error('API boot timed out');
      await sleep(75);
    }
    const bootMs = Math.round(performance.now() - start);
    console.log(kind, { bootMs });
    await run({
      api,
      endpoint,
      bootMs,
      reload: () => docker('exec', proxy, 'nginx', '-s', 'reload'),
      stopProxy: () => docker('stop', proxy),
    });
    checkLogs(proxy);
    const logs = docker('logs', api);
    assert(!/bk_(test|live)_|postgresql:|<xml|argon2id|pilot-private/i.test(logs));
  } catch (err) {
    if (api)
      console.error(
        kind,
        'state',
        docker('inspect', '-f', '{{.State.Status}} {{.State.ExitCode}}', api),
      );
    if (proxy)
      console.error(
        'proxy state',
        docker('inspect', '-f', '{{.State.Status}} {{.State.ExitCode}}', proxy),
      );
    if (err.stderr)
      console.error(
        'diagnostic',
        String(err.stderr)
          .split('\n')
          .filter((s) => s.includes('nginx:'))
          .slice(-2),
      );
    throw err;
  } finally {
    if (proxy) docker('rm', '-f', proxy);
    if (api) docker('rm', '-f', api);
    docker('network', 'rm', network);
  }
}
module.exports = { withServer, metrics, isReady };
