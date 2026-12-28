import { strict as assert } from 'node:assert';
import { readFileSync } from 'node:fs';
import { billingLab } from './rf01-client.mjs';
const read = path => readFileSync(new URL(path,import.meta.url),'utf8');
const config = read('../delivery.conf');
const routes = [...config.matchAll(/location ~ (\S+) \{/g)].map(m=>new RegExp(m[1]));
const old = new RegExp(read('./transition.cjs').match(/location ~ (\S+) \{/)[1]);
assert.match(read('../proxy.inc'),/proxy_next_upstream off;/);
const original = 'aaaabbbb-cccc-dddd-eeee-1234567890ab';
for (const id of [original, original.toUpperCase(), 'AAAA'+original.slice(4)]) {
  const d='/api/v1/companies/'+id+'/fiscal-documents/SANDBOX/';
  const fe=d+'invoices/'+id;
  assert.ok(old.test(fe+'/artifacts/'+id+'/download'));
  for (const uri of ['/api/v1/tickets',d+'tickets',d+'tickets/'+id+'/submission',
    d+'tickets/'+id+'/artifacts/'+id+'/download',fe+'/dispose-unsent',
    d+'receiver-messages/'+id+'/submission/reconcile']) {
    assert.ok(!old.test(uri));
    assert.equal(routes.filter(r=>r.test(uri)).length,1);
  }
  for (const uri of [fe.replace('SANDBOX','PRODUCTION')+'/dispose-unsent',
    d+'tickets/'+id+'/dispose-unsent',d+'tickets/alien/submit',
    d.replace('SANDBOX','PRODUCTION')+'tickets','/api/v1/tickets/lab']) {
    assert.ok(!routes.some(r=>r.test(uri)));
  }
}
const calls = [];
globalThis.fetch = async (url, init) => {
  calls.push([new URL(url),init]);
  return new Response(JSON.stringify({error:{code:'SYNTHETIC'}}),{status:409,headers:{'x-correlation-id':original}});
};
assert.throws(()=>billingLab({baseURL:'http://outside.invalid',apiKey:'synthetic'}));
const api=billingLab({baseURL:'http://cl01-proxy:8080',apiKey:'synthetic'});
const arg={ companyId:original,key:'sim-te-'+original,requestHash:'a'.repeat(64),
  operationId:original,reason:'VERIFY_RECEIPT',body:{issuancePoint:{branchCode:'001',terminalCode:'00006'}} };
for (const method of ['createTicket','createTicketShort','ticketIdentity','ticketEvidence','reconcileMessage']) {
  const r=await api[method](arg);
  assert.equal(r.status,409);
  assert.equal(r.body.error.code,'SYNTHETIC');
  assert.equal(r.correlationId,original);
}
assert.equal(calls.length,5);
assert.ok(calls.every(([url,i])=>url.origin==='http://cl01-proxy:8080' && i.redirect==='error'));
assert.equal(calls[0][1].body, calls[1][1].body);
assert.deepEqual(JSON.parse(calls[1][1].body),arg.body);
assert.equal(calls[2][0].searchParams.get('operation'),'fiscal-document.create.ticket');
assert.deepEqual(JSON.parse(calls[3][1].body).fiscalPayload,arg.body);
assert.equal(calls[4][1].headers['X-Review-Reason'],'VERIFY_RECEIPT');
assert.equal(calls[4][1].body,undefined);
console.log('W2 LAB proxy grammar, generated operations, error envelope and no retry OK');
