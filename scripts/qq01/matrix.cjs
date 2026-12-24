'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { boot, read, root, ts, manifest } = require('./reference.cjs');
const squash = (s) => s.replace(/\s+/g, ' ').trim();
const decorators = (n) =>
  (ts.getDecorators(n) || []).map((d) => d.expression).filter(ts.isCallExpression);
const arg = (d) => d.arguments[0]?.text || '';
const rows = read('graphify-out/rutas.csv')
  .trim()
  .split(/\r?\n/)
  .slice(1)
  .map((row) => row.split(/,(?=(?:[^"]*"[^"]*")*[^"]*$)/).map((s) => s.replace(/^"|"$/g, '')));
const expected = new Map(
  rows.map(([status, verb, url, ...rest]) => [verb + ' ' + url, [status, ...rest]]),
);
assert.equal(expected.size, 162);

// Check calls made by the actual HTTP client, including dynamically built NC paths.
function consumers() {
  const client =
    process.env.QQ01_CLIENT ||
    read('graphify-out/LEEME.md').match(/\[cliente 3082\]\(([^)]+)\)/)[1];
  const source = fs.readFileSync(client, 'utf8');
  const ast = ts.createSourceFile(client, source, ts.ScriptTarget.Latest, true);
  const notes = source.match(/return `([^\x60]+credit-notes)\$\{suffix\}/)[1];
  const found = new Map();
  function visit(node) {
    if (ts.isMethodDeclaration(node)) {
      const body = node.body.getText();
      const method = body.match(/this\.send\('(POST|GET|PUT|PATCH|DELETE)'/);
      const literal = body.match(/`(\/api\/v1\/[^\x60]*)`/);
      const note = body.match(/this\.notePath\(companyId, [`']([^`']*)/);
      if (!method && !body.includes('await fetch(new URL(')) return;
      if (node.name.text === 'send') return;
      const route = (note ? notes + note[1] : literal[1])
        .replaceAll('${companyId}', ':companyId')
        .replaceAll('${id}', ':id')
        .replaceAll('${signed.id}', ':artifactId')
        .replace('/SANDBOX/', '/:environment/');
      const key = (method?.[1] || 'GET') + ' ' + route;
      assert(expected.has(key), key);
      found.set(key, node.name.text);
    }
    ts.forEachChild(node, visit);
  }
  visit(ast);
  assert.equal(found.size, 13);
  return found;
}

const config = ts.readConfigFile(path.join(root, 'tsconfig.json'), ts.sys.readFile);
const options = ts.convertCompilerOptionsFromJson(config.config.compilerOptions, root).options;
const sources = Object.keys(manifest.sha256)
  .filter((x) => x.endsWith('.ts'))
  .map((x) => path.resolve(root, x));
const program = ts.createProgram(sources, options);
const checker = program.getTypeChecker();
const files = new Set(sources.map((x) => x.toLowerCase()));
const own = (d) => d && files.has(path.resolve(d.getSourceFile().fileName).toLowerCase());
function fields(type, depth = 0) {
  if (!type || depth >= 3) return '';
  const current = checker.getNonNullableType(type);
  if (checker.isArrayType(current)) {
    const item = current.typeArguments[0];
    return '[' + (fields(item, depth) || checker.typeToString(item)) + ']';
  }
  const attrs = [];
  for (const prop of current.getProperties()) {
    const def = prop.valueDeclaration;
    if (!own(def) || (!ts.isPropertyDeclaration(def) && !ts.isPropertySignature(def))) continue;
    const optional =
      def.questionToken || decorators(def).some((d) => d.expression.getText() === 'IsOptional');
    const children = fields(checker.getTypeOfSymbolAtLocation(prop, def), depth + 1);
    attrs.push(
      prop.name + (optional ? '?' : '') + ':' + (children || def.type?.getText() || 'inferido'),
    );
  }
  return attrs.length ? '{' + attrs.join(', ') + '}' : '';
}

function details(method, guards, verb, url) {
  const input = [];
  for (const p of method.parameters)
    for (const d of decorators(p)) {
      const source = d.expression.getText();
      if (!['Headers', 'Param', 'Body', 'Query', 'UploadedFile', 'UploadedFiles'].includes(source))
        continue;
      const type = checker.getTypeAtLocation(p);
      input.push(
        source +
          ' ' +
          (arg(d) || p.name.getText()) +
          ' ' +
          (fields(type) || squash(p.type?.getText() || 'inferido')),
      );
    }
  const codes = new Set(),
    calls = new Set(),
    seen = new Set(),
    effects = new Set();
  if (input.length) codes.add('400 formato');
  if (guards) codes.add('401/403 acceso');
  if (guards.includes('Throttler')) codes.add('429 límite');
  if (url.startsWith('/api/v2/')) codes.add('404 sin montar');
  if (url.startsWith('/api/v1/lab/')) codes.add('404 módulo apagado');
  const response =
    decorators(method)
      .find((d) => d.expression.getText() === 'HttpCode')
      ?.arguments[0]?.getText() || (verb === 'POST' ? '201' : '200');
  function inspect(m, depth) {
    if (!own(m) || !m.body || seen.has(m) || depth > 5) return;
    seen.add(m);
    function visit(n) {
      if (ts.isNewExpression(n) && /Exception$/.test(n.expression.getText())) {
        const code = n.arguments?.[0]?.getText().match(/code:\s*'([A-Z0-9_]+)'/)?.[1];
        codes.add(code || n.expression.getText());
      }
      if (ts.isCallExpression(n) && ts.isPropertyAccessExpression(n.expression)) {
        const expr = n.expression.getText();
        if (depth === 0 && expr.startsWith('this.')) calls.add(expr.slice(5));
        if (
          /\.(create|createMany|update|updateMany|delete|deleteMany|upsert|publish|record|save|upload|download|sign|submitSignedDocument|validateCredentials|setSecret|getSecret)$/.test(
            expr,
          )
        )
          effects.add(expr.split('.').slice(-2).join('.'));
        const target = checker.getResolvedSignature(n)?.declaration;
        if (own(target) && ts.isMethodDeclaration(target)) inspect(target, depth + 1);
      }
      ts.forEachChild(n, visit);
    }
    visit(m.body);
  }
  inspect(method, 0);
  if (/\/(invoices|tickets|credit-notes|debit-notes)$/.test(url) && verb === 'POST')
    effects.add('reserva identidad y consecutivo');
  if (url.endsWith('/prepare-xml')) effects.add('genera, firma, valida y conserva XML');
  if (url.endsWith('/submit')) effects.add('registra envío y trabajo');
  if (url.endsWith('/reconcile')) effects.add('solicita conciliación');
  if (url.endsWith('/dispose-unsent')) effects.add('descarte condicionado');
  if (url.endsWith('/callback')) effects.add('conciliación si procede');
  if (verb === 'GET') effects.add('consulta');
  return [
    input.join(' | ') || 'sin parámetros explícitos',
    response,
    [...codes].sort().join(' | ') || 'filtro global',
    [...calls].join(' | ') || method.name.text,
    [...effects].sort().join(' | ') || method.name.text,
  ];
}

function matrix() {
  const used = consumers();
  const inventory = require('./consumers.cjs').inventoryFor(expected, used);
  const out = [
    [
      'registro',
      'método y ruta',
      'cliente 3082',
      'controlador',
      'acceso',
      'scopes',
      'entrada y DTO',
      'HTTP declarado',
      'errores posibles',
      'delegación',
      'efectos observables en código',
      'fuente',
      'Inventori v1',
      'Afiliaciones v2',
      'fuente del consumidor',
      'permisos efectivos del controlador y servicio',
      'destino',
      'discrepancia y resolución',
    ],
  ];
  for (const [key, [status, g1, g2, scope, controller, file, line]] of expected) {
    const [verb, url] = key.split(' ');
    const ast = program.getSourceFile(path.resolve(root, file));
    const cls = ast.statements.find((s) => ts.isClassDeclaration(s) && s.name?.text === controller);
    const m = cls.members.find(
      (n) =>
        ts.isMethodDeclaration(n) &&
        decorators(n).some(
          (d) =>
            ast.getLineAndCharacterOfPosition(d.getStart()).line + 1 === Number(line) &&
            d.expression.getText().toUpperCase() === verb,
        ),
    );
    assert(m, key);
    const guards = [g1, g2].filter(Boolean).join(', ');
    const declared =
      decorators(m).find((d) => d.expression.getText() === 'ConsumerV2RequiredScope')?.arguments[0]
        .text || scope;
    out.push([
      status,
      key,
      used.get(key) || '—',
      controller + '.' + m.name.text,
      guards || 'sin guarda declarada',
      declared,
      ...details(m, guards, verb, url),
      file + '#L' + line,
      ...inventory.row(key, status, declared),
    ]);
  }
  inventory.verify();
  const snapshot =
    out
      .map((row) => row.map((v) => '"' + squash(v).replaceAll('"', '""') + '"').join(','))
      .join('\n') + '\n';
  const file = path.join(__dirname, 'contracts.csv');
  if (process.argv.includes('--save')) fs.writeFileSync(file, snapshot);
  else
    assert(
      fs.readFileSync(file, 'utf8').replaceAll('\r\n', '\n') === snapshot,
      'contracts.csv drift',
    );
  console.log({ rows: out.length - 1, consumerOperations: used.size });
}

async function runtime(notes) {
  const { app } = await boot(notes);
  try {
    const layers = app.getHttpAdapter().getInstance()._router.stack;
    const routes = layers
      .filter((l) => l.route)
      .flatMap((l) =>
        Object.keys(l.route.methods).map((method) => method.toUpperCase() + ' ' + l.route.path),
      );
    const want = [...expected]
      .filter(([, [status]]) => status === 'registrada' || (notes && status === 'condicional STAG'))
      .map(([key]) => key);
    assert.deepEqual(routes.sort(), want.sort());
    console.log({ notes, express: routes.length, absent: expected.size - routes.length });
  } finally {
    await app.close();
  }
}
if (process.argv.includes('--runtime'))
  runtime(process.argv.includes('--notes')).catch((e) => {
    console.error(e);
    process.exitCode = 1;
  });
else matrix();
