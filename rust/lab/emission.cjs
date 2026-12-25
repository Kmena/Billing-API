'use strict';
// Use the pinned Nest service and its v1 DTOs for a real historical control.
// Only runs under the guarded disposable harness in issuer.cjs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const { fromRoot, root } = require('../../scripts/qq01/reference.cjs');
fromRoot('ts-node').register({
  project: path.join(root, 'tsconfig.json'),
  transpileOnly: true,
  compilerOptions: { module: 'commonjs', moduleResolution: 'node' },
});
fromRoot('reflect-metadata');
const { PrismaClient, Prisma } = fromRoot('@prisma/client');
const prefix = './src/modules/fiscal-documents/';
const { FiscalDocumentService } = fromRoot(prefix + 'application/fiscal-document.service');
const { FiscalPublicDocumentsController } = fromRoot(
  prefix + 'infrastructure/http/fiscal-public-documents.controller',
);
const { CreateFiscalDocumentDto, CreatePublicFiscalDocumentDto } = fromRoot(
  prefix + 'infrastructure/http/dtos/fiscal-document.dtos',
);
const { canonicalFiscalPayloadHash } = fromRoot(prefix + 'application/fiscal-payload-equivalence');
const tenantId = '11111111-0000-4000-a000-000000000001';
const companyId = 'aaaaaaaa-0000-4000-a000-000000000001';
const input = fromRoot('class-transformer').plainToInstance(CreateFiscalDocumentDto, {
  receiver: {
    name: 'QX',
    identificationType: '02',
    identificationNumber: '3101000002',
    email: 'qx@example.invalid',
  },
  currency: 'CRC',
  saleCondition: '01',
  paymentMethod: '01',
  lines: [
    {
      lineNumber: 1,
      cabysCode: '8313100000100',
      description: 'Venta',
      unitMeasure: 'Unid',
      quantity: '2.5',
      unitPrice: '400.00000',
      discountAmount: '100',
      discountCode: '01',
      discountNature: 'Prueba',
      taxAmount: '117',
      taxCode: '01',
      taxRateCode: '08',
      taxRate: '13',
    },
  ],
});
const command = {
  tenantId,
  companyId,
  environment: 'SANDBOX',
  type: 'INVOICE',
  ...input,
  actor: 'synthetic',
};
const client = (lab) =>
  new PrismaClient({ datasources: { db: { url: lab.BILLING_TEST_DATABASE_URL } }, log: [] });
async function sql(lab, fn) {
  const db = new (fromRoot('pg').Client)({ connectionString: lab.BILLING_TEST_DATABASE_URL });
  await db.connect();
  try {
    const guard = await db.query(
      "SELECT FROM billing_test_safety.marker WHERE database_name=current_database() AND role_name=current_user AND expires_at>now() AND run_token_hash=encode(sha256(convert_to($1,'UTF8')),'hex')",
      [lab.BILLING_TEST_RUN_TOKEN],
    );
    assert.equal(guard.rowCount, 1);
    return await fn(db);
  } finally {
    await db.end();
  }
}

