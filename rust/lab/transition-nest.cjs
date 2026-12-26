'use strict';
const { boot } = require('/app/scripts/qq01/reference.cjs');
const { copyFileSync, readdirSync, constants } = require('node:fs');
const { join } = require('node:path');
const database = JSON.parse(process.env.SETTINGS);
delete process.env.SETTINGS;

boot(false, database, { durableQueue: true })
  .then(async ({ app }) => {
    console.log('reference initialized');
    // Each Nest boot has its own safety marker. Import immutable objects
    // from the read-only volume without replacing that marker or any file.
    const root = process.env.LOCAL_STORAGE_PATH;
    for (const item of readdirSync('/qx-store', { withFileTypes: true })) {
      if (!item.isFile() || item.name.startsWith('.')) throw Error('Invalid evidence');
      copyFileSync(join('/qx-store', item.name), join(root, item.name), constants.COPYFILE_EXCL);
    }
    await app.listen(3002, '127.0.0.1');
    process.once('SIGTERM', async () => {
      await app.close();
      process.exit(0);
    });
    console.log('reference ready');
  })
  .catch((err) => {
    console.error('Cannot boot reference', err.name, err.code || '');
    process.exit(1);
  });
