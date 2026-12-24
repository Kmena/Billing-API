// Create only once. The local Compose volume and this file form a pair.
const { randomBytes } = require('node:crypto');
const { writeFileSync } = require('node:fs');
const { join } = require('node:path');
const password = () => randomBytes(32).toString('hex');
const lab = password();
const file = join(__dirname, '..', '.env.qubix.local');
writeFileSync(file, [
  'QX_ADMIN_PASSWORD=' + password(),
  'QX_LAB_PASSWORD=' + lab,
  'DATABASE_URL=postgresql://qx_lab:' + lab + '@127.0.0.1:55482/qx_billing_lab',
  '',
].join('\n'), { flag: 'wx', mode: 0o600 });
console.log('Created local credentials for Qx-Suite. Keep .env.qubix.local private.');
