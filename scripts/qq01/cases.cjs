'use strict';
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const { performance } = require('node:perf_hooks');
const { boot, fromRoot } = require('./reference.cjs');
const { disposable } = require('./database.cjs');
const { availableParallelism } = require('node:os');
const request = fromRoot('supertest');
const policy = require('./fixtures.json');

async function load(app, key, invoice) {
  const url = (await app.getUrl()) + '/api/v1/fiscal-documents/' + invoice.id;
  async function once() {
    const start = performance.now();
    const response = await fetch(url, {
      headers: { 'X-API-Key': key.secret },
      redirect: 'error',
      signal: AbortSignal.timeout(30000),
    });
    assert.equal(response.status, 200);
    const data = await response.json();
    assert.equal(data.id, invoice.id);
    assert.equal(data.clave, invoice.clave);
    assert.equal(data.totals.totalAmount, invoice.totals.totalAmount);
    assert.equal(data.requestHash, undefined);
    assert.equal(data.securityCode, undefined);
    return performance.now() - start;
  }
  const { warmup, requests, concurrency, repetitions } = policy.benchmark;
  for (let i = 0; i < warmup; i++) await once();
  const rounds = [];
  for (let pass = 0; pass < repetitions; pass++) {
    const times = [],
      start = performance.now(),
      cpu = process.cpuUsage();
    let peak = process.memoryUsage().rss;
    await Promise.all(
      Array.from({ length: concurrency }, async () => {
        for (let i = 0; i < requests / concurrency; i++) {
          times.push(await once());
          peak = Math.max(peak, process.memoryUsage().rss);
        }
      }),
    );
    const wallMs = performance.now() - start,
      used = process.cpuUsage(cpu);
    times.sort((a, b) => a - b);
    assert.equal(times.length, requests);
    const pct = (q) => Math.round(times[Math.ceil(times.length * q) - 1] * 100) / 100;
    rounds.push({
      pass: pass + 1,
      requests,
      concurrency,
      errors: 0,
      p50ms: pct(0.5),
      p95ms: pct(0.95),
      wallMs: Math.round(wallMs),
      cpuMs: Math.round((used.user + used.system) / 1000),
      rssMiB: Math.round(peak / 1048576),
    });
  }
  console.log(
    JSON.stringify({ node: process.version, parallelism: availableParallelism(), warmup, rounds }),
  );
}

