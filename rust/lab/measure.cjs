'use strict';
const assert = require('node:assert/strict');
const { metrics } = require('./docker.cjs');
// Frozen read-pilot budget from rf01-stag-r2. No reference service required.
const policy = Object.freeze({
  warmup: 4, requests: 20, concurrency: 2, repetitions: 2,
  maxErrors: 0, maxP95Ratio: 1.2, maxRssRatio: 1.25, maxCpuRatio: 1.25,
});
const round = (n) => Math.round(n * 100) / 100;
const median = (xs) => {
  xs.sort((a, b) => a - b);
  return round((xs[xs.length / 2] + xs[xs.length / 2 - 1]) / 2);
};
async function benchmark({ api, endpoint, bootMs }, { invoice, keys }) {
  const { warmup, requests, concurrency, repetitions } = policy;
  const usage = metrics(api);
  const url = endpoint + '/api/v1/fiscal-documents/' + invoice.id;
  const rounds = [];
  async function once() {
    const start = performance.now();
    const response = await fetch(url, {
      headers: { 'X-API-Key': keys.active },
      redirect: 'error',
      signal: AbortSignal.timeout(30000),
    });
    if (response.status !== 200)
      console.error('Unexpected status', response.status, (await response.json()).error?.code);
    assert.equal(response.status, 200);
    const data = await response.json();
    assert.equal(data.id, invoice.id);
    assert.equal(data.clave, invoice.clave);
    assert.equal(data.totals.totalAmount, invoice.totals.totalAmount);
    assert.equal(data.securityCode, undefined);
    assert.equal(data.requestHash, undefined);
    return performance.now() - start;
  }
  try {
    for (let i = 0; i < warmup; i++) await once();
    for (let pass = 0; pass < repetitions; pass++) {
      const times = [];
      const first = await usage.sample();
      let peak = first.rssMiB;
      const cpu = process.cpuUsage();
      const start = performance.now();
      const samples = [];
      await Promise.all(
        Array.from({ length: concurrency }, async () => {
          for (let i = 0; i < requests / concurrency; i++) {
            times.push(await once());
            samples.push(usage.sample());
          }
        }),
      );
      const wallMs = round(performance.now() - start);
      const client = process.cpuUsage(cpu);
      const last = await usage.sample();
      for (const value of await Promise.all(samples)) peak = Math.max(peak, value.rssMiB);
      times.sort((a, b) => a - b);
      assert.equal(times.length, requests);
      const pct = (q) => round(times[Math.ceil(times.length * q) - 1]);
      const item = {
        pass: pass + 1,
        requests,
        concurrency,
        errors: 0,
        p50ms: pct(0.5),
        p95ms: pct(0.95),
        wallMs,
        cpuMs: round(last.cpuMs - first.cpuMs),
        rssMiB: round(peak),
        clientCpuMs: round((client.user + client.system) / 1000),
      };
      console.log(JSON.stringify(item));
      rounds.push(item);
    }
  } finally {
    usage.close();
  }
  return { bootMs, rounds };
}

function compare(results) {
  const summary = {};
  for (const [kind, series] of Object.entries(results)) {
    const rounds = series.flatMap((x) => x.rounds);
    assert.equal(rounds.length, 4);
    assert.equal(
      rounds.reduce((n, x) => n + x.errors, 0),
      policy.maxErrors,
    );
    summary[kind] = { bootMs: median(series.map((x) => x.bootMs)) };
    for (const field of ['p50ms', 'p95ms', 'cpuMs', 'rssMiB', 'wallMs', 'clientCpuMs']) {
      summary[kind][field] = median(rounds.map((x) => x[field]));
    }
  }
  console.log('Medians', summary);
  const limits = {
    p95ms: policy.maxP95Ratio,
    rssMiB: policy.maxRssRatio,
    cpuMs: policy.maxCpuRatio,
  };
  const accepted = Object.entries(limits).every(
    ([name, limit]) => summary.rust[name] <= summary.reference[name] * limit,
  );
  console.log(accepted ? 'CONTINUE' : 'STOP', limits);
  assert(accepted, 'Budget exceeded');
}
module.exports = { benchmark, compare };