async function historicalOrders(prisma, service, apiKeyId) {
  const environment = 'SANDBOX';
  const scope = { tenantId, companyId, environment };
  const issuancePoint = { branchCode: '045', terminalCode: '00321' };
  await prisma.fiscalIssuancePoint.create({
    data: { id: randomUUID(), ...scope, ...issuancePoint, active: true, isDefault: false },
  });
  const start = await prisma.fiscalSequence.updateMany({
    where: { ...scope, branchCode: '001', terminalCode: '00001', documentType: 'INVOICE' },
    data: { lastAssigned: null, nextValue: 5n },
  });
  assert.equal(start.count, 1);
  const controller = new FiscalPublicDocumentsController(service);
  const req = { user: { tenantId }, apiKey: { id: apiKeyId, keyPrefix: 'synthetic' } };
  const padded = JSON.parse(JSON.stringify(input));
  padded.lines[0].quantity = '00000000000002.5';
  const dto = fromRoot('class-transformer').plainToInstance(CreatePublicFiscalDocumentDto, {
    companyId,
    environment,
    ...padded,
  });
  assert.equal(fromRoot('class-validator').validateSync(dto).length, 0);
  assert.equal(canonicalFiscalPayloadHash(padded), canonicalFiscalPayloadHash(input));
  const long = await controller.createInvoice(req, 'padded-quantity', undefined, undefined, dto);
  assert.equal(long.consecutive, '00100001010000000005');
  assert.equal(long.totals.totalAmount, '1017.00000');
  const body = fromRoot('class-transformer').plainToInstance(CreatePublicFiscalDocumentDto, {
    companyId,
    environment,
    ...input,
    issuancePoint,
  });
  assert.equal(fromRoot('class-validator').validateSync(body).length, 0);
  const original = await controller.createInvoice(req, 'public-point', undefined, undefined, body);
  assert.equal(original.consecutive, '00100001010000000006');
  await prisma.fiscalDocument.update({ where: { id: original.id }, data: { status: 'ACCEPTED' } });
  await prisma.fiscalXmlArtifact.create({
    data: {
      id: randomUUID(),
      ...scope,
      fiscalDocumentId: original.id,
      documentType: 'INVOICE',
      schemaVersion: '4.4',
      xmlProfileVersion: 'lab',
      signedXmlStorageKey: 'sample.xml',
      xsdValidationStatus: 'VALID',
      signatureVerifiedAt: new Date(),
    },
  });
  const order = {
    sourceDocumentId: original.id,
    referenceCode: '01',
    referenceReason: 'Prueba de laboratorio',
  };
  const request = {
    ...scope,
    type: 'CREDIT_NOTE',
    ...order,
    lines: undefined,
    idempotencyKey: 'note',
    apiKeyId,
    actor: 'synthetic',
  };
  const credit = await service.createCorrectiveNoteLab(request);
  assert.equal(credit.id, (await service.createCorrectiveNoteLab(request)).id);
  assert.equal(credit.totals.totalAmount, '1017.00000');
  async function identity(id, route, order) {
    const stored = await prisma.fiscalDocument.findUniqueOrThrow({
      where: { id },
      select: {
        id: true,
        clave: true,
        consecutive: true,
        sourceFiscalDocumentId: true,
        referenceSnapshot: true,
        idempotencyKey: true,
        requestHash: true,
      },
    });
    return { route, order, ...stored };
  }
  const short = await identity(original.id, '/api/v1/invoices', body);
  const paddedInvoice = await identity(long.id, '/api/v1/invoices', dto);
  assert.notEqual(short.requestHash, paddedInvoice.requestHash);
  return {
    vb: [await identity(credit.id, 'credit-notes', order), short],
    vc: [paddedInvoice, short],
  };
}

async function seed(lab) {
  Object.assign(process.env, {
    NODE_ENV: 'test',
    USE_REAL_HACIENDA: 'false',
    EMAIL_USE_REAL: 'false',
    FISCAL_WORKER_ENABLE_IN_TESTS: 'false',
  });
  await sql(lab, (db) =>
    db.query(fs.readFileSync(path.join(__dirname, '../tests/issuer.sql'), 'utf8')),
  );
  const prisma = client(lab);
  try {
    const id = randomUUID();
    await prisma.apiKey.create({
      data: {
        id,
        tenantId,
        name: 'Synthetic',
        environment: 'TEST',
        keyPrefix: id.slice(0, 12),
        keyHash: 'disabled',
        scopes: ['invoices:write', 'credit-notes:write'],
      },
    });
    await prisma.apiKeyCompany.create({ data: { apiKeyId: id, companyId } });
    const service = new FiscalDocumentService(prisma, { record() {} });
    const orders = await historicalOrders(prisma, service, id);
    const old = await service.createDocument({
      ...command,
      idempotencyKey: 'historical',
      apiKeyId: id,
    });
    assert.equal(old.totals.totalAmount, '1017.00000');
    await prisma.apiKey.update({
      where: { id },
      data: { status: 'REVOKED', revokedAt: new Date() },
    });
    const historical = await prisma.fiscalDocument.findUniqueOrThrow({ where: { id: old.id } });
    return {
      QX_BODY: JSON.stringify(input),
      QX_VB: JSON.stringify(orders.vb),
      QX_VC: JSON.stringify(orders.vc),
      QX_ID: old.id,
      QX_REQUEST: historical.requestHash,
      QX_EVIDENCE: canonicalFiscalPayloadHash(input),
    };
  } finally {
    await prisma.$disconnect();
  }
}

