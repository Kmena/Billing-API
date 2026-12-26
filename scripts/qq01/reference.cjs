'use strict';
// The reference is read-only. Each configuration runs in a fresh Node process.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const qqRoot = path.resolve(__dirname, '../../..');
const read = (file) => fs.readFileSync(path.join(qqRoot, file), 'utf8');
const root = read('.qubix/state.md').match(/baseline_root: "([^"]+)"/)[1];
const fromRoot = require('node:module').createRequire(path.join(root, 'package.json'));
const ts = fromRoot('typescript');
const manifest = JSON.parse(read('graphify-out/manifest.json'));
assert.equal(manifest.commit, 'ce9a74c209f3e60d94240d541c0cb61366b95dc6');
for (const [file, hash] of Object.entries(manifest.sha256)) {
  const bytes = fs.readFileSync(path.join(root, file));
  assert.equal(require('node:crypto').createHash('sha256').update(bytes).digest('hex'), hash, file);
}

async function boot(notes, database, { durableQueue = false } = {}) {
  const keep =
    /^(PATH|TEMP|TMP|SYSTEMROOT|WINDIR|USERPROFILE|COMSPEC|PATHEXT|HOMEDRIVE|HOMEPATH)$/i;
  for (const key of Object.keys(process.env)) if (!keep.test(key)) delete process.env[key];
  const secrets = require('node:crypto').randomBytes(48).toString('hex');
  Object.assign(process.env, database, {
    NODE_ENV: 'test',
    JWT_SECRET: secrets,
    LOCAL_STORAGE_SECRET: secrets,
    SECRET_PROVIDER: 'env',
    USE_REAL_HACIENDA: 'false',
    EMAIL_USE_REAL: 'false',
    FISCAL_WORKER_ENABLE_IN_TESTS: 'false',
    CORRECTIVE_NOTES_STAG_ENABLED: String(notes),
    DATABASE_URL:
      database?.BILLING_TEST_DATABASE_URL || 'postgresql://blocked@127.0.0.1:1/never_connect',
    FISCAL_E2E_HACIENDA_SECRET: 'disposable-test-sentinel',
  });
  fromRoot('ts-node').register({
    project: path.join(root, 'tsconfig.json'),
    transpileOnly: true,
    compilerOptions: { moduleResolution: 'node', module: 'commonjs' },
  });
  fromRoot('reflect-metadata');
  const storage = fromRoot(
    './src/infrastructure/storage/test-storage-safety',
  ).provisionDisposableTestStorage();
  process.once('exit', () => storage.dispose());
  if (database) {
    const guarded = await fromRoot('./test/helpers/guarded-test-prisma').createGuardedTestPrisma();
    await guarded.prisma.$disconnect();
  }
  const { Test } = fromRoot('@nestjs/testing');
  const { AppModule } = fromRoot('./src/app.module');
  const { PrismaService } = fromRoot('./src/infrastructure/database/prisma.service');
  const { configureApiPrefixes } = fromRoot('./src/bootstrap/api-prefix');
  const { GlobalExceptionFilter } = fromRoot('./src/api/filters/global-exception.filter');
  const { ValidationPipe } = fromRoot('@nestjs/common');
  const builder = Test.createTestingModule({ imports: [AppModule] });
  if (durableQueue) {
    // QQ09 needs the real adapter in the guarded test database, without
    // enabling external STAG invoicing or the Node consumer.
    assert(database && !notes && process.env.NODE_ENV === 'test');
    const { JOB_QUEUE } = fromRoot('./src/infrastructure/queue/ports/job-queue.port');
    const { PgBossJobQueue } = fromRoot(
      './src/infrastructure/queue/adapters/pgboss-job-queue.adapter',
    );
    builder.overrideProvider(JOB_QUEUE).useClass(PgBossJobQueue);
  }
  if (!database) builder.overrideProvider(PrismaService).useValue({});
  const module = await builder.compile();
  const app = module.createNestApplication({ logger: false });
  configureApiPrefixes(app);
  app.useGlobalFilters(new GlobalExceptionFilter('test'));
  app.useGlobalPipes(
    new ValidationPipe({ whitelist: true, forbidNonWhitelisted: true, transform: true }),
  );
  const interceptors = ['correlation-id', 'tenant-context', 'audit'].map((name) => {
    const exports = fromRoot('./src/api/interceptors/' + name + '.interceptor');
    return app.get(Object.values(exports).find((x) => x.name?.endsWith('Interceptor')));
  });
  app.useGlobalInterceptors(...interceptors);
  await app.init();
  return { app, prisma: app.get(PrismaService) };
}
module.exports = { boot, read, root, fromRoot, qqRoot, manifest, ts };
