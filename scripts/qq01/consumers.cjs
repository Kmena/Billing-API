'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');
const { ts, root, read } = require('./reference.cjs');
const clientDir = path.dirname(
  process.env.QQ01_CLIENT || read('graphify-out/LEEME.md').match(/\[cliente 3082\]\(([^)]+)\)/)[1],
);
const norm = (key) => key.replace(/:[A-Za-z]+(?=\/|$)/g, ':param');
const serviceFile = (file) => fs.readFileSync(path.join(root, file), 'utf8');
const line = (source, index) => source.slice(0, index).split('\n').length;
const fixture = 'docs/contracts/fixtures/inventori-v1-route-pairs.w1-d0.json';
const inventory = 'docs/contracts/inventori-v1-inventory-w0.md';
const fingerprints = {
  'v1-http.ts': '9D1542F2B78405C2F24C469AB8811F3B55E6751267427F00518581E5C0CD0745',
  'lab-http.ts': '6DDC68049CB3F57BA32675487A13E89FDD871F08050E440755B448CCAE12163D',
  'onboarding-http.ts': 'ED814C4079CB5350819227A69027B9E99D9EAFC1CF663496BF797161E04D1F7E',
  '../../test/billing-onboarding-contract.test.ts':
    '95929C61E7E3202E45514D78DADC0934EFB0BFEBD778B61F8B4AC2891AF2D0AD',
  '../../test/billing-w5.test.ts':
    '213BBA4BF41196DB0215D42ABD0516DC8F3538C1ABE9EAF754337D64E92FD1D4',
  [fixture]: '3502365B9A6009220A67D76F15F1EE1D52FDE5443A15643BF0FAF8CB08F1080D',
  [inventory]: 'D05D5F3033C0B4074B4FDEBCE8D4E856C6C5A67D3482647DD2D4EA2CB2FB4D1E',
};
function verified(name) {
  const source = fs.readFileSync(
    path.join(name.startsWith('docs/') ? root : clientDir, name),
    'utf8',
  );
  assert.equal(
    createHash('sha256').update(source).digest('hex').toUpperCase(),
    fingerprints[name],
    name,
  );
  return source;
}

