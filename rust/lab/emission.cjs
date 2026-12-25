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
    name: 'QX Laboratorio',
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

function verifyNoteGate() {
  // Evaluate only the pure gate from the pinned source. Each case has an
  // isolated environment, with no worker, client, require or network APIs.
  const ts = fromRoot('typescript');
  const source = fs.readFileSync(path.join(root, prefix, 'domain/corrective-stag-gate.ts'), 'utf8');
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  const { defaults, cases } = require('../tests/evidence/notes.json');
  for (const [name, overrides, credit, debit] of cases) {
    const env = { ...defaults, ...overrides };
    const context = { exports: {}, process: { env } };
    require('node:vm').runInNewContext(outputText, context, { timeout: 1000 });
    const { correctiveStagAllowed } = context.exports;
    for (const [type, expected] of [['CREDIT_NOTE', credit], ['DEBIT_NOTE', debit]]) {
      assert.equal(correctiveStagAllowed(type, 'PRODUCTION'), false, name);
      const promoted = type === 'CREDIT_NOTE' && env.CORRECTIVE_NOTES_STAG_ENABLED === 'true';
      const status = promoted ? 'READY_TO_SUBMIT' : 'XML_VALIDATED';
      assert.equal(correctiveStagAllowed(type, 'SANDBOX') ? status : null, expected, name);
    }
  }
  console.log('VC STAG isolated note gate checked', cases.length, 'configurations, both environments');
}

