// Generated from rf01.openapi.json SHA-256 e3b6a49e733ce31005a418eb6ba58dc8635757c6e4a084b0f797fa49524fc303
const endpoints = ["http://cl01-proxy:8080","http://billing-api:3000"];
const operations = {
  "createTicket": {
    "method": "POST",
    "path": "/api/v1/companies/{companyId}/fiscal-documents/SANDBOX/tickets",
    "params": [
      [
        "companyId",
        "path",
        true,
        null
      ],
      [
        "X-Correlation-Id",
        "header",
        false,
        null
      ],
      [
        "Idempotency-Key",
        "header",
        true,
        null
      ]
    ],
    "body": "Ticket"
  },
  "createTicketShort": {
    "method": "POST",
    "path": "/api/v1/tickets",
    "params": [
      [
        "X-Correlation-Id",
        "header",
        false,
        null
      ],
      [
        "Idempotency-Key",
        "header",
        true,
        null
      ]
    ],
    "body": "TicketAlias"
  },
  "ticketIdentity": {
    "method": "GET",
    "path": "/api/v1/companies/{companyId}/fiscal-documents/SANDBOX/identity-by-idempotency",
    "params": [
      [
        "companyId",
        "path",
        true,
        null
      ],
      [
        "X-Correlation-Id",
        "header",
        false,
        null
      ],
      [
        "operation",
        "query",
        true,
        "fiscal-document.create.ticket"
      ],
      [
        "idempotencyKey",
        "query",
        true,
        null
      ],
      [
        "requestHash",
        "query",
        true,
        null
      ]
    ]
  },
  "ticketEvidence": {
    "method": "POST",
    "path": "/api/v1/companies/{companyId}/fiscal-documents/SANDBOX/identity-by-fiscal-evidence",
    "params": [
      [
        "companyId",
        "path",
        true,
        null
      ],
      [
        "X-Correlation-Id",
        "header",
        false,
        null
      ]
    ],
    "body": "Evidence"
  },
  "reconcileMessage": {
    "method": "POST",
    "path": "/api/v1/companies/{companyId}/fiscal-documents/SANDBOX/receiver-messages/{operationId}/submission/reconcile",
    "params": [
      [
        "companyId",
        "path",
        true,
        null
      ],
      [
        "operationId",
        "path",
        true,
        null
      ],
      [
        "X-Correlation-Id",
        "header",
        false,
        null
      ],
      [
        "X-Review-Reason",
        "header",
        false,
        null
      ]
    ]
  }
};
const evidence = {"operation":"fiscal-document.create.ticket","equivalenceContractVersion":"fiscal-payload-equivalence.v1"};
export function billingLab({ baseURL, apiKey }) {
  if (!endpoints.includes(baseURL) || typeof apiKey !== 'string' || !apiKey) throw Error('INVALID_LAB_CONFIGURATION');
  return Object.fromEntries(Object.entries(operations).map(([name, def]) => [name, async args => {
    let path = def.path;
    const params = new URLSearchParams();
    const headers = { 'X-API-Key':apiKey };
    for (const [field, location, required, fixed] of def.params) {
      const key = { 'Idempotency-Key':'key', idempotencyKey:'key', 'X-Review-Reason':'reason',
        'X-Correlation-Id':'correlationId' }[field] ?? field;
      const value = fixed ?? args[key] ?? (key === 'correlationId' ? crypto.randomUUID() : undefined);
      if (value == null && !required) continue;
      if (typeof value !== 'string') throw Error('INVALID_ARGUMENT_' + field);
      if (location === 'path') {
        if (!/^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(value)) throw Error('INVALID_UUID');
        path = path.replace('{' + field + '}', value);
      } else if (location === 'query') params.set(field,value);
      else headers[field] = value;
    }
    if (params.size) path += '?' + params;
    let body;
    if (def.body) {
      headers['Content-Type']='application/json';
      body = JSON.stringify(def.body === 'Evidence' ? { ...evidence,
        idempotencyKey:args.key, fiscalPayload:args.body } : args.body);
    }
    const response = await fetch(baseURL + path, { method:def.method, headers, body,
      redirect:'error', signal:AbortSignal.timeout(30000) });
    const raw = await response.text();
    let result;
    try { result = JSON.parse(raw); }
    catch { result = null; } // Never echo unstructured transport diagnostics.
    return { status:response.status, body:result, correlationId:response.headers.get('x-correlation-id') };
  }]));
}
