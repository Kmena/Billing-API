'use strict';
// This synthetic POST backend is never started alongside the read pilot.
const http = require('node:http');
const { Client } = require('pg');
const settings = JSON.parse(process.env.SETTINGS);
const db = new Client({ connectionString: settings.BILLING_TEST_DATABASE_URL });
const xml = Buffer.from('<xml>' + 'x'.repeat(1048565) + '</xml>').toString('base64');
db.connect().then(() =>
  http
    .createServer(async (req, res) => {
      const bad = () => res.writeHead(400).end();
      try {
        if (
          req.method !== 'POST' ||
          req.url !== '/synthetic' ||
          req.headers['x-api-key'] !== 'pilot-private-key' ||
          req.headers['x-correlation-id'] !== 'pilot-private-correlation' ||
          req.headers['content-type'] !== 'application/json' ||
          !req.headers['idempotency-key']
        )
          return bad();
        const chunks = [];
        for await (const part of req) chunks.push(part);
        const raw = Buffer.concat(chunks);
        const json = JSON.parse(raw);
        if (raw.length !== 3 * 1024 * 1024 || json.invoice !== xml || json.answer !== xml)
          return bad();
        const result = await db.query(
          'INSERT INTO transport_probe (id) VALUES ($1) ON CONFLICT (id) DO UPDATE SET attempts=transport_probe.attempts+1 RETURNING attempts',
          [req.headers['idempotency-key']],
        );
        if (result.rows[0].attempts === 1) {
          if (req.headers['x-probe'] === 'timeout')
            await new Promise((resolve) => setTimeout(resolve, 5500));
          else process.exit(42);
        }
        res.writeHead(200).end();
      } catch {
        res.writeHead(500).end();
      }
    })
    .listen(3000, '0.0.0.0'),
);