async function seed(lab) {
  verifyNoteGate();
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
      QX_XML_ORDERS: JSON.stringify(optionalOrders()),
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

function optionalOrders() {
  const location = { provincia: 1, canton: '01', distrito: '02', otrasSenas: 'Entrada de prueba' };
  const cases = {
    'vc-barrio-number': { ...location, barrio: 12345 },
    'vc-barrio-short-number': { ...location, barrio: 12 },
    'vc-trade-number': { tradeName: 2026 },
    'vc-trade-short-number': { tradeName: 1 },
    'vc-barrio-string': { ...location, barrio: '12345' },
    'vc-barrio-short-string': { ...location, barrio: '12' },
    'vc-trade-string': { tradeName: '2026' },
    'vc-trade-short-string': { tradeName: '1' },
    'vc-barrio-absent': { ...location },
    'vc-barrio-null': { ...location, barrio: null },
    'vc-barrio-empty': { ...location, barrio: '' },
    'vc-trade-absent': {},
    'vc-trade-null': { tradeName: null },
    'vc-trade-empty': { tradeName: '' },
    'vc-both': { ...location, barrio: '00123', tradeName: 'Café & Sol' },
  };
  return Object.fromEntries(
    Object.entries(cases).map(([key, fields]) => [
      key,
      {
        receiver: {
          name: 'Receptor de prueba',
          identificationNumber: '3101000001',
          identificationType: '02',
          email: 'compra@example.invalid',
          ...fields,
        },
        currency: 'CRC',
        saleCondition: '01',
        paymentMethod: '01',
        lines: [
          {
            lineNumber: 1,
            cabysCode: '0313100000100',
            description: 'Venta a cero por ciento',
            quantity: '1',
            unitPrice: '125',
            unitMeasure: 'Unid',
            taxCode: '01',
            taxRateCode: '10',
            taxRate: '0',
            taxAmount: '0',
          },
        ],
      },
    ]),
  );
}

function checkOptionalParty(party, receiver) {
  const trade = String(receiver.tradeName ?? '').replaceAll('&', '&amp;');
  const barrio = String(receiver.barrio ?? '');
  const commercial = trade ? '<NombreComercial>' + trade + '</NombreComercial>' : '';
  const address = barrio ? '<Barrio>' + barrio + '</Barrio>' : '';
  const location = receiver.provincia
    ? '<Ubicacion><Provincia>1</Provincia><Canton>01</Canton><Distrito>02</Distrito>' +
      address +
      '<OtrasSenas>Entrada de prueba</OtrasSenas></Ubicacion>'
    : '';
  assert.equal(
    party,
    '<Nombre>Receptor de prueba</Nombre><Identificacion><Tipo>02</Tipo><Numero>3101000001</Numero></Identificacion>' +
      commercial +
      location +
      '<CorreoElectronico>compra@example.invalid</CorreoElectronico>',
  );
}

// Keep one network-isolated container. The official CLI still runs in a
// fresh process per payload, including the three extra-child cases.
function validateReferences(cases) {
  const result = require('node:child_process').spawnSync(
    'docker',
    [
      'run',
      '--rm',
      '-i',
      '--network',
      'none',
      '-v',
      path.resolve(__dirname, 'receiver_cases.py') + ':/cases.py:ro',
      'qx-billing-rust:05',
      'python3',
      '-I',
      '/cases.py',
    ],
    { input: JSON.stringify(cases.map((test) => test.xml)), encoding: 'utf8', timeout: 120000 },
  );
  assert.equal(result.status, 0);
  const outcomes = JSON.parse(result.stdout);
  assert.equal(outcomes.length, cases.length);
  for (const [index, { key, valid }] of cases.entries()) {
    const { status, verdict } = outcomes[index];
    assert.equal(status, valid ? 0 : 1);
    assert.equal(verdict.valid, valid);
    if (valid) assert.deepEqual(verdict.errors, []);
    else assert.equal(verdict.errors[0].code, 'FISCAL_XML_VALIDATION_FAILED');
    console.log(key, 'XSD', status, verdict.valid, verdict.errors[0]?.code ?? 'OK');
  }
}

async function receiverVariants(prisma, serializer, log) {
  const variants = new Map([
    ['vb-name', { legalName: 'Sociedad de Prueba' }],
    ['vb-activity', { economicActivity: 123456 }],
    ['vb-address', { provincia: 1, canton: '01', distrito: '02', otrasSenas: 'Entrada de prueba' }],
  ]);
  const orders = new Map(Object.entries(optionalOrders()));
  const checks = [];
  const service = FiscalDocumentService.prototype;
  for (const email of [undefined, null, '', 12345]) {
    const receiver = { ...input.receiver, email };
    if (email === undefined) delete receiver.email;
    assert.throws(
      () => service.validateReceiver({ receiver, type: 'INVOICE' }),
      (err) => err.getResponse().code === 'INVOICE_RECEIVER_EMAIL_REQUIRED',
    );
  }
  for (const [, group, id, digest] of log.matchAll(
    /(VB|VC)44 ([a-f0-9-]{36}) ([a-f0-9]{64}|FISCAL_XML_VALIDATION_FAILED)/g,
  )) {
    const doc = await prisma.fiscalDocument.findUniqueOrThrow({ where: { id } });
    const key = doc.idempotencyKey;
    const vb = group === 'VB';
    const order = vb
      ? {
          ...JSON.parse(JSON.stringify(input)),
          receiver: { ...input.receiver, name: 'Receptor de prueba', ...variants.get(key) },
        }
      : orders.get(key);
    assert((vb ? variants : orders).delete(key));
    const { receiver } = order;
    assert.deepEqual(doc.receiverSnapshot, receiver);
    const dto = fromRoot('class-transformer').plainToInstance(CreateFiscalDocumentDto, order);
    const errors = fromRoot('class-validator').validateSync(dto, {
      whitelist: true,
      forbidNonWhitelisted: true,
    });
    assert.equal(errors.length, 0);
    service.validateReceiver({ receiver: dto.receiver, type: 'INVOICE' });
    assert.deepEqual(dto.receiver, doc.receiverSnapshot);
    const { xml } = serializer.serialize(doc);
    const expected = require('node:crypto').createHash('sha256').update(xml).digest('hex');
    const party = xml.match(/<Receptor>(.*?)<\/Receptor>/)[1];
    const valid = !key.includes('-short-');
    if (vb) {
      assert(party.includes('<Nombre>' + (receiver.legalName ?? receiver.name) + '</Nombre>'));
      assert.equal(
        xml.includes('<CodigoActividadReceptor>123456</CodigoActividadReceptor>'),
        key === 'vb-activity',
      );
      assert.equal(
        party.includes(
          '<Ubicacion><Provincia>1</Provincia><Canton>01</Canton><Distrito>02</Distrito><OtrasSenas>Entrada de prueba</OtrasSenas></Ubicacion>',
        ),
        key === 'vb-address',
      );
    } else checkOptionalParty(party, receiver);
    console.log(key, 'DTO, service, snapshot OK, STAG', expected, 'Rust', digest);
    assert.equal(digest, valid ? expected : 'FISCAL_XML_VALIDATION_FAILED');
    checks.push({ key, xml, valid });
    if (vb)
      checks.push({
        key: key + '-extra',
        xml: xml.replace('</FacturaElectronica>', '<Otro/></FacturaElectronica>'),
        valid: false,
      });
  }
  assert.equal(variants.size, 0);
  assert.equal(orders.size, 0);
  assert.equal(checks.length, 21);
  validateReferences(checks);
}

async function review(lab, log) {
  const prisma = client(lab);
  try {
    const { HaciendaV44XmlSerializerAdapter } = fromRoot(
      prefix + 'infrastructure/xml/hacienda-v44-xml-serializer.adapter',
    );
    const serializer = new HaciendaV44XmlSerializerAdapter();
    const hashes = [...log.matchAll(/XML44 ([a-f0-9-]{36}) ([a-f0-9]{64})/g)];
    assert.equal(new Set(hashes.map((r) => r[1])).size, 5);
    for (const [, id, digest] of hashes) {
      const doc = await prisma.fiscalDocument.findUniqueOrThrow({ where: { id } });
      const { xml } = serializer.serialize(doc);
      assert.equal(require('node:crypto').createHash('sha256').update(xml).digest('hex'), digest);
      if (doc.idempotencyKey === 'mixed') {
        const line = { ...doc.lines[2], quantity: '1', unitPrice: '0.00001' };
        assert.throws(
          () => serializer.serialize({ ...doc, lines: [line] }),
          /FISCAL_XML_UNSUPPORTED_ZERO_TAX_TREATMENT/,
        );
      }
    }
    console.log('05 A/B matched STAG XML bytes for 5 documents and blocked positive-base zero IVA');
    await receiverVariants(prisma, serializer, log);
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
