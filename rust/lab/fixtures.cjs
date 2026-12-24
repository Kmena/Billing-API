'use strict';
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const { boot, fromRoot } = require('../../scripts/qq01/reference.cjs');
const policy = require('../../scripts/qq01/fixtures.json');

async function seed(env) {
  const { app, prisma } = await boot(false, env);
  try {
    const h = fromRoot('./test/helpers/fiscal-e2e-helpers');
    const ctx = { app, prisma, ownedTenantIds: new Set() };
    const fixture = await h.createFiscalTenantFixture(ctx);
    const { tenantId, companyId } = fixture;
    const other = await h.createFiscalTenantFixture(ctx);
    await h.createEnabledHaciendaConnection(prisma, tenantId, companyId);
    await h.configureValidCompanyFiscalProfile(ctx, fixture);
    await h.configureDefaultFiscalSetup(ctx, fixture, 'INVOICE');
    const createKey = async (options = {}) => {
      const key = await h.createFiscalApiKey(
        prisma,
        options.tenant || tenantId,
        options.scopes || ['invoices:read'],
        options.status,
        options.environment,
        options.profile,
      );
      if (!options.unassigned)
        await h.authorizeApiKeyForCompany(prisma, key.id, options.company || companyId);
      if (options.expired)
        await prisma.apiKey.update({ where: { id: key.id }, data: { expiresAt: new Date(0) } });
      return key.secret;
    };
    const active = await createKey({
      scopes: [
        'invoices:read',
        'invoices:write',
        'credit-notes:write',
        'debit-notes:write',
        'credit-notes:read',
        'debit-notes:read',
      ],
    });
    const payload = h.fiscalInvoicePayload(companyId);
    payload.lines[0].cabysCode = '8313100000100';
    const post = async () =>
      (
        await fromRoot('supertest')(app.getHttpServer())
          .post('/api/v1/invoices')
          .set('X-API-Key', active)
          .set('Idempotency-Key', randomUUID())
          .send(payload)
          .expect(201)
      ).body;
    const invoice = await post();
    Object.assign(payload.lines[0], policy.exempt.tax);
    const exempt = await post();
    assert.equal(invoice.totals.totalAmount, policy.taxable.total);
    assert.equal(exempt.totals.totalAmount, policy.exempt.total);
    assert.equal(await prisma.fiscalDocument.count(), 2);
    const companyB = await fromRoot('./test/helpers/test-factories').createTestCompany(
      prisma,
      tenantId,
    );
    return {
      invoice,
      exempt,
      unknown: randomUUID(),
      keys: {
        active,
        missing: null,
        malformed: 'invalid',
        wrong: active + 'a',
        unassigned: await createKey({ company: companyB.id }),
        foreign: await createKey({ tenant: other.tenantId, company: other.companyId }),
        writeOnly: await createKey({ scopes: ['invoices:write'] }),
        revoked: await createKey({ status: 'REVOKED' }),
        expired: await createKey({ expired: true }),
        v2: await createKey({ profile: 'billing-consumer-v2' }),
        live: await createKey({ environment: 'LIVE' }),
      },
    };
  } finally {
    await app.close();
  }
}

process.once('message', (env) =>
  seed(env)
    .then((data) => process.send(data))
    .catch((e) => {
      console.error(
        'Fixture failed',
        e.name,
        e.code || '',
        e.stack.split('\n').filter((x) => x.includes('fixtures.cjs')),
      );
      process.exitCode = 1;
    }),
);