async function run(env) {
  const start = performance.now();
  const { app, prisma } = await boot(true, env);
  try {
    await app.listen(0, '127.0.0.1');
    console.log({ bootMs: Math.round(performance.now() - start) });
    const h = fromRoot('./test/helpers/fiscal-e2e-helpers');
    const context = { prisma, app, ownedTenantIds: new Set() };
    const fixture = await h.createFiscalTenantFixture(context);
    const { tenantId, companyId } = fixture;
    await h.createEnabledHaciendaConnection(prisma, tenantId, companyId);
    await h.configureValidCompanyFiscalProfile(context, fixture);
    await h.configureDefaultFiscalSetup(context, fixture, 'INVOICE');
    const key = await h.createFiscalApiKey(prisma, tenantId, [
      'invoices:read',
      'invoices:write',
      'credit-notes:write',
      'debit-notes:write',
      'credit-notes:read',
      'debit-notes:read',
    ]);
    await h.authorizeApiKeyForCompany(prisma, key.id, companyId);
    const path = '/api/v1/companies/' + companyId + '/fiscal-documents/SANDBOX';
    const post = (url, body, id = randomUUID()) =>
      request(app.getHttpServer())
        .post(url)
        .set('X-API-Key', key.secret)
        .set('Idempotency-Key', id)
        .send(body);
    const payload = h.fiscalInvoicePayload(companyId);
    payload.lines[0].cabysCode = '8313100000100';
    const { companyId: omit, environment, ...scoped } = payload;
    const id = randomUUID();
    const taxable = (await post(path + '/invoices', scoped, id).expect(201)).body;
    assert.equal(taxable.status, 'READY_FOR_XML');
    assert.equal(taxable.totals.totalAmount, policy.taxable.total);
    const retry = (await post(path + '/invoices', scoped, id).expect(201)).body;
    assert.equal(retry.id, taxable.id);
    assert.equal(retry.clave, taxable.clave);
    const exempt = structuredClone(payload);
    Object.assign(exempt.lines[0], policy.exempt.tax);
    const conflict = (
      await post(path + '/invoices', { ...scoped, lines: exempt.lines }, id).expect(409)
    ).body;
    assert.equal(conflict.error.code, 'IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST');
    const zero = (await post('/api/v1/invoices', exempt).expect(201)).body;
    assert.equal(zero.status, 'READY_FOR_XML');
    assert.equal(zero.totals.totalAmount, policy.exempt.total);
    assert.equal(await prisma.fiscalDocument.count(), 2);
    console.log({
      FE: taxable.totals.totalAmount,
      FEexempt: zero.totals.totalAmount,
      repeated: 'same',
      conflict: conflict.error.code,
    });
    const get = '/api/v1/fiscal-documents/' + taxable.id;
    await request(app.getHttpServer()).get(get).expect(401);
    const unassigned = await h.createFiscalApiKey(prisma, tenantId, ['invoices:read']);
    await request(app.getHttpServer()).get(get).set('X-API-Key', unassigned.secret).expect(403);
    await request(app.getHttpServer())
      .get('/api/v1/fiscal-documents/' + randomUUID())
      .set('X-API-Key', key.secret)
      .expect(404);
    const before = await prisma.fiscalSequence.findMany();
    await load(app, key, taxable);
    assert.deepEqual(await prisma.fiscalSequence.findMany(), before);
    assert.equal(await prisma.fiscalDocument.count(), 2);
    assert.equal(await prisma.fiscalSubmission.count(), 0);
    assert.equal(await prisma.fiscalXmlArtifact.count(), 0);
    console.log(
      '401 missing, 403 unassigned, 404 unknown. No XML or submission before preparation.',
    );
    const lines = [...scoped.lines, { ...exempt.lines[0], lineNumber: 2 }];
    const mixed = (await post(path + '/invoices', { ...scoped, lines }).expect(201)).body;
    assert.equal(mixed.status, 'READY_FOR_XML');
    assert.equal(mixed.totals.totalAmount, policy.mixed.total);
    assert.equal(await prisma.fiscalXmlArtifact.count(), 0);
    console.log({ mixed: mixed.totals.totalAmount });
    // Inject an accepted source record and synthetic artifact metadata for the
    // lab only. This fixture does not claim a real signature or acceptance.
    await prisma.fiscalDocument.update({ where: { id: taxable.id }, data: { status: 'ACCEPTED' } });
    await prisma.fiscalXmlArtifact.create({
      data: {
        tenantId,
        companyId,
        id: randomUUID(),
        environment: 'SANDBOX',
        fiscalDocumentId: taxable.id,
        documentType: 'INVOICE',
        schemaVersion: '4.4',
        xmlProfileVersion: 'fixture',
        xsdValidationStatus: 'VALID',
        signatureVerifiedAt: new Date(),
        signedXmlStorageKey: 'synthetic-only',
      },
    });
    const original = {
      sourceDocumentId: taxable.id,
      referenceCode: '01',
      reason: 'Prueba de contrato',
    };
    const lab = path.replace('/api/v1/', '/api/v1/lab/');
    const partial = (
      await post(lab + '/credit-notes', { ...original, lines: scoped.lines }).expect(400)
    ).body;
    assert.equal(partial.error.code, 'CREDIT_NOTE_LINES_NOT_ALLOWED');
    const credit = (await post(lab + '/credit-notes', original).expect(201)).body;
    assert.equal(credit.status, 'READY_FOR_XML');
    assert.equal(credit.sourceFiscalDocumentId, taxable.id);
    assert.equal(credit.totals.totalAmount, taxable.totals.totalAmount);
    const debit = await post(lab + '/debit-notes', { ...original, lines: scoped.lines });
    assert.equal(debit.status, 400);
    assert.equal(debit.body.error.code, 'SANDBOX_ISSUANCE_POINT_INVALID');
    console.log({ NC: credit.status, NCpartial: partial.error.code, ND: debit.body.error.code });
    const { RetryClassifier } = fromRoot(
      './src/modules/fiscal-documents/domain/submission/retry-classifier',
    );
    const classifier = new RetryClassifier();
    for (const { input, next, action } of policy.provider) {
      const decision = classifier.classify(input);
      assert.equal(decision.action, action);
      assert.equal(decision.nextStatus, next);
      assert.equal(decision.shouldRetry, false);
      console.log({ provider: input.failureKind, action, next });
    }
    for (const { decision } of policy.messages) {
      await post(path + '/receiver-messages', { decision }).expect(404);
    }
    assert.equal(await prisma.fiscalSubmission.count(), 0);
    assert.equal(await prisma.fiscalDocument.count(), 4);
    assert.equal(await prisma.fiscalXmlArtifact.count(), 1);
    console.log('MR 05/06/07 absent, zero submissions.');
  } finally {
    await app.close();
  }
}
disposable(run).catch((e) => {
  // Avoid printing any request, credential or URL carried by a library error.
  console.error(
    e.name,
    e.code || '',
    e.message.replace(/postgres(ql)?:\/\/\S+|bk_test_\S+/gi, '[redacted]').slice(0, 350),
    e.stack
      .split('\n')
      .filter((s) => s.includes('qq01'))
      .slice(-4),
  );
  process.exitCode = 1;
});