// Expand the shorthand table independently of the route-pair fixture.
function inventori() {
  const source = verified(fixture);
  const { groups } = JSON.parse(source);
  const table = verified(inventory)
    .split(/\r?\n/)
    .filter((s) => /^\| .* \| .* \| \d+ \|$/.test(s));
  assert.equal(table.length, 8);
  assert.equal(Object.keys(groups).length, 8);
  const results = [];
  for (const [index, [name, pairs]] of Object.entries(groups).entries()) {
    const [, , description, count] = table[index].split('|').map((x) => x.trim());
    const base =
      'companies/:companyId/' +
      (index === 7
        ? 'fiscal-documents/:environment'
        : index === 0
          ? ''
          : 'fiscal-onboarding/v1/:environment');
    const frozen = [];
    const expanded = description.replace(
      '`PUT` y `POST …/fiscal-onboarding/{environment}/hacienda-credentials[/validate]`',
      '`PUT …/fiscal-onboarding/{environment}/hacienda-credentials`, `POST …/fiscal-onboarding/{environment}/hacienda-credentials/validate`',
    );
    for (const [, verbs, url] of expanded.matchAll(/`([A-Z/]+) ([^`]+)`/g)) {
      const route = url
        .replace('…', base)
        .replace('//', '/')
        .replace(/\{(\w+)\}/g, ':$1');
      for (const verb of verbs.split('/')) frozen.push(norm(verb + ' /api/v1/' + route));
    }
    assert.equal(Number(count), pairs.length);
    const keys = pairs.map(([verb, url]) => verb + ' /api/v1/' + url);
    assert.deepEqual(keys.map(norm).sort(), frozen.sort(), name);
    for (const [i, key] of keys.entries()) {
      const offset = source.indexOf('["' + pairs[i].join('", "') + '"]');
      assert(offset >= 0, key);
      results.push({
        origin: 'Inventori v1',
        name,
        key,
        source: fixture + '#L' + line(source, offset),
      });
    }
  }
  assert.equal(new Set(results.map((x) => norm(x.key))).size, 42);
  return results;
}

function v2(file) {
  const code = verified(file),
    isLab = file === 'lab-http.ts';
  const ast = ts.createSourceFile(file, code, ts.ScriptTarget.Latest, true);
  const base = code.match(/new URL\(`(\/api\/v2\/[^\x60]+)\$\{suffix\}`/)[1];
  const methods = ast.statements
    .filter(ts.isClassDeclaration)
    .flatMap((c) => c.members.filter(ts.isMethodDeclaration));
  const calls = [];
  for (const method of methods) {
    const name = method.name.text;
    if (method.modifiers?.some((m) => m.kind === ts.SyntaxKind.PrivateKeyword)) continue;
    const body = method.body.getText();
    const verb = body.match(/this\.(?:send|json)\('([A-Z]+)'/)?.[1] || 'GET';
    const source = 'apps/api/src/billing/' + file + '#L' + line(code, method.getStart());
    function add(suffix, variant = '') {
      const url = (base + suffix)
        .replace('/SANDBOX/', '/:environment/')
        .replace(/\$\{(\w+)\}/g, ':$1')
        .replace(':environmentValue', ':environment');
      assert(!url.includes('$'), name);
      calls.push({
        origin: isLab ? 'Afiliaciones v2 lab' : 'Afiliaciones v2 alta',
        name,
        key: verb + ' ' + url,
        variant,
        source,
      });
    }
    if (name === 'invoiceArtifact') {
      assert(body.includes("type === 'PACKAGE' ? 'package' : `artifacts/${type}`"));
      assert(body.includes('invoices/${documentId}/${suffix}'));
      const variants = method.parameters.find((p) => p.name.text === 'type').type.types;
      for (const type of variants.map((t) => t.literal.text))
        add('invoices/:documentId/' + (type === 'PACKAGE' ? 'package' : 'artifacts/:type'), type);
    } else if (body.includes('this.signedXml(')) {
      const kind = body.match(/documentId, '([^']+)'/)[1];
      assert(code.includes('this.path(companyId, `${kind}/${documentId}/signed-xml`)'));
      add(kind + '/:documentId/signed-xml');
    } else {
      const direct = body.match(/this\.path\(companyId, (?:'SANDBOX', )?['`]([^'`]+)['`]/);
      const json = body.match(/this\.json\('[A-Z]+', companyId, '([^']+)'/);
      if (name === 'configuration') assert(body.includes("this.path(companyId, 'SANDBOX')"));
      else assert(direct || json, name);
      add(name === 'configuration' ? '' : (direct || json)[1]);
    }
  }
  assert.equal(calls.length, isLab ? 22 : 18);
  assert.equal(new Set(calls.map((c) => c.key)).size, isLab ? 20 : 18);
  const tests = verified(
    isLab ? '../../test/billing-w5.test.ts' : '../../test/billing-onboarding-contract.test.ts',
  );
  const links = [...tests.matchAll(/(?:([A-Z]+) )?(\/api\/v2\/[^\x60]+)`/g)];
  assert.equal(links.length, isLab ? 3 : 4);
  for (const [, verb, url] of links) {
    const templated = url.replace('/SANDBOX', '/:environment').replace(/\$\{(\w+)\}/g, ':$1');
    assert(
      calls.some(
        (x) =>
          norm(x.key.split(' ')[1]) === norm(templated) && (!verb || x.key.startsWith(verb + ' ')),
      ),
      url,
    );
  }
  if (!isLab) {
    for (const [name, verb] of [
      ['patchFiscalProfile', 'PATCH'],
      ['selectDefaultActivity', 'PUT'],
    ]) {
      assert(
        tests.includes('client.' + name + '(') && tests.includes("method).toBe('" + verb + "')"),
      );
      assert(calls.find((c) => c.name === name).key.startsWith(verb + ' '));
    }
    assert(tests.includes("headers['If-Match']"));
  }
  return calls;
}