async function readSeries(prisma, db) {
  const scopes = (
    await db.query('SELECT DISTINCT tenant_id,company_id,environment FROM fiscal_sequences')
  ).rows;
  assert.equal(scopes.length, 4);
  const byId = new Map();
  for (const { tenant_id: tenantId, company_id: companyId, environment } of scopes) {
    // This is the pinned STAG query. No type filter or client regeneration.
    const rows = await prisma.fiscalSequence.findMany({
      where: { tenantId, companyId, environment },
    });
    const direct = await db.query(
      `SELECT id,tenant_id AS "tenantId",company_id AS "companyId",environment,
      branch_code AS "branchCode",terminal_code AS "terminalCode",document_type AS "documentType",
      next_value AS "nextValue",last_assigned AS "lastAssigned",
      created_at AT TIME ZONE 'UTC' AS "createdAt",updated_at AT TIME ZONE 'UTC' AS "updatedAt"
      FROM fiscal_sequences WHERE tenant_id=$1 AND company_id=$2 AND environment=$3`,
      [tenantId, companyId, environment],
    );
    assert.equal(rows.length, direct.rowCount);
    for (const row of rows) {
      const sql = direct.rows.find((r) => r.id === row.id);
      assert(sql);
      sql.nextValue = BigInt(sql.nextValue);
      if (sql.lastAssigned !== null) sql.lastAssigned = BigInt(sql.lastAssigned);
      assert.deepEqual(row, sql);
      byId.set(row.id, row);
    }
  }
  assert.equal(byId.size, 11);
  const points = [...byId.values()].filter(
    (r) => r.companyId === companyId && r.environment === 'SANDBOX',
  );
  assert.equal(points.length, 6);
  assert.deepEqual(
    new Set(points.map((r) => r.branchCode + '/' + r.terminalCode)),
    new Set(['001/00001', '045/00321']),
  );
  return byId;
}

async function finalSeries(db, baseline, current) {
  const { rows } = await db.query(
    `SELECT id,highest FROM fiscal_sequence_review WHERE document_type IN ('INVOICE','CREDIT_NOTE','DEBIT_NOTE')`,
  );
  assert.equal(rows.length, baseline.size);
  for (const { id, highest } of rows) {
    const prior = baseline.get(id);
    const actual = current.get(id);
    assert(prior && actual);
    const expected = { ...prior };
    // VA sets the three unbacked synthetic counters to the configured
    // initial state. All advances must match a real document in the series.
    if (expected.lastAssigned === 6n) expected.lastAssigned = null;
    if (highest !== null && BigInt(highest) !== expected.lastAssigned) {
      expected.lastAssigned = BigInt(highest);
      expected.nextValue = expected.lastAssigned + 1n;
      assert(actual.updatedAt >= prior.updatedAt);
      expected.updatedAt = actual.updatedAt;
    }
    assert.deepEqual(actual, expected);
  }
}

// SQLx waits at each boundary while the separate STAG process reads the
// same committed rows. The listener exists only in this disposable DB.
async function withSeries(lab, run) {
  return sql(lab, async (db) => {
    const prisma = client(lab);
    let baseline, failure;
    const phases = ['before', 'after', 'final'];
    try {
      await db.query('LISTEN billing_series_read');
      db.on('notification', async ({ payload }) => {
        try {
          assert.equal(payload, phases.shift());
          const current = await readSeries(prisma, db);
          if (payload === 'before') baseline = current;
          else if (payload === 'after') assert.deepEqual(current, baseline);
          else await finalSeries(db, baseline, current);
          await db.query("NOTIFY billing_series_done, 'ok'");
        } catch (err) {
          failure = err;
          console.error('Prisma series check failed', payload, err.name, err.code || '');
          await db.query("NOTIFY billing_series_done, 'failed'").catch(() => {});
        }
      });
      const result = await run();
      if (failure) throw failure;
      if (result.status === 0) assert.equal(phases.length, 0);
      return result;
    } finally {
      await prisma.$disconnect();
    }
  });
}

