'use strict';
// Isolated control plane only. No ports are published. Both containers
// share the ephemeral network namespace, including the simulator loopback.
const assert = require('node:assert/strict');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const { execFileSync } = require('node:child_process');
const { fromRoot } = require('../../scripts/qq01/reference.cjs');
const container = 'qx-delivery-' + randomUUID();
const proxy = container + '-proxy';
const docker = (...args) => execFileSync('docker', args, { encoding: 'utf8', timeout: 30000 });
const name = 'fiscal-documents.submit-to-hacienda';

const adoption = require('node:fs').readFileSync(path.join(__dirname,'adopt.sql'),'utf8');

async function handoff(lab, db, { actor, orders }) {
  const url = lab.BILLING_TEST_DATABASE_URL;
  const { PgBossJobQueue } = fromRoot('./src/infrastructure/queue/adapters/pgboss-job-queue.adapter');
  const { SubmitFiscalDocumentService } = fromRoot('./src/modules/fiscal-documents/application/submission/submit-fiscal-document.service');
  const prisma = new (fromRoot('@prisma/client').PrismaClient)({datasources: {db: {url}}});
  const original = new PgBossJobQueue({ get: () => url });
  await original.onModuleInit();
  const pending = new Map();
  try {
    const request = new SubmitFiscalDocumentService(prisma,{record() {}},original);
    for (const order of orders) {
      const reply = await request.execute({
        tenantId:'11111111-0000-4000-a000-000000000001',companyId:'aaaaaaaa-0000-4000-a000-000000000001',
        environment:'SANDBOX',documentType:'INVOICE',documentId:order.doc,apiKeyId:actor,scopes:['invoices:write']
      });
      assert.equal(reply.status,'QUEUED');
      pending.set(reply.submissionId, order);
    }
  } finally {
    await original.onModuleDestroy();
    await prisma.$disconnect();
  }
  // Synthetic history in our own submissions only. Both consumers and
  // admissions are paused until the transaction has been checked.
  for (const [sid, order] of pending) {
    if (order.scenario === 'vd-adopt') {
      await db.query(`UPDATE fiscal_submissions SET created_at=timezone('UTC',now()-interval '20 seconds'),
        next_attempt_at=timezone('UTC',now()+interval '1 hour') WHERE id=$1`,[sid]);
    }
    if (order.scenario === 'vb-age') {
      await db.query(`UPDATE fiscal_submissions SET created_at=timezone('UTC',now()-interval '20 seconds'),
        next_attempt_at=timezone('UTC',now()-interval '10 seconds') WHERE id=$1`,[sid]);
    }
    if (order.scenario === 'vb-ack') {
      await db.query(`UPDATE fiscal_submissions SET status='ACKNOWLEDGED',attempt_count=1,
        first_submitted_at=timezone('UTC',now()),provider_location='/recepcion/'||clave WHERE id=$1`,[sid]);
    }
    if (order.scenario === 'vb-history') {
      await db.query(`UPDATE fiscal_submissions SET status='POST_OUTCOME_UNKNOWN',attempt_count=1,
        reconciliation_attempt_count=2,first_submitted_at=timezone('UTC',now()),
        next_attempt_at=timezone('UTC',now()+interval '2 seconds') WHERE id=$1`,[sid]);
    }
  }
  const boss = new (fromRoot('pg-boss'))({connectionString:url, schema:'pgboss'});
  await boss.start();
  const size = orders.length;
  const connection = {db:{executeSql:(q,v)=>db.query(q,v)}};
  const checkCounts = async (step, expected) => {
    const remaining = await boss.getQueueSize(name);
    const cursors = await db.query('SELECT id FROM fiscal_jobs WHERE submission_id=ANY($1::uuid[])',[[...pending.keys()]]);
    assert.equal(remaining,expected);
    assert.equal(cursors.rowCount,size-expected);
    console.log('VB',step,'pg-boss pending',remaining,'Rust cursors',cursors.rowCount);
  };
  try {
    await checkCounts('before',size);
    for (const step of ['invalid','rollback','commit']) {
      await db.query('BEGIN');
      try {
        const jobs = await boss.fetch(name,{...connection,includeMetadata:true,batchSize:size,ignoreStartAfter:true});
        assert.equal(jobs.length,size);
        for (const job of jobs) {
          const sid=job.data.submissionId;
          const order=pending.get(sid);
          assert(order && job.startAfter instanceof Date);
          order.job ??= job.id;
          assert.equal(job.id,order.job);
          order.startAfter = job.startAfter;
          const inputs=[job.id,sid,actor,job.startAfter];
          const p=order.policy;
          if (step==='invalid') {
            for (const invalid of [null, {}, {...p,single:'yes'}, {...p,QUERY:0}, {...p,CONCURRENCY:17},
              {...p,LEASE:1.5}, {...p,TOKEN:'4'}, {...p,CAP_MS:50,DELAY_MS:100}, {...p,AGE:undefined}]) {
              assert.equal((await db.query(adoption,[...inputs,invalid])).rowCount,0);
            }
            continue;
          }
          // No successful insertion means no completion, even if other
          // orders in this same batch have already been transferred.
          const params=[...inputs,p];
          assert.equal((await db.query(adoption,params)).rowCount,1);
          assert.equal((await db.query(adoption,params)).rowCount,0);
          const result=await boss.complete(name,job.id,{transferred:true},connection);
          assert.equal(result.affected,1);
        }
        await db.query(step==='commit'?'COMMIT':'ROLLBACK');
      } catch (err) {await db.query('ROLLBACK');throw err;}
      await checkCounts(step,step==='commit'?0:size);
    }
    for (const [sid,order] of pending) {
      const result=await db.query(`SELECT j.policy,j.continuation,j.uncertain,j.acknowledged,j.import_posts,j.import_queries
        FROM fiscal_jobs j JOIN fiscal_submissions s ON s.id=j.submission_id
        WHERE j.submission_id=$1 AND j.legacy_job=$2 AND j.actor_id=$3 AND j.correlation_id=$4
          AND s.fiscal_document_id=$4 AND j.created_at=s.created_at AT TIME ZONE 'UTC'
          AND j.run_at>=greatest(s.next_attempt_at AT TIME ZONE 'UTC',$5::timestamptz)
          AND j.location IS NOT DISTINCT FROM s.provider_location
          AND j.phase='TOKEN' AND j.owner_id IS NULL AND j.lease_version=0
          AND j.import_posts=s.attempt_count AND j.post_count=s.attempt_count
          AND j.import_queries=s.reconciliation_attempt_count AND j.query_count=s.reconciliation_attempt_count
          AND NOT EXISTS (SELECT FROM fiscal_attempts a WHERE a.job_id=j.id)`,
        [sid,order.job,actor,order.doc,order.startAfter]);
      assert.equal(result.rowCount,1);
      const uncertain=order.scenario==='vb-history';
      const acknowledged=order.scenario==='vb-ack';
      assert.deepEqual(result.rows[0],{
        policy:order.policy,continuation:uncertain||acknowledged?'QUERY':'VALIDATE',uncertain,acknowledged,
        import_posts:uncertain||acknowledged?1:0,import_queries:uncertain?2:0
      });
      console.log('VB before worker',order.scenario,'identity, dates, policy and imported attempts matched');
    }
  }finally{await boss.stop()}
}