const lookups = {
  'identity-by-idempotency': ['fiscal-identity-lookup.service.ts', 57],
  'identity-by-fiscal-evidence': ['fiscal-identity-evidence-lookup.service.ts', 75],
};
function effective(key, scope) {
  const lookup = lookups[key.split('/').at(-1)];
  if (lookup) {
    const [file, n] = lookup;
    const lines = serviceFile('src/modules/fiscal-documents/application/' + file)
      .split(/\r?\n/)
      .slice(n - 1, n + 2)
      .join(' ');
    const [, invoice, ticket] = lines.match(
      /requiredScope = expectedType === 'INVOICE' \? '([^']+)' : '([^']+)'/,
    );
    assert(
      lines.includes('!input.scopes.includes(requiredScope)') &&
        lines.includes('INSUFFICIENT_SCOPE'),
    );
    return 'FE ' + invoice + ' | TE ' + ticket + ' (' + file + '#L' + n + ')';
  }
  if (key === 'GET /api/v1/fiscal-documents/:id')
    return 'FE invoices:read | NC credit-notes:read | resto tickets:read (fiscal-document.service.ts)';
  if (key === 'POST /api/v1/fiscal-documents/:id/prepare-xml')
    return 'FE invoices:write | TE tickets:write | NC credit-notes:write | ND debit-notes:write (prepare-fiscal-xml.service.ts)';
  if (key.includes('/api/v2/') && key.includes('/requests')) {
    const policy = serviceFile('src/modules/fiscal-consumers/domain/consumer-v2.policy.ts');
    const required = policy
      .match(/const AFFILIATIONS_ENROLLMENT_V2_SCOPES = \[([^\]]+)\]/)[1]
      .match(/fiscal-v2:[a-z:-]+/g);
    assert.equal(required.length, 10);
    return (
      'affiliations-enrollment-v2 TEST SANDBOX, hasEnrollmentV2Scopes exige ' + required.join(' + ')
    );
  }
  return scope || 'Sin scope literal, verificar guardas y servicio';
}

function treatment(key, status) {
  if (status === 'sin montar')
    return [
      'Experimental bloqueada',
      'El cliente espera acceso SANDBOX. STAG devuelve 404. Mantener fuera de tráfico, sin traducción automática a v1.',
    ];
  if (status === 'condicional STAG')
    return [
      'Laboratorio condicionado',
      'Solo SANDBOX con puerta STAG y autorización. No habilitar NC con líneas.',
    ];
  if (key.includes('accepted-package-resend'))
    return [
      'Continuidad histórica',
      'Conservar reenvío de entrega independiente fuera del conector. Nunca emitir de nuevo.',
    ];
  if (key.includes('fiscal-onboarding'))
    return [
      'Continuidad histórica',
      'Mantener aprovisionamiento y controles v1 fuera del conector fiscal. No sustituirlos por v2.',
    ];
  if (key.includes('identity-by-'))
    return [
      'Conservar contrato v1',
      'Separar FE de TE por operación. Conservar búsqueda por identidad sin emitir. TE permanece histórico.',
    ];
  if (key.includes('dispose-unsent'))
    return [
      'Conservar contrato v1',
      'El controlador ignora la cabecera de idempotencia. Consultar SUPERSEDED antes de repetir.',
    ];
  if (key.endsWith('/submission'))
    return [
      'Conservar contrato v1',
      'GET de seguimiento exige permiso de escritura del tipo. Conservar control.',
    ];
  if (key.includes('credit-notes'))
    return [
      'Conservar contrato v1',
      'Registro independiente del alta de NC en laboratorio. Mantener restricciones de origen y ambiente.',
    ];
  if (key.endsWith('/prepare-xml'))
    return [
      'Conservar contrato v1',
      'ApiOkResponse y POST 201 por defecto. El cliente acepta 2xx y comprueba identificador.',
    ];
  return [
    'Conservar contrato v1',
    'Mantener verbo, DTO y controles de empresa y ambiente. Sin diferencia de ruta detectada.',
  ];
}