async function map(db) {
  const tables = Prisma.dmmf.datamodel.models;
  assert.equal(tables.length, 32);
  const columns = (
    await db.query(`SELECT c.relname AS tab,a.attname AS col,
        format_type(a.atttypid,a.atttypmod) AS sql_type,a.attnotnull AS required,
        pg_get_expr(d.adbin,d.adrelid) AS preset
        FROM pg_class c JOIN pg_attribute a ON a.attrelid=c.oid
        LEFT JOIN pg_attrdef d ON d.adrelid=c.oid AND d.adnum=a.attnum
        WHERE c.relnamespace='public'::regnamespace AND c.relkind='r' AND a.attnum>0 AND NOT a.attisdropped
        ORDER BY c.relname,a.attnum`)
  ).rows;
  const constraints = (
    await db.query(`SELECT conrelid::regclass::text AS tab,pg_get_constraintdef(oid) AS definition FROM pg_constraint
        WHERE connamespace='public'::regnamespace AND conrelid<>0 ORDER BY tab,definition`)
  ).rows;
  const indexes = (
    await db.query(
      `SELECT tablename AS tab,indexdef AS definition FROM pg_indexes WHERE schemaname='public' ORDER BY tab,definition`,
    )
  ).rows;
  const types = (
    await db.query(`SELECT typname,string_agg(enumlabel,', ' ORDER BY enumsortorder) AS labels
        FROM pg_enum JOIN pg_type ON pg_type.oid=enumtypid WHERE typnamespace='public'::regnamespace GROUP BY typname ORDER BY typname`)
  ).rows;
  const names = [...new Set(columns.map((x) => x.tab))];
  const lines = [
    '# PostgreSQL 15 · Prisma y SQLx',
    '',
    'Generado por lab/emission.cjs sobre una base sintética de Qx-Suite. Los timestamp sin zona conservan UTC. Los nuevos timestamptz representan instantes. Se conserva el esquema public.',
    '',
  ];
  for (const table of tables) assert(names.includes(table.dbName || table.name));
  for (const name of names) {
    const model = tables.find((m) => (m.dbName || m.name) === name);
    const fields = model?.fields.filter((f) => f.kind !== 'object') || [];
    lines.push('## ' + name + ' · ' + (model?.name || 'SQLx'), '', '~~~sql');
    const physical = columns.filter((c) => c.tab === name);
    for (const f of fields) assert(physical.some((c) => c.col === (f.dbName || f.name)));
    for (const c of physical) {
      const f = fields.find((f) => (f.dbName || f.name) === c.col);
      lines.push(
        (f ? f.name + ' (' + f.type + ')' : 'SQLx') +
          ' -> ' +
          c.col +
          ' ' +
          c.sql_type +
          (c.required ? ' NOT NULL' : ' NULL') +
          (c.preset ? ' DEFAULT ' + c.preset : ''),
      );
    }
    for (const c of [...constraints, ...indexes].filter((c) => c.tab === name))
      lines.push(c.definition);
    lines.push('~~~', '');
  }
  lines.push('## Enumeraciones', '', ...types.map((t) => '- ' + t.typname + ' · ' + t.labels), '');
  const file = path.join(__dirname, '../schema.md');
  if (process.argv[3] === '--write-map') fs.writeFileSync(file, lines.join('\n'));
  assert.equal(fs.readFileSync(file, 'utf8').replaceAll('\r', ''), lines.join('\n'));
  console.log(
    'Physical map checked:',
    tables.length,
    'models,',
    names.length,
    'tables,',
    columns.length,
    'columns,',
    constraints.length,
    'constraints,',
    indexes.length,
    'indexes,',
    types.length,
    'enums',
  );
}

async function review(lab) {
  const prisma = client(lab);
  try {
    const sale = await prisma.fiscalDocument.findFirstOrThrow({
      where: { tenantId, companyId, idempotencyKey: 'sale', type: 'INVOICE' },
    });
    const historical = await prisma.fiscalDocument.findFirstOrThrow({
      where: { tenantId, companyId, idempotencyKey: 'historical' },
    });
    assert.deepEqual(sale.totals, historical.totals);
    assert.deepEqual(sale.lines, historical.lines);
    assert.deepEqual(sale.issuerSnapshot, historical.issuerSnapshot);
    assert.equal(sale.requestHash, historical.requestHash);
    const key = await prisma.apiKey.findFirstOrThrow({
      where: { tenantId, status: 'ACTIVE', companies: { some: { companyId } } },
    });
    const service = new FiscalDocumentService(prisma, { record() {} });
    const replay = await service.createDocument({
      ...command,
      idempotencyKey: 'sale',
      apiKeyId: key.id,
    });
    assert.equal(replay.id, sale.id);
    console.log('STAG reads Rust FE and replays same ID');
  } finally {
    await prisma.$disconnect();
  }
  await sql(lab, map);
}
module.exports = { seed, review, withSeries };
