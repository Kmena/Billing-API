'use strict';
// The same manifest, application, guards, filters and HTTP prefixes used in 01.
const { boot } = require('/app/scripts/qq01/reference.cjs');
const database = JSON.parse(process.env.SETTINGS);
delete process.env.SETTINGS;
boot(false, database)
  .then(({ app }) => app.listen(3000, '0.0.0.0'))
  .catch((err) => {
    console.error('Cannot boot reference', err.name, err.code || '');
    process.exitCode = 1;
  });