function check(entries) {
  const inv = entries.filter((x) => x.inventori !== '—'),
    v1 = entries.filter((x) => x.v1 !== '—');
  assert.deepEqual(
    inv.map((x) => norm(x.key)).sort(),
    inventori()
      .map((x) => norm(x.key))
      .sort(),
  );
  assert.equal(inv.filter((x) => x.status === 'registrada').length, 42);
  assert.equal(v1.length, 13);
  assert.equal(v1.filter((x) => x.status === 'registrada').length, 10);
  assert.equal(v1.filter((x) => x.status === 'condicional STAG').length, 3);
  assert.equal(inv.filter((x) => x.v1 !== '—').length, 7);
  assert.equal(inv.filter((x) => x.v1 === '—').length, 35);
  for (const suffix of Object.keys(lookups)) {
    const row = inv.find((x) => x.key.endsWith('/' + suffix));
    assert.match(row.permissions, /^FE invoices:read \| TE tickets:read /);
  }
  assert.equal(entries.filter((x) => x.v2 !== '—' && x.status === 'sin montar').length, 38);
}

function inventoryFor(expected, used) {
  verified('v1-http.ts');
  const calls = [...inventori(), ...v2('onboarding-http.ts'), ...v2('lab-http.ts')];
  const byKey = new Map([...expected.keys()].map((key) => [norm(key), key]));
  assert.equal(byKey.size, 162);
  const missing = calls.filter((x) => !byKey.has(norm(x.key)));
  assert.deepEqual(missing, [], 'Llamadas sin contraparte: ' + JSON.stringify(missing));
  const entries = [];
  function row(key, status, scope) {
    const matches = calls.filter((c) => norm(c.key) === norm(key));
    const inv = matches.find((x) => x.origin === 'Inventori v1');
    const onboarding = matches.filter((x) => x.origin !== 'Inventori v1');
    const v1 = used.get(key) || '—';
    const inventori = inv?.name || '—';
    const v2 =
      onboarding.map((c) => c.name + (c.variant ? '(' + c.variant + ')' : '')).join(' | ') || '—';
    const sources = new Set(matches.map((x) => x.source));
    if (v1 !== '—') sources.add('apps/api/src/billing/v1-http.ts#' + v1);
    const permissions = effective(key, scope);
    entries.push({ key, status, v1, inventori, v2, permissions });
    return [
      inventori,
      v2,
      [...sources].join(' | ') || '—',
      permissions,
      ...(sources.size ? treatment(key, status) : ['—', '—']),
    ];
  }
  function verify() {
    check(entries);
    const shared = entries.findIndex((x) => x.v1 !== '—' && x.inventori !== '—');
    assert.throws(
      () => check(entries.map((r, i) => (i === shared ? { ...r, inventori: '—' } : r))),
      assert.AssertionError,
    );
    for (const suffix of Object.keys(lookups)) {
      const bad = [
        '',
        'FE tickets:read | TE invoices:read ',
        'FE invoices:read ',
        'TE tickets:read ',
      ];
      for (const permissions of bad)
        assert.throws(
          () =>
            check(entries.map((r) => (r.key.endsWith('/' + suffix) ? { ...r, permissions } : r))),
          assert.AssertionError,
        );
    }
    console.log({
      inventori: 42,
      shared: 7,
      exclusive: 35,
      onboarding: 18,
      labMethods: 19,
      labVariants: 22,
      labRoutes: 20,
      unmatched: missing.length,
      negativeTests: 9,
    });
  }
  return { row, verify };
}
module.exports = { inventoryFor };