async function exercise(lab,run){
  const db=new (fromRoot('pg').Client)({connectionString:lab.BILLING_TEST_DATABASE_URL});
  await db.connect();
  let started=false,failure;
  try{
    const marker=await db.query("SELECT FROM billing_test_safety.marker WHERE database_name=current_database() AND role_name=current_user AND expires_at>now() AND run_token_hash=encode(sha256(convert_to($1,'UTF8')),'hex')",[lab.BILLING_TEST_RUN_TOKEN]);
    assert.equal(marker.rowCount,1);
    await db.query('LISTEN qx_action');
    db.on('notification',async ({payload})=>{
      try{
        const request=JSON.parse(payload);
        switch(request.action){
          case 'start':{
            docker('run','-d','--rm','--name',proxy,'--network','container:'+container,'-v',path.resolve(__dirname,'..')+':/src:ro',
              'nginx:stable-alpine','sh','-ec',"sed 's/billing-api:3000/127.0.0.1:3001/' /src/delivery.conf >/tmp/qx.conf && nginx -t -c /tmp/qx.conf && exec nginx -c /tmp/qx.conf -g 'daemon off;'");
            started=true;
            const config=docker('exec',proxy,'nginx','-T','-c','/tmp/qx.conf');
            for(const directive of ['proxy_next_upstream off','proxy_cache off','client_max_body_size 3m','proxy_read_timeout 5s','proxy_pass http://127.0.0.1:3001'])assert(config.includes(directive));
            assert(config.includes('proxy_read_timeout 60s'));
            console.log('07-F nginx -t/-T, 3m, read 5s (prepare-xml 60s), connect 1s, proxy_next_upstream off, cache off');
            break;
          }
          case 'reload':docker('exec',proxy,'nginx','-s','reload','-c','/tmp/qx.conf');break;
          case 'stop':docker('stop',proxy);started=false;break;
          case 'legacy':await handoff(lab,db,request);break;
          default:throw Error('Unknown test action');
        }
        await db.query("NOTIFY qx_result, 'ok'");
      }catch(err){
        failure=err;
        console.error('07 fixture',err.name,err.code||'',err.stack?.split('\n').find(s=>s.includes('delivery.cjs')));
        await db.query("NOTIFY qx_result, 'failed'");
      }
    });
    const result=await run();
    if(failure)result.status=1;
    return result;
  }finally{
    if(started){console.log(docker('logs',proxy).trim().split('\n').slice(-6).join('\n'));docker('stop',proxy);}
    await db.end();
  }
}
module.exports={container,exercise};
