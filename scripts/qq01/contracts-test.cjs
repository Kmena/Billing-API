'use strict';
const assert = require('node:assert/strict');
const path = require('node:path');
const { root, fromRoot, read, manifest } = require('./reference.cjs');
const { messages } = require('./fixtures.json');
const api = fromRoot('js-yaml').load(read('mensaje-receptor.openapi.yaml'));
const Ajv = fromRoot('ajv');
const ajv = new Ajv({
  formats: { byte: (s) => Buffer.from(s, 'base64').toString('base64') === s },
});
const validate = (schema) =>
  ajv.compile({ components: api.components, $ref: '#/components/schemas/' + schema });
const order = validate('Order'),
  status = validate('Status');
const post =
  api.paths['/companies/{companyId}/fiscal-documents/{environment}/receiver-messages'].post;
assert.equal(post.operationId, 'submitReceiverMessage');
assert(
  post.parameters.some(
    (x) =>
      x.in === 'header' && x.name === 'Idempotency-Key' && x.required && x.schema.format === 'uuid',
  ),
);
assert.match(post.description, /receiver-messages:write/);
assert.match(post.responses['200'].description, /misma operación/);
assert.match(post.responses['409'].description, /decisión incompatible/);
assert.match(post.responses['202'].description, /operación y trabajo/);
assert.deepEqual(
  messages.map((m) => [m.decision, m.kind, m.value]),
  [
    ['ACCEPT', '05', 1],
    ['PARTIAL', '06', 2],
    ['REJECT', '07', 3],
  ],
);
const encode = (xml) => Buffer.from(xml).toString('base64');
const invoiceKey = api.components.schemas.Status.example.invoiceKey;
for (const { decision, kind, value, reason } of messages) {
  // These intentionally unsigned stubs only exercise the transport contract.
  const input = {
    invoiceXmlBase64: encode(
      '<FacturaElectronica><Clave>' + invoiceKey + '</Clave></FacturaElectronica>',
    ),
    invoiceAcceptanceXmlBase64: encode(
      '<MensajeHacienda><Clave>' + invoiceKey + '</Clave><Mensaje>1</Mensaje></MensajeHacienda>',
    ),
    decision,
    authorizationId: 'fixture-' + kind,
    ...(reason ? { reason } : {}),
  };
  assert(order(input));
  assert(!order({ ...input, pin: 'forbidden' }));
  assert(!order({ ...input, invoiceAcceptanceXmlBase64: undefined }));
  assert(!order({ ...input, invoiceXmlBase64: 'bad!' }));
  if (decision !== 'ACCEPT') {
    for (const reason of [undefined, 'cort', '     ', 'x'.repeat(161)])
      assert(!order({ ...input, reason }));
    for (const n of [5, 160]) assert(order({ ...input, reason: 'x'.repeat(n) }));
  }
  const queued = {
    operationId: '40000000-0000-4000-8000-0000000000' + kind,
    invoiceKey,
    receiverSequence: '00100001' + kind + '0000000001',
    decision,
    deliveryStatus: 'QUEUED',
    haciendaStatus: 'UNKNOWN',
    artifacts: [],
  };
  assert(status(queued));
  assert(!status({ ...queued, receiverSequence: '00100001010000000001' }));
  assert(!status({ ...queued, invoiceKey: invoiceKey.substring(1) }));
  assert(!status({ ...queued, automaticCreditNote: true }));
  assert(status({ ...queued, deliveryStatus: 'MANUAL_REVIEW', artifacts: ['SIGNED_XML'] }));
  for (const haciendaStatus of ['ACCEPTED', 'REJECTED']) {
    const finished = {
      ...queued,
      deliveryStatus: 'FINISHED',
      haciendaStatus,
      artifacts: ['SIGNED_XML', 'HACIENDA_RESPONSE_XML'],
    };
    assert(status(finished));
    assert(!status({ ...finished, artifacts: [...finished.artifacts, 'SIGNED_XML'] }));
  }
  console.log('OpenAPI', decision, kind + '/' + value, 'queued, review, accepted, rejected');
}

fromRoot('ts-node').register({
  project: path.join(root, 'tsconfig.json'),
  transpileOnly: true,
  compilerOptions: { moduleResolution: 'node', module: 'commonjs' },
});
function load(name) {
  const file = Object.keys(manifest.sha256).find((s) => s.endsWith('/' + name + '.ts'));
  assert(file, name);
  return fromRoot('./' + file);
}
const { MockHaciendaSubmissionAdapter } = load('mock-hacienda-submission.adapter');
const { FiscalSubmissionStateMachine: machine } = load('fiscal-submission-state-machine');
async function provider(scenario, first, last, message) {
  const mock = new MockHaciendaSubmissionAdapter(),
    clave = invoiceKey;
  mock.setScenario(clave, scenario);
  const receipt = await mock.submitSignedDocument({ clave });
  assert.equal(receipt.nextStatus, first);
  assert.equal(receipt.responseArtifact, undefined);
  machine.assertCanTransition('SUBMITTING', first);
  assert(!machine.canTransition(first, 'SUBMITTING'));
  const final = await mock.queryStatusByClave({ clave });
  assert.equal(final.nextStatus, last);
  machine.assertCanTransition(first, last);
  assert(machine.isTerminal(last));
  assert.equal(final.responseArtifact.contentType, 'application/xml');
  const xml = final.responseArtifact.content.toString('utf8');
  assert(xml.includes('<Clave>' + clave + '</Clave>'));
  assert(xml.includes('<Mensaje>' + message + '</Mensaje>'));
  assert.deepEqual(mock.getCallCounts(clave), { submitCount: 1, statusQueryCount: 1 });
  console.log('Mock', scenario, first, last, 'one POST, one query, XML');
}
(async () => {
  await provider('REJECTED', 'ACKNOWLEDGED', 'REJECTED', 3);
  await provider('TIMEOUT_UNKNOWN', 'POST_OUTCOME_UNKNOWN', 'ACCEPTED', 1);
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
