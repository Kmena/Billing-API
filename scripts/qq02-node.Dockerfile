# QQ 02 reference only. Build at the root of the qubix/billing worktree.
FROM node:24-bookworm@sha256:94e2ee3f505eff24c7ce2b866a6df9285f9652c42c9beefd1070ec3effc13e1f
WORKDIR /app
ENV PRISMA_HIDE_UPDATE_MESSAGE=1 CHECKPOINT_DISABLE=1
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY prisma/ ./prisma/
RUN node node_modules/prisma/build/index.js generate --schema=prisma/schema.prisma \
    && node -e "require('argon2'); require('@prisma/client')"
COPY tsconfig*.json ./
COPY src/ ./src/
COPY test/ ./test/
USER node
RUN test ! -e /app/.env.qubix.local && test ! -e /app/storage \
    && NODE_ENV=test DATABASE_URL=postgresql://blocked@127.0.0.1:1/never_connect \
       USE_REAL_HACIENDA=false EMAIL_USE_REAL=false SECRET_PROVIDER=env \
       node -r ts-node/register/transpile-only -e "process.env.JWT_SECRET = process.env.LOCAL_STORAGE_SECRET = require('node:crypto').randomBytes(48).toString('hex'); require('./src/app.module'); console.log(process.version, 'AppModule loaded')"
CMD ["node", "--version"]
