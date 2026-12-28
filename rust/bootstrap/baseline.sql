-- RF-01 / PostgreSQL 15. Empty database only. Follow with SQLx.

-- 20250001000000_initial_foundation 58627ed15e6adbc9357055ce79416503ffa0bfb20b669b4ba3c27cbd585793a0
-- Migration: 001_initial_foundation
-- Billing Fase 0: Foundation
-- Creates all tables, ENUMs and indexes for Phase 0
-- ADR-009: event_class column included from the start

-- ─── ENUMS ──────────────────────────────────────────────────────────────────

CREATE TYPE "TenantStatus" AS ENUM ('ACTIVE', 'SUSPENDED', 'CANCELLED');
CREATE TYPE "TenantPlan" AS ENUM ('TRIAL', 'STARTER', 'PROFESSIONAL', 'ENTERPRISE');
CREATE TYPE "UserStatus" AS ENUM ('ACTIVE', 'INACTIVE', 'PENDING_VERIFICATION');
CREATE TYPE "UserRole" AS ENUM ('TENANT_ADMIN', 'MEMBER', 'READ_ONLY');
CREATE TYPE "CompanyStatus" AS ENUM ('ACTIVE', 'INACTIVE');
CREATE TYPE "IdentificationType" AS ENUM ('FISICA', 'JURIDICA', 'DIMEX', 'NITE');
CREATE TYPE "ApiKeyStatus" AS ENUM ('ACTIVE', 'REVOKED', 'EXPIRED');
CREATE TYPE "ApiKeyEnv" AS ENUM ('LIVE', 'TEST');
CREATE TYPE "EventClass" AS ENUM ('FISCAL_AUDIT', 'TECHNICAL', 'SECURITY');

-- ─── TENANTS ────────────────────────────────────────────────────────────────

CREATE TABLE "tenants" (
    "id"         UUID NOT NULL,
    "name"       VARCHAR(255) NOT NULL,
    "slug"       VARCHAR(100) NOT NULL,
    "status"     "TenantStatus" NOT NULL DEFAULT 'ACTIVE',
    "plan"       "TenantPlan" NOT NULL DEFAULT 'TRIAL',
    "metadata"   JSONB,
    "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT "tenants_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "tenants_slug_key" ON "tenants"("slug");

-- ─── COMPANIES ──────────────────────────────────────────────────────────────

CREATE TABLE "companies" (
    "id"                    UUID NOT NULL,
    "tenant_id"             UUID NOT NULL,
    "legal_name"            VARCHAR(255) NOT NULL,
    "trade_name"            VARCHAR(255),
    "identification_type"   "IdentificationType" NOT NULL,
    "identification_number" VARCHAR(20) NOT NULL,
    "status"                "CompanyStatus" NOT NULL DEFAULT 'ACTIVE',
    "created_at"            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updated_at"            TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT "companies_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "companies_tenant_id_identification_number_key"
    ON "companies"("tenant_id", "identification_number");

CREATE INDEX "companies_tenant_id_status_idx"
    ON "companies"("tenant_id", "status");

ALTER TABLE "companies"
    ADD CONSTRAINT "companies_tenant_id_fkey"
        FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── USERS ──────────────────────────────────────────────────────────────────

CREATE TABLE "users" (
    "id"            UUID NOT NULL,
    "tenant_id"     UUID NOT NULL,
    "email"         VARCHAR(255) NOT NULL,
    "password_hash" VARCHAR(255) NOT NULL,
    "first_name"    VARCHAR(100),
    "last_name"     VARCHAR(100),
    "role"          "UserRole" NOT NULL DEFAULT 'MEMBER',
    "status"        "UserStatus" NOT NULL DEFAULT 'ACTIVE',
    "last_login_at" TIMESTAMPTZ,
    "created_at"    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updated_at"    TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT "users_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "users_tenant_id_email_key"
    ON "users"("tenant_id", "email");

CREATE INDEX "users_tenant_id_status_idx"
    ON "users"("tenant_id", "status");

ALTER TABLE "users"
    ADD CONSTRAINT "users_tenant_id_fkey"
        FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── API KEYS ────────────────────────────────────────────────────────────────

CREATE TABLE "api_keys" (
    "id"          UUID NOT NULL,
    "tenant_id"   UUID NOT NULL,
    "name"        VARCHAR(255) NOT NULL,
    "environment" "ApiKeyEnv" NOT NULL DEFAULT 'LIVE',
    "key_prefix"  VARCHAR(16) NOT NULL,
    "key_hash"    VARCHAR(255) NOT NULL,
    "scopes"      TEXT[] NOT NULL DEFAULT '{}',
    "status"      "ApiKeyStatus" NOT NULL DEFAULT 'ACTIVE',
    "expires_at"  TIMESTAMPTZ,
    "last_used_at" TIMESTAMPTZ,
    "revoked_at"  TIMESTAMPTZ,
    "revoked_by"  UUID,
    "created_at"  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updated_at"  TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT "api_keys_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "api_keys_key_prefix_key"
    ON "api_keys"("key_prefix");

CREATE INDEX "api_keys_tenant_id_status_idx"
    ON "api_keys"("tenant_id", "status");

CREATE INDEX "api_keys_key_prefix_idx"
    ON "api_keys"("key_prefix");

ALTER TABLE "api_keys"
    ADD CONSTRAINT "api_keys_tenant_id_fkey"
        FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── API KEY ↔ COMPANY (N:M) ─────────────────────────────────────────────────

CREATE TABLE "api_key_companies" (
    "api_key_id"  UUID NOT NULL,
    "company_id"  UUID NOT NULL,

    CONSTRAINT "api_key_companies_pkey" PRIMARY KEY ("api_key_id", "company_id")
);

ALTER TABLE "api_key_companies"
    ADD CONSTRAINT "api_key_companies_api_key_id_fkey"
        FOREIGN KEY ("api_key_id") REFERENCES "api_keys"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;

ALTER TABLE "api_key_companies"
    ADD CONSTRAINT "api_key_companies_company_id_fkey"
        FOREIGN KEY ("company_id") REFERENCES "companies"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── REFRESH TOKENS ───────────────────────────────────────────────────────────────────────────────────────

CREATE TABLE "refresh_tokens" (
    "id"         UUID NOT NULL,
    "user_id"    UUID NOT NULL,
    "tenant_id"  UUID NOT NULL,
    "token_hash" VARCHAR(255) NOT NULL,
    "used"       BOOLEAN NOT NULL DEFAULT FALSE,
    "expires_at" TIMESTAMPTZ NOT NULL,
    "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT "refresh_tokens_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "refresh_tokens_token_hash_key"
    ON "refresh_tokens"("token_hash");

CREATE INDEX "refresh_tokens_user_id_idx"
    ON "refresh_tokens"("user_id");

CREATE INDEX "refresh_tokens_expires_at_idx"
    ON "refresh_tokens"("expires_at");

ALTER TABLE "refresh_tokens"
    ADD CONSTRAINT "refresh_tokens_user_id_fkey"
        FOREIGN KEY ("user_id") REFERENCES "users"("id")
        ON DELETE CASCADE ON UPDATE CASCADE;

-- ─── AUDIT LOGS (append-only) ────────────────────────────────────────────────
-- No UPDATE or DELETE triggers — enforced at application layer
-- ADR-009: event_class for three-level retention classification

CREATE TABLE "audit_logs" (
    "id"             UUID NOT NULL,
    "tenant_id"      UUID,
    "company_id"     UUID,
    "api_key_id"     UUID,
    "actor"          VARCHAR(255),
    "action"         VARCHAR(255) NOT NULL,
    "resource"       VARCHAR(255),
    "endpoint"       VARCHAR(500),
    "http_method"    VARCHAR(10),
    "status_code"    INTEGER,
    "ip_address"     VARCHAR(45),
    "correlation_id" VARCHAR(36),
    "duration_ms"    INTEGER,
    "event_class"    "EventClass" NOT NULL DEFAULT 'TECHNICAL',
    "metadata"       JSONB,
    "error_message"  TEXT,
    "created_at"     TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT "audit_logs_pkey" PRIMARY KEY ("id")
);

CREATE INDEX "audit_logs_tenant_id_created_at_idx"
    ON "audit_logs"("tenant_id", "created_at" DESC);

CREATE INDEX "audit_logs_correlation_id_idx"
    ON "audit_logs"("correlation_id");

CREATE INDEX "audit_logs_api_key_id_created_at_idx"
    ON "audit_logs"("api_key_id", "created_at" DESC);

CREATE INDEX "audit_logs_action_created_at_idx"
    ON "audit_logs"("action", "created_at" DESC);

CREATE INDEX "audit_logs_event_class_created_at_idx"
    ON "audit_logs"("event_class", "created_at" DESC);

ALTER TABLE "audit_logs"
    ADD CONSTRAINT "audit_logs_tenant_id_fkey"
        FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;

ALTER TABLE "audit_logs"
    ADD CONSTRAINT "audit_logs_api_key_id_fkey"
        FOREIGN KEY ("api_key_id") REFERENCES "api_keys"("id")
        ON DELETE RESTRICT ON UPDATE CASCADE;


-- 20250002000000_company_hacienda_fields c7573b97d9825fcfaab67bf8ef456103097dc712c2e5627c70acc0675b5d7e25
-- Migration: company_hacienda_fields
-- Fase 1: Add Hacienda verification fields to companies table
-- All new columns are NULLABLE for backward compatibility with existing records (NFR-009)

-- Create HaciendaVerificationStatus enum
CREATE TYPE "HaciendaVerificationStatus" AS ENUM (
  'VERIFIED',
  'NOT_FOUND',
  'UNAVAILABLE',
  'ERROR',
  'SKIPPED'
);

-- Add nullable Hacienda verification columns to companies table
ALTER TABLE "companies"
  ADD COLUMN "hacienda_name" VARCHAR(255),
  ADD COLUMN "hacienda_verified_at" TIMESTAMP(3),
  ADD COLUMN "hacienda_verification_status" "HaciendaVerificationStatus";


-- 20250003000000_hacienda_connection 6866615ab100a69156cfb572ffa59e5f0e146cfe62c83839917a73cf144c7259
CREATE TYPE "HaciendaConnectionStatus" AS ENUM ('NOT_CONFIGURED', 'PENDING_VALIDATION', 'CONNECTED', 'INVALID_CREDENTIALS', 'UNAVAILABLE', 'DISABLED');
CREATE TYPE "HaciendaEnvironment" AS ENUM ('PRODUCTION', 'SANDBOX');
CREATE TABLE "hacienda_connections" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "status" "HaciendaConnectionStatus" NOT NULL DEFAULT 'NOT_CONFIGURED',
  "secret_reference" VARCHAR(500) NOT NULL,
  "last_validated_at" TIMESTAMPTZ,
  "last_successful_auth_at" TIMESTAMPTZ,
  "last_validation_error_code" VARCHAR(100),
  "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  CONSTRAINT "hacienda_connections_pkey" PRIMARY KEY ("id"),
  CONSTRAINT "hacienda_connections_tenant_fk" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id"),
  CONSTRAINT "hacienda_connections_company_fk" FOREIGN KEY ("company_id") REFERENCES "companies"("id"),
  CONSTRAINT "hacienda_connections_company_env_unique" UNIQUE ("company_id", "environment")
);
CREATE INDEX "idx_hacienda_connections_tenant_id" ON "hacienda_connections"("tenant_id");
CREATE INDEX "idx_hacienda_connections_tenant_status" ON "hacienda_connections"("tenant_id", "status");

-- 20260911140000_fiscal_document_core 6c8711ded4c3091ac1274f258c22330e97068b6842d4d035f837b99026e997cb
-- F2.2 Fiscal Document Core

CREATE TYPE "FiscalDocumentType" AS ENUM ('INVOICE', 'TICKET');
CREATE TYPE "FiscalDocumentStatus" AS ENUM ('READY_FOR_XML');
CREATE TYPE "FiscalIdempotencyStatus" AS ENUM ('IN_PROGRESS', 'COMPLETED');

CREATE TABLE "fiscal_issuance_points" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "branch_code" CHAR(3) NOT NULL,
  "terminal_code" CHAR(5) NOT NULL,
  "name" VARCHAR(120),
  "active" BOOLEAN NOT NULL DEFAULT true,
  "is_default" BOOLEAN NOT NULL DEFAULT false,
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_issuance_points_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "fiscal_sequences" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "branch_code" CHAR(3) NOT NULL,
  "terminal_code" CHAR(5) NOT NULL,
  "document_type" "FiscalDocumentType" NOT NULL,
  "next_value" BIGINT NOT NULL,
  "last_assigned" BIGINT,
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_sequences_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "fiscal_documents" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "type" "FiscalDocumentType" NOT NULL,
  "status" "FiscalDocumentStatus" NOT NULL DEFAULT 'READY_FOR_XML',
  "issuance_point_id" UUID NOT NULL,
  "branch_code" CHAR(3) NOT NULL,
  "terminal_code" CHAR(5) NOT NULL,
  "sequence_value" BIGINT NOT NULL,
  "consecutive" CHAR(20) NOT NULL,
  "clave" CHAR(50) NOT NULL,
  "security_code" CHAR(8) NOT NULL,
  "situation" CHAR(1) NOT NULL DEFAULT '1',
  "issue_date" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "issuer_snapshot" JSONB NOT NULL,
  "receiver_snapshot" JSONB,
  "currency" CHAR(3) NOT NULL,
  "exchange_rate" DECIMAL(18,5),
  "sale_condition" CHAR(2) NOT NULL,
  "payment_method" CHAR(2) NOT NULL,
  "lines" JSONB NOT NULL,
  "totals" JSONB NOT NULL,
  "idempotency_key" VARCHAR(255),
  "request_hash" CHAR(64),
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_documents_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "fiscal_idempotency_keys" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "key" VARCHAR(255) NOT NULL,
  "request_hash" CHAR(64) NOT NULL,
  "status" "FiscalIdempotencyStatus" NOT NULL DEFAULT 'IN_PROGRESS',
  "fiscal_document_id" UUID,
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_idempotency_keys_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "fiscal_issuance_points_company_id_environment_branch_code_terminal_key" ON "fiscal_issuance_points"("company_id", "environment", "branch_code", "terminal_code");
CREATE INDEX "fiscal_issuance_points_tenant_company_environment_active_idx" ON "fiscal_issuance_points"("tenant_id", "company_id", "environment", "active");
CREATE UNIQUE INDEX "fiscal_sequences_scope_key" ON "fiscal_sequences"("tenant_id", "company_id", "environment", "branch_code", "terminal_code", "document_type");
CREATE INDEX "fiscal_sequences_tenant_company_environment_idx" ON "fiscal_sequences"("tenant_id", "company_id", "environment");
CREATE UNIQUE INDEX "fiscal_documents_consecutive_key" ON "fiscal_documents"("consecutive");
CREATE UNIQUE INDEX "fiscal_documents_clave_key" ON "fiscal_documents"("clave");
CREATE INDEX "fiscal_documents_tenant_company_created_at_idx" ON "fiscal_documents"("tenant_id", "company_id", "created_at" DESC);
CREATE INDEX "fiscal_documents_tenant_company_status_idx" ON "fiscal_documents"("tenant_id", "company_id", "status");
CREATE UNIQUE INDEX "fiscal_documents_tenant_company_idempotency_key" ON "fiscal_documents"("tenant_id", "company_id", "idempotency_key");
CREATE UNIQUE INDEX "fiscal_idempotency_keys_tenant_company_key" ON "fiscal_idempotency_keys"("tenant_id", "company_id", "key");

ALTER TABLE "fiscal_issuance_points" ADD CONSTRAINT "fiscal_issuance_points_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_issuance_points" ADD CONSTRAINT "fiscal_issuance_points_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_sequences" ADD CONSTRAINT "fiscal_sequences_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_sequences" ADD CONSTRAINT "fiscal_sequences_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_documents" ADD CONSTRAINT "fiscal_documents_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_documents" ADD CONSTRAINT "fiscal_documents_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_documents" ADD CONSTRAINT "fiscal_documents_issuance_point_id_fkey" FOREIGN KEY ("issuance_point_id") REFERENCES "fiscal_issuance_points"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_idempotency_keys" ADD CONSTRAINT "fiscal_idempotency_keys_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_idempotency_keys" ADD CONSTRAINT "fiscal_idempotency_keys_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_idempotency_keys" ADD CONSTRAINT "fiscal_idempotency_keys_fiscal_document_id_fkey" FOREIGN KEY ("fiscal_document_id") REFERENCES "fiscal_documents"("id") ON DELETE SET NULL ON UPDATE CASCADE;


-- 20260911143000_fiscal_idempotency_scope 195376c41e6387783bad06d4f015084d623cd423a59c4b3be5d3edfb95eeb773
-- F2.2 idempotency scope hardening: tenant + company + api key + operation + key.

ALTER TABLE "fiscal_idempotency_keys" ADD COLUMN "api_key_id" UUID;
ALTER TABLE "fiscal_idempotency_keys" ADD COLUMN "operation" VARCHAR(60) NOT NULL DEFAULT 'fiscal-document.create';

DROP INDEX IF EXISTS "fiscal_idempotency_keys_tenant_company_key";
CREATE UNIQUE INDEX "fiscal_idempotency_keys_tenant_company_api_key_operation_key"
  ON "fiscal_idempotency_keys"("tenant_id", "company_id", "api_key_id", "operation", "key");

ALTER TABLE "fiscal_idempotency_keys"
  ADD CONSTRAINT "fiscal_idempotency_keys_api_key_id_fkey"
  FOREIGN KEY ("api_key_id") REFERENCES "api_keys"("id") ON DELETE SET NULL ON UPDATE CASCADE;


-- 20260912123000_post_f2_2_fiscal_constraints 67d1b752fd14052a3a4c8e4ed6651e9ddbfb410bcc606d224aebc9c6ec15f862
-- Post-F2.2 remediation: fiscal document uniqueness and idempotency constraints.
-- Consecutive values are scoped by tenant/company/environment; Clave remains globally unique.
-- FiscalIdempotencyKey is the canonical idempotency uniqueness boundary.

DROP INDEX IF EXISTS "fiscal_documents_consecutive_key";

CREATE UNIQUE INDEX "fiscal_documents_tenant_company_environment_consecutive_key"
  ON "fiscal_documents"("tenant_id", "company_id", "environment", "consecutive");

DROP INDEX IF EXISTS "fiscal_documents_tenant_company_idempotency_key";

CREATE INDEX "fiscal_documents_tenant_company_idempotency_key_idx"
  ON "fiscal_documents"("tenant_id", "company_id", "idempotency_key");


-- 20260912180000_fiscal_xml_signing_metadata 169ef7a6c30975b372bd60a5ac2f9384c00909c121108ebcdb3d7712c01e9308
-- F2.3 Fiscal XML/XSD/XAdES metadata
-- Forward-only migration. Preserves F2.2 document creation semantics and constraints.

ALTER TYPE "FiscalDocumentStatus" ADD VALUE IF NOT EXISTS 'XML_GENERATED';
ALTER TYPE "FiscalDocumentStatus" ADD VALUE IF NOT EXISTS 'XML_VALIDATED';
ALTER TYPE "FiscalDocumentStatus" ADD VALUE IF NOT EXISTS 'SIGNED';
ALTER TYPE "FiscalDocumentStatus" ADD VALUE IF NOT EXISTS 'READY_TO_SUBMIT';

CREATE TYPE "FiscalXmlValidationStatus" AS ENUM ('NOT_VALIDATED', 'VALID', 'INVALID');
CREATE TYPE "FiscalSigningCertificateStatus" AS ENUM ('ACTIVE', 'DISABLED', 'EXPIRED', 'REPLACED', 'INVALID');
CREATE TYPE "FiscalSigningCertificateType" AS ENUM ('HACIENDA_CRYPTOGRAPHIC_KEY', 'LEGAL_DIGITAL_SIGNATURE');

CREATE TABLE "fiscal_signing_certificates" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "status" "FiscalSigningCertificateStatus" NOT NULL DEFAULT 'ACTIVE',
  "certificate_type" "FiscalSigningCertificateType" NOT NULL,
  "certificate_secret_reference" VARCHAR(500) NOT NULL,
  "password_secret_reference" VARCHAR(500) NOT NULL,
  "fingerprint_sha256" CHAR(64),
  "serial_number" VARCHAR(120),
  "subject_name" VARCHAR(500),
  "issuer_name" VARCHAR(500),
  "valid_from" TIMESTAMP(3),
  "valid_to" TIMESTAMP(3),
  "active_from" TIMESTAMP(3),
  "replaced_by_id" UUID,
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_signing_certificates_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "fiscal_xml_artifacts" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "fiscal_document_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "document_type" "FiscalDocumentType" NOT NULL,
  "schema_version" VARCHAR(20) NOT NULL,
  "xml_profile_version" VARCHAR(40) NOT NULL,
  "unsigned_xml_storage_key" VARCHAR(700),
  "unsigned_xml_sha256" CHAR(64),
  "signed_xml_storage_key" VARCHAR(700),
  "signed_xml_sha256" CHAR(64),
  "xsd_validation_status" "FiscalXmlValidationStatus" NOT NULL DEFAULT 'NOT_VALIDATED',
  "xsd_validated_at" TIMESTAMP(3),
  "xsd_validation_errors" JSONB,
  "signing_certificate_id" UUID,
  "signature_profile" VARCHAR(60),
  "signature_algorithm" VARCHAR(120),
  "digest_algorithm" VARCHAR(120),
  "canonicalization_method" VARCHAR(120),
  "signed_at" TIMESTAMP(3),
  "signature_verified_at" TIMESTAMP(3),
  "processing_attempt_count" INTEGER NOT NULL DEFAULT 0,
  "last_error_code" VARCHAR(120),
  "last_error_message" VARCHAR(500),
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_xml_artifacts_pkey" PRIMARY KEY ("id")
);

CREATE INDEX "fiscal_signing_cert_scope_status_idx" ON "fiscal_signing_certificates"("tenant_id", "company_id", "environment", "status");
CREATE INDEX "fiscal_signing_cert_scope_type_idx" ON "fiscal_signing_certificates"("tenant_id", "company_id", "environment", "certificate_type");

CREATE UNIQUE INDEX "fiscal_xml_artifacts_tenant_id_company_id_fiscal_document_id_schema_version_xml_profile_version_key" ON "fiscal_xml_artifacts"("tenant_id", "company_id", "fiscal_document_id", "schema_version", "xml_profile_version");
CREATE INDEX "fiscal_xml_artifact_scope_type_idx" ON "fiscal_xml_artifacts"("tenant_id", "company_id", "environment", "document_type");
CREATE INDEX "fiscal_xml_artifact_validation_idx" ON "fiscal_xml_artifacts"("tenant_id", "company_id", "xsd_validation_status");

ALTER TABLE "fiscal_signing_certificates" ADD CONSTRAINT "fiscal_signing_certificates_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_signing_certificates" ADD CONSTRAINT "fiscal_signing_certificates_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_signing_certificates" ADD CONSTRAINT "fiscal_signing_certificates_replaced_by_id_fkey" FOREIGN KEY ("replaced_by_id") REFERENCES "fiscal_signing_certificates"("id") ON DELETE SET NULL ON UPDATE CASCADE;

ALTER TABLE "fiscal_xml_artifacts" ADD CONSTRAINT "fiscal_xml_artifacts_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_xml_artifacts" ADD CONSTRAINT "fiscal_xml_artifacts_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_xml_artifacts" ADD CONSTRAINT "fiscal_xml_artifacts_fiscal_document_id_fkey" FOREIGN KEY ("fiscal_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_xml_artifacts" ADD CONSTRAINT "fiscal_xml_artifacts_signing_certificate_id_fkey" FOREIGN KEY ("signing_certificate_id") REFERENCES "fiscal_signing_certificates"("id") ON DELETE SET NULL ON UPDATE CASCADE;


-- 20260913110000_company_fiscal_profile f20ff47b0715af2f24db902f82ac614e9702e2a2a59f79c289d978f58334d689
-- F2.2 -> F2.3 fiscal data remediation: cohesive issuer fiscal profile.
-- Historical FiscalDocument rows are not backfilled with fake data.

CREATE TABLE "company_fiscal_profiles" (
    "id" UUID NOT NULL,
    "tenant_id" UUID NOT NULL,
    "company_id" UUID NOT NULL,
    "economic_activity_code" CHAR(6) NOT NULL,
    "proveedor_sistemas" VARCHAR(20),
    "province" CHAR(1) NOT NULL,
    "canton" CHAR(2) NOT NULL,
    "district" CHAR(2) NOT NULL,
    "barrio" VARCHAR(50),
    "otras_senas" VARCHAR(250) NOT NULL,
    "email" VARCHAR(160) NOT NULL,
    "phone_country_code" VARCHAR(3),
    "phone_number" VARCHAR(20),
    "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "updated_at" TIMESTAMP(3) NOT NULL,

    CONSTRAINT "company_fiscal_profiles_pkey" PRIMARY KEY ("id"),
    CONSTRAINT "company_fiscal_profiles_economic_activity_code_chk" CHECK ("economic_activity_code" ~ '^[0-9]{6}$'),
    CONSTRAINT "company_fiscal_profiles_province_chk" CHECK ("province" ~ '^[0-9]$'),
    CONSTRAINT "company_fiscal_profiles_canton_chk" CHECK ("canton" ~ '^[0-9]{2}$'),
    CONSTRAINT "company_fiscal_profiles_district_chk" CHECK ("district" ~ '^[0-9]{2}$'),
    CONSTRAINT "company_fiscal_profiles_otros_senas_chk" CHECK (char_length("otras_senas") BETWEEN 5 AND 250),
    CONSTRAINT "company_fiscal_profiles_email_chk" CHECK (char_length("email") BETWEEN 3 AND 160),
    CONSTRAINT "company_fiscal_profiles_phone_pair_chk" CHECK (("phone_country_code" IS NULL AND "phone_number" IS NULL) OR ("phone_country_code" IS NOT NULL AND "phone_number" IS NOT NULL))
);

CREATE UNIQUE INDEX "company_fiscal_profiles_company_id_key" ON "company_fiscal_profiles"("company_id");
CREATE UNIQUE INDEX "company_fiscal_profiles_tenant_id_company_id_key" ON "company_fiscal_profiles"("tenant_id", "company_id");
CREATE INDEX "company_fiscal_profiles_tenant_id_idx" ON "company_fiscal_profiles"("tenant_id");

ALTER TABLE "company_fiscal_profiles" ADD CONSTRAINT "company_fiscal_profiles_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "company_fiscal_profiles" ADD CONSTRAINT "company_fiscal_profiles_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;


-- 20260913113000_company_fiscal_address_positive_codes ad20cb9294f715c08131f37ba6ecdaf83b3503979ac3283c5753046ae5bb2629
-- TASK-004: Align CompanyFiscalProfile address code constraints with Hacienda v4.4 UbicacionType.
-- Provincia is a positive integer with one digit; Canton/Distrito are positive integers with two digits.
-- Barrio remains optional per v4.4 XSD; OtrasSenas remains required 5..250 chars.

ALTER TABLE "company_fiscal_profiles"
  DROP CONSTRAINT IF EXISTS "company_fiscal_profiles_province_chk",
  DROP CONSTRAINT IF EXISTS "company_fiscal_profiles_canton_chk",
  DROP CONSTRAINT IF EXISTS "company_fiscal_profiles_district_chk";

ALTER TABLE "company_fiscal_profiles"
  ADD CONSTRAINT "company_fiscal_profiles_province_positive_chk" CHECK ("province" ~ '^[1-9]$'),
  ADD CONSTRAINT "company_fiscal_profiles_canton_positive_chk" CHECK ("canton" ~ '^(0[1-9]|[1-9][0-9])$'),
  ADD CONSTRAINT "company_fiscal_profiles_district_positive_chk" CHECK ("district" ~ '^(0[1-9]|[1-9][0-9])$');


-- 20260914193000_fiscal_submission 975f1dbc42d693cece7d8fcd42ab53626ebaa4548bbf609556922a53cabce63a
-- F3 Hacienda asynchronous submission persistence
-- Forward-only migration. Existing READY_TO_SUBMIT documents are not backfilled; submissions are created lazily.

ALTER TYPE "FiscalDocumentStatus" ADD VALUE IF NOT EXISTS 'ACCEPTED';
ALTER TYPE "FiscalDocumentStatus" ADD VALUE IF NOT EXISTS 'REJECTED';

CREATE TYPE "FiscalSubmissionStatus" AS ENUM (
  'REQUESTED',
  'QUEUED',
  'SUBMITTING',
  'POST_OUTCOME_UNKNOWN',
  'ACKNOWLEDGED',
  'PROCESSING',
  'ACCEPTED',
  'REJECTED',
  'TECHNICAL_RETRY_PENDING',
  'MANUAL_REVIEW_REQUIRED'
);

CREATE TABLE "fiscal_submissions" (
  "id" UUID NOT NULL,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "fiscal_document_id" UUID NOT NULL,
  "environment" "HaciendaEnvironment" NOT NULL,
  "document_type" "FiscalDocumentType" NOT NULL,
  "clave" CHAR(50) NOT NULL,
  "signed_xml_sha256" CHAR(64) NOT NULL,
  "signed_xml_storage_key" VARCHAR(700) NOT NULL,
  "status" "FiscalSubmissionStatus" NOT NULL DEFAULT 'REQUESTED',
  "technical_status" VARCHAR(80),
  "attempt_count" INTEGER NOT NULL DEFAULT 0,
  "reconciliation_attempt_count" INTEGER NOT NULL DEFAULT 0,
  "first_submitted_at" TIMESTAMP(3),
  "last_attempt_at" TIMESTAMP(3),
  "next_attempt_at" TIMESTAMP(3),
  "accepted_at" TIMESTAMP(3),
  "rejected_at" TIMESTAMP(3),
  "provider_location" VARCHAR(700),
  "provider_reference" VARCHAR(255),
  "last_http_status" INTEGER,
  "last_normalized_error_code" VARCHAR(120),
  "last_sanitized_error_message" VARCHAR(500),
  "last_provider_status" VARCHAR(40),
  "last_provider_metadata" JSONB,
  "response_storage_key" VARCHAR(700),
  "response_sha256" CHAR(64),
  "response_content_type" VARCHAR(120),
  "response_received_at" TIMESTAMP(3),
  "version" INTEGER NOT NULL DEFAULT 0,
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at" TIMESTAMP(3) NOT NULL,
  CONSTRAINT "fiscal_submissions_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "fiscal_submissions_fiscal_document_id_key" ON "fiscal_submissions"("fiscal_document_id");
CREATE UNIQUE INDEX "fiscal_submissions_clave_key" ON "fiscal_submissions"("clave");
CREATE INDEX "fiscal_submission_scope_status_idx" ON "fiscal_submissions"("tenant_id", "company_id", "status");
CREATE INDEX "fiscal_submission_due_work_idx" ON "fiscal_submissions"("status", "next_attempt_at");
CREATE INDEX "fiscal_submission_environment_status_idx" ON "fiscal_submissions"("environment", "status");

ALTER TABLE "fiscal_submissions" ADD CONSTRAINT "fiscal_submissions_tenant_id_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_submissions" ADD CONSTRAINT "fiscal_submissions_company_id_fkey" FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_submissions" ADD CONSTRAINT "fiscal_submissions_fiscal_document_id_fkey" FOREIGN KEY ("fiscal_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;


-- 20260915100000_f4_fiscal_artifacts_delivery 405307f33af88965cf68d0ae6e4feb941215bb34e67fc7da066e0280874f9e9c
-- F4: Fiscal Artifacts, PDF & Delivery
-- Forward-only migration. No prior migration modifications.
-- Adds: FiscalArtifactType, DocumentDeliveryKind, DocumentDeliveryChannel,
--       DocumentDeliveryStatus enums; FiscalArtifact, CompanyPdfSettings,
--       DocumentDelivery, DeliveryAttempt tables; relations on Company, FiscalDocument, Tenant.

-- ─── ENUMS ─────────────────────────────────────────────────────────────────

CREATE TYPE "FiscalArtifactType" AS ENUM (
  'SIGNED_XML',
  'HACIENDA_RESPONSE_XML',
  'PDF'
);

CREATE TYPE "DocumentDeliveryKind" AS ENUM (
  'INITIAL_DOCUMENT',
  'HACIENDA_RESPONSE'
);

CREATE TYPE "DocumentDeliveryChannel" AS ENUM (
  'EMAIL'
);

CREATE TYPE "DocumentDeliveryStatus" AS ENUM (
  'PENDING',
  'QUEUED',
  'SENDING',
  'DELIVERED',
  'RETRY_PENDING',
  'FAILED',
  'MANUAL_REVIEW_REQUIRED',
  'CANCELLED'
);

-- ─── FiscalArtifact ────────────────────────────────────────────────────────
-- Metadata index for SIGNED_XML, HACIENDA_RESPONSE_XML, PDF artifacts.
-- XML types reference existing F2.3/F3 storage keys (no byte duplication).
-- PDF type has its own storage key + template/renderer version.

CREATE TABLE "fiscal_artifacts" (
  "id"                 UUID        NOT NULL,
  "tenant_id"          UUID        NOT NULL,
  "company_id"         UUID        NOT NULL,
  "fiscal_document_id" UUID        NOT NULL,
  "type"               "FiscalArtifactType" NOT NULL,
  "storage_key"        VARCHAR(700) NOT NULL,
  "sha256"             CHAR(64)    NOT NULL,
  "content_type"       VARCHAR(120) NOT NULL,
  "size_bytes"         INTEGER     NOT NULL,
  "template_id"        VARCHAR(80),
  "renderer_version"   VARCHAR(40),
  "superseded_at"      TIMESTAMP(3),
  "created_at"         TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,

  CONSTRAINT "fiscal_artifacts_pkey" PRIMARY KEY ("id")
);

-- One active PDF artifact per document+template+rendererVersion
-- XML artifacts: template_id and renderer_version are NULL
-- The unique constraint covers both cases correctly
CREATE UNIQUE INDEX "fiscal_artifact_unique_pdf_idx"
  ON "fiscal_artifacts"("fiscal_document_id", "type", "template_id", "renderer_version");

CREATE INDEX "fiscal_artifact_scope_type_idx"
  ON "fiscal_artifacts"("tenant_id", "company_id", "fiscal_document_id", "type");

CREATE INDEX "fiscal_artifact_scope_date_idx"
  ON "fiscal_artifacts"("tenant_id", "company_id", "created_at" DESC);

ALTER TABLE "fiscal_artifacts"
  ADD CONSTRAINT "fiscal_artifacts_tenant_id_fkey"
    FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE,
  ADD CONSTRAINT "fiscal_artifacts_company_id_fkey"
    FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE,
  ADD CONSTRAINT "fiscal_artifacts_fiscal_document_id_fkey"
    FOREIGN KEY ("fiscal_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── CompanyPdfSettings ────────────────────────────────────────────────────
-- Controlled branding configuration. No arbitrary HTML/CSS.
-- Logo stored by reference (internal key never exposed to API clients).

CREATE TABLE "company_pdf_settings" (
  "id"                  UUID          NOT NULL,
  "tenant_id"           UUID          NOT NULL,
  "company_id"          UUID          NOT NULL,
  "template_id"         VARCHAR(80)   NOT NULL DEFAULT 'BILLING_DEFAULT_V1',
  "logo_storage_key"    VARCHAR(700),
  "logo_sha256"         CHAR(64),
  "logo_content_type"   VARCHAR(60),
  "primary_color"       VARCHAR(7),
  "secondary_color"     VARCHAR(7),
  "footer_text"         VARCHAR(500),
  "show_commercial_name" BOOLEAN      NOT NULL DEFAULT TRUE,
  "created_at"          TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at"          TIMESTAMP(3) NOT NULL,

  CONSTRAINT "company_pdf_settings_pkey" PRIMARY KEY ("id")
);

CREATE UNIQUE INDEX "company_pdf_settings_company_id_key"
  ON "company_pdf_settings"("company_id");

CREATE INDEX "company_pdf_settings_scope_idx"
  ON "company_pdf_settings"("tenant_id", "company_id");

ALTER TABLE "company_pdf_settings"
  ADD CONSTRAINT "company_pdf_settings_company_id_fkey"
    FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── DocumentDelivery ──────────────────────────────────────────────────────
-- Two delivery kinds per fiscal document: INITIAL_DOCUMENT and HACIENDA_RESPONSE.
-- Each has an independent lifecycle and attempt history.
-- DocumentDelivery.status NEVER modifies FiscalDocument.status (invariant).

CREATE TABLE "document_deliveries" (
  "id"                  UUID                     NOT NULL,
  "tenant_id"           UUID                     NOT NULL,
  "company_id"          UUID                     NOT NULL,
  "fiscal_document_id"  UUID                     NOT NULL,
  "kind"                "DocumentDeliveryKind"   NOT NULL,
  "channel"             "DocumentDeliveryChannel" NOT NULL DEFAULT 'EMAIL',
  "recipient"           VARCHAR(320)             NOT NULL,
  "package_version"     VARCHAR(80),
  "status"              "DocumentDeliveryStatus" NOT NULL DEFAULT 'PENDING',
  "attempt_count"       INTEGER                  NOT NULL DEFAULT 0,
  "last_attempt_at"     TIMESTAMP(3),
  "next_attempt_at"     TIMESTAMP(3),
  "delivered_at"        TIMESTAMP(3),
  "last_error_code"     VARCHAR(120),
  "last_sanitized_error" VARCHAR(500),
  "provider_message_id" VARCHAR(255),
  "created_at"          TIMESTAMP(3)             NOT NULL DEFAULT CURRENT_TIMESTAMP,
  "updated_at"          TIMESTAMP(3)             NOT NULL,

  CONSTRAINT "document_deliveries_pkey" PRIMARY KEY ("id")
);

-- Idempotency: one logical delivery per document+kind+channel+recipient+packageVersion
-- packageVersion NULL = default package; NULL is considered equal in the unique constraint
CREATE UNIQUE INDEX "document_delivery_unique_idx"
  ON "document_deliveries"("fiscal_document_id", "kind", "channel", "recipient", "package_version");

CREATE INDEX "document_delivery_scope_doc_idx"
  ON "document_deliveries"("tenant_id", "company_id", "fiscal_document_id");

CREATE INDEX "document_delivery_scope_status_idx"
  ON "document_deliveries"("tenant_id", "company_id", "status");

-- Index for worker due-work scan
CREATE INDEX "document_delivery_due_work_idx"
  ON "document_deliveries"("status", "next_attempt_at");

ALTER TABLE "document_deliveries"
  ADD CONSTRAINT "document_deliveries_tenant_id_fkey"
    FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE,
  ADD CONSTRAINT "document_deliveries_company_id_fkey"
    FOREIGN KEY ("company_id") REFERENCES "companies"("id") ON DELETE RESTRICT ON UPDATE CASCADE,
  ADD CONSTRAINT "document_deliveries_fiscal_document_id_fkey"
    FOREIGN KEY ("fiscal_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;

-- ─── DeliveryAttempt ───────────────────────────────────────────────────────
-- Immutable history of delivery attempts. Append-only.

CREATE TABLE "delivery_attempts" (
  "id"                UUID         NOT NULL,
  "delivery_id"       UUID         NOT NULL,
  "attempt_number"    INTEGER      NOT NULL,
  "status"            VARCHAR(40)  NOT NULL,
  "provider_status"   VARCHAR(80),
  "error_code"        VARCHAR(120),
  "sanitized_error"   VARCHAR(500),
  "started_at"        TIMESTAMP(3) NOT NULL,
  "completed_at"      TIMESTAMP(3),
  "provider_message_id" VARCHAR(255),

  CONSTRAINT "delivery_attempts_pkey" PRIMARY KEY ("id")
);

CREATE INDEX "delivery_attempt_delivery_idx"
  ON "delivery_attempts"("delivery_id", "attempt_number");

ALTER TABLE "delivery_attempts"
  ADD CONSTRAINT "delivery_attempts_delivery_id_fkey"
    FOREIGN KEY ("delivery_id") REFERENCES "document_deliveries"("id") ON DELETE RESTRICT ON UPDATE CASCADE;


-- 20260916000000_f4_fix_delivery_unique_null e53257d3886863c7adf0e63c6269631de78e2b15d1138d4d59c0148e70ead4dd
-- F4 Corrective: Fix NULL-unsafe unique index on document_deliveries.
-- 
-- Context: PostgreSQL treats NULL as distinct from every other NULL in B-tree unique indexes.
-- The original document_delivery_unique_idx on (fiscal_document_id, kind, channel, recipient, package_version)
-- does NOT prevent duplicate rows when package_version IS NULL, because NULL != NULL.
--
-- Fix: Replace with two partial indexes (the standard PostgreSQL pattern for nullable unique columns):
--   1. Rows where package_version IS NULL → uniqueness by (fiscal_document_id, kind, channel, recipient)
--   2. Rows where package_version IS NOT NULL → uniqueness by (fiscal_document_id, kind, channel, recipient, package_version)
--
-- Discovered: Real PostgreSQL concurrency test (F4 closure verification)
-- Migration: forward-only, no data loss.

DROP INDEX IF EXISTS "document_delivery_unique_idx";

-- Partial index A: uniqueness for default package (package_version IS NULL)
CREATE UNIQUE INDEX "document_delivery_unique_null_pkg_idx"
  ON "document_deliveries"("fiscal_document_id", "kind", "channel", "recipient")
  WHERE "package_version" IS NULL;

-- Partial index B: uniqueness for versioned packages (package_version IS NOT NULL)
CREATE UNIQUE INDEX "document_delivery_unique_versioned_pkg_idx"
  ON "document_deliveries"("fiscal_document_id", "kind", "channel", "recipient", "package_version")
  WHERE "package_version" IS NOT NULL;


-- 20260920000000_fix_economic_activity_code_format 91864136bb8b483d7cbe586684dd1bb18405e1c06851e25610820f6c9371ac97
-- F4-S: Fix economic activity code format to accept Hacienda's native "9609.0" style.
--
-- Root cause: The original schema used CHAR(6) + '^[0-9]{6}$' check, which
-- forced users to convert Hacienda's actual format (e.g. "9609.0") into a
-- zero-padded digit-only code (e.g. "009609").  Hacienda's /fe/ae API returns
-- codes in the decimal notation "NNNN.N", which is also exactly 6 characters
-- but contains a dot.  The previous check rejected that form, causing error
-- -408 (CodigoActividadEmisor not in RUT catalog) on submission.
--
-- Fix:
--   1. Relax the check to: either 6 plain digits OR the "NNNN.N" form.
--   2. Widen column from CHAR(6) to VARCHAR(6) (semantically cleaner for
--      mixed-character codes; XSD requires exactly 6 characters as xs:string).
--
-- Data migration:
--   Existing rows that were stored as zero-padded digits (e.g. "009609")
--   MUST be updated to the correct Hacienda format before the next
--   submission attempt.  Run the companion statement below after deploying
--   this migration (adjust the WHERE clause to target only affected rows):
--
--     UPDATE company_fiscal_profiles
--        SET economic_activity_code = '9609.0'
--      WHERE economic_activity_code = '009609';
--
--   In general: query each company's actual code via
--   GET https://api.hacienda.go.cr/fe/ae?identificacion=<id_number>
--   and store the exact string returned in the "codigo" field.

ALTER TABLE "company_fiscal_profiles"
  DROP CONSTRAINT "company_fiscal_profiles_economic_activity_code_chk";

ALTER TABLE "company_fiscal_profiles"
  ALTER COLUMN "economic_activity_code" TYPE VARCHAR(6);

ALTER TABLE "company_fiscal_profiles"
  ADD CONSTRAINT "company_fiscal_profiles_economic_activity_code_chk"
    CHECK (
      "economic_activity_code" ~ '^[0-9]{6}$'
      OR "economic_activity_code" ~ '^[0-9]{4}\.[0-9]$'
    );


-- 20260924000000_add_cert_extracted_identity dd5892f9e3fc7f93786c3e7b759dda6a831ebaddc10413112c4ca3a48cc9d5b0
-- Migration: add_cert_extracted_identity
-- Additive migration: adds extracted_identity_number and extracted_identity_type to fiscal_signing_certificates.
-- Both columns are nullable for backward compatibility with existing rows (F4-S bootstrap record).
-- extracted_identity_number: normalized Costa Rica fiscal identification number from OID 2.5.4.5.
-- extracted_identity_type:   derived identification type code (01=FISICA, 02=JURIDICA, 03=DIMEX, 04=NITE).

ALTER TABLE "fiscal_signing_certificates"
  ADD COLUMN "extracted_identity_number" VARCHAR(30),
  ADD COLUMN "extracted_identity_type"   VARCHAR(20);


-- 20260924123000_inventori_p0_fiscal_compatibility 67b902a2a849c6858586344b3d0fe8329b069c22a6ee651b227294d2ea3717b8
-- Inventori P0 fiscal compatibility: credit invoices do not require an immediate payment method.
-- Hacienda v4.4 PlazoCredito is document-level transaction data, not issuer/company data.
ALTER TABLE "fiscal_documents"
ADD COLUMN "credit_term_days" INTEGER;

ALTER TABLE "fiscal_documents"
ALTER COLUMN "payment_method" DROP NOT NULL;


-- 20260924200000_cert_single_active_partial_unique_index e7583ff9ed86cbd1c4177959a6f6fe5122d7927ebbee9a36d233a74d288ff4a5
-- Migration: cert_single_active_partial_unique_index
-- DB-002: Enforce the domain invariant that at most ONE FiscalSigningCertificate
-- can be in ACTIVE status for any given (tenant_id, company_id, environment) combination.
--
-- Rationale:
--   The application upload/rotation flow uses an Prisma $transaction that:
--     1. Updates the existing ACTIVE cert to REPLACED
--     2. Inserts the new cert as ACTIVE
--   Under READ COMMITTED isolation (Prisma default), two concurrent transactions
--   can both read the initial state before either commits, then both attempt to
--   insert an ACTIVE cert. The first INSERT succeeds; the second is rejected by
--   this partial unique index with a P2002 error, which the application maps to
--   FISCAL_CERTIFICATE_CONCURRENT_ACTIVATION (HTTP 409).
--
-- Safety:
--   - Additive — no existing columns or data are removed.
--   - Conditional (WHERE status = 'ACTIVE') — non-ACTIVE rows are unaffected.
--   - If existing data violates the invariant (two ACTIVE rows for same scope),
--     the migration will fail with a duplicate key error. This would indicate
--     a data integrity issue requiring operator resolution before applying.
--   - The F4-S bootstrap row (with status = ACTIVE) is a single row per scope;
--     the constraint will be satisfied.
--
-- Index name: fiscal_signing_cert_one_active_per_scope

CREATE UNIQUE INDEX "fiscal_signing_cert_one_active_per_scope"
  ON "fiscal_signing_certificates" (tenant_id, company_id, environment)
  WHERE (status = 'ACTIVE');


-- 20260925000000_p0_economic_activities db827cef39df4a952cb9c9c60d83f8d992cdeec82d9aed13ff94ee833282a213
-- P0: Hacienda taxpayer and economic activity validation
-- Migration: 20260925000000_p0_economic_activities
--
-- Changes:
--   1. Company: add hacienda_tax_situation, hacienda_moroso, hacienda_omiso
--   2. CompanyFiscalProfile: widen economic_activity_code VARCHAR(6) → VARCHAR(20);
--                            add default_economic_activity_id FK
--   3. New table: company_economic_activities
--
-- Backward-compatible: all new columns are nullable; existing rows are unaffected.
-- DEC-006: legacy economicActivityCode is preserved; new column is NOT the source of truth.

-- ─── 1. Company: taxpayer verification detail fields ─────────────────────────

ALTER TABLE "companies"
ADD COLUMN "hacienda_tax_situation" VARCHAR(50),
ADD COLUMN "hacienda_moroso"        BOOLEAN,
ADD COLUMN "hacienda_omiso"         BOOLEAN;

-- ─── 2. CompanyFiscalProfile: widen legacy code + add default FK ─────────────

-- Widen VARCHAR(6) → VARCHAR(20) to accommodate both legacy "960900" and
-- Hacienda /fe/ae format "9609.0" or future codes without DB constraint change.
ALTER TABLE "company_fiscal_profiles"
ALTER COLUMN "economic_activity_code" TYPE VARCHAR(20);

ALTER TABLE "company_fiscal_profiles"
ADD COLUMN "default_economic_activity_id" UUID;

-- ─── 3. New table: company_economic_activities ───────────────────────────────

CREATE TABLE "company_economic_activities" (
    "id"                  UUID         NOT NULL,
    "tenant_id"           UUID         NOT NULL,
    "company_id"          UUID         NOT NULL,
    "code"                VARCHAR(20)  NOT NULL,
    "description"         VARCHAR(255) NOT NULL,
    "hacienda_status"     VARCHAR(10)  NOT NULL,
    "hacienda_kind"       VARCHAR(10),
    "billing_enabled"     BOOLEAN      NOT NULL DEFAULT true,
    "verified_at"         TIMESTAMP(3) NOT NULL,
    "last_seen_at"        TIMESTAMP(3) NOT NULL,
    "verification_source" VARCHAR(50)  NOT NULL,
    "created_at"          TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "updated_at"          TIMESTAMP(3) NOT NULL,

    CONSTRAINT "company_economic_activities_pkey" PRIMARY KEY ("id")
);

-- FK constraints
ALTER TABLE "company_economic_activities"
ADD CONSTRAINT "company_economic_activities_tenant_id_fkey"
    FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id")
    ON DELETE RESTRICT ON UPDATE CASCADE;

ALTER TABLE "company_economic_activities"
ADD CONSTRAINT "company_economic_activities_company_id_fkey"
    FOREIGN KEY ("company_id") REFERENCES "companies"("id")
    ON DELETE RESTRICT ON UPDATE CASCADE;

-- Add FK on company_fiscal_profiles.default_economic_activity_id
ALTER TABLE "company_fiscal_profiles"
ADD CONSTRAINT "company_fiscal_profiles_default_economic_activity_id_fkey"
    FOREIGN KEY ("default_economic_activity_id")
    REFERENCES "company_economic_activities"("id")
    ON DELETE SET NULL ON UPDATE CASCADE;

-- Unique constraint: one activity record per (company, code)
CREATE UNIQUE INDEX "company_economic_activities_company_id_code_key"
    ON "company_economic_activities"("company_id", "code");

-- Lookup index
CREATE INDEX "company_economic_activities_tenant_company_idx"
    ON "company_economic_activities"("tenant_id", "company_id");

-- Index for the FK on fiscal_profile → default activity
CREATE INDEX "company_fiscal_profile_default_activity_idx"
    ON "company_fiscal_profiles"("default_economic_activity_id");


-- 20261031000000_fix_fiscal_artifact_xml_unique_index 7d5e47cfc0aab887ce372ac55f6222d6475abd1f40f7788f65d46542fd2fe7fb
-- Fix F4 XML artifact uniqueness for PostgreSQL NULL semantics.
-- The Prisma @@unique(fiscal_document_id,type,template_id,renderer_version) does not
-- prevent duplicate XML artifacts because template_id/renderer_version are NULL.
-- Enforce exactly one active XML metadata row per document/type.

CREATE UNIQUE INDEX IF NOT EXISTS "fiscal_artifact_unique_active_xml_idx"
ON "fiscal_artifacts"("fiscal_document_id", "type")
WHERE "superseded_at" IS NULL
  AND "type" IN ('SIGNED_XML', 'HACIENDA_RESPONSE_XML');


-- 20261107000000_restore_fiscal_superseded_lifecycle c3a2248a46be2f21788a50aed87727768715d4f2b9b914c29cecaae95056d62f
-- Canonical forward recovery for the lost SUPERSEDED lifecycle migration.
-- Safe for clean databases and for databases that already have the equivalent schema.
-- Does not recreate 20261005000000_add_fiscal_superseded_lifecycle.

DO $$
BEGIN
  IF NOT EXISTS (
    SELECT 1 FROM pg_enum e JOIN pg_type t ON t.oid = e.enumtypid
    WHERE t.typname = 'FiscalDocumentStatus' AND e.enumlabel = 'SUPERSEDED'
  ) THEN
    ALTER TYPE "FiscalDocumentStatus" ADD VALUE 'SUPERSEDED';
  END IF;

  IF NOT EXISTS (
    SELECT 1 FROM pg_enum e JOIN pg_type t ON t.oid = e.enumtypid
    WHERE t.typname = 'FiscalSubmissionStatus' AND e.enumlabel = 'SUPERSEDED'
  ) THEN
    ALTER TYPE "FiscalSubmissionStatus" ADD VALUE 'SUPERSEDED';
  END IF;
END $$;

ALTER TABLE "fiscal_documents"
  ADD COLUMN IF NOT EXISTS "disposed_at" TIMESTAMP(3),
  ADD COLUMN IF NOT EXISTS "disposed_by" VARCHAR(255),
  ADD COLUMN IF NOT EXISTS "disposition_reason" VARCHAR(500),
  ADD COLUMN IF NOT EXISTS "superseded_by_fiscal_document_id" UUID;

DO $$
DECLARE
  existing_fk text;
BEGIN
  IF EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'fiscal_documents'
      AND column_name = 'disposed_at'
      AND (data_type <> 'timestamp without time zone' OR is_nullable <> 'YES')
  ) THEN RAISE EXCEPTION 'incompatible fiscal_documents.disposed_at'; END IF;

  IF EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'fiscal_documents'
      AND column_name = 'disposed_by'
      AND (data_type <> 'character varying' OR character_maximum_length <> 255 OR is_nullable <> 'YES')
  ) THEN RAISE EXCEPTION 'incompatible fiscal_documents.disposed_by'; END IF;

  IF EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'fiscal_documents'
      AND column_name = 'disposition_reason'
      AND (data_type <> 'character varying' OR character_maximum_length <> 500 OR is_nullable <> 'YES')
  ) THEN RAISE EXCEPTION 'incompatible fiscal_documents.disposition_reason'; END IF;

  IF EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'fiscal_documents'
      AND column_name = 'superseded_by_fiscal_document_id'
      AND (data_type <> 'uuid' OR is_nullable <> 'YES')
  ) THEN RAISE EXCEPTION 'incompatible fiscal_documents.superseded_by_fiscal_document_id'; END IF;

  SELECT pg_get_constraintdef(oid) INTO existing_fk
  FROM pg_constraint
  WHERE conrelid = 'public.fiscal_documents'::regclass
    AND conname = 'fiscal_documents_superseded_by_fkey';

  IF existing_fk IS NULL THEN
    ALTER TABLE "fiscal_documents"
      ADD CONSTRAINT "fiscal_documents_superseded_by_fkey"
      FOREIGN KEY ("superseded_by_fiscal_document_id")
      REFERENCES "fiscal_documents"("id") ON UPDATE CASCADE ON DELETE SET NULL;
  ELSIF existing_fk <> 'FOREIGN KEY (superseded_by_fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE SET NULL' THEN
    RAISE EXCEPTION 'incompatible fiscal_documents_superseded_by_fkey: %', existing_fk;
  END IF;
END $$;

DO $$
DECLARE
  existing_indexdef text;
BEGIN
  SELECT indexdef
    INTO existing_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_documents'
    AND indexname = 'fiscal_documents_superseded_by_idx';

  IF existing_indexdef IS NULL THEN
    CREATE INDEX "fiscal_documents_superseded_by_idx"
      ON "fiscal_documents"("superseded_by_fiscal_document_id");
  ELSIF existing_indexdef <> 'CREATE INDEX fiscal_documents_superseded_by_idx ON public.fiscal_documents USING btree (superseded_by_fiscal_document_id)' THEN
    RAISE EXCEPTION 'incompatible fiscal_documents_superseded_by_idx: %', existing_indexdef;
  END IF;
END $$;


-- 20261108000000_add_accepted_fiscal_package_delivery eb2f049faa1fa1a1ff3ba0daf1a8c7d20e666b32a53d48a1ef8d54dbae3d7f10
-- AFPR: distinct accepted package delivery kind; no fiscal artifact mutation.
ALTER TYPE "DocumentDeliveryKind" ADD VALUE IF NOT EXISTS 'ACCEPTED_FISCAL_PACKAGE';


-- 20261109000000_reconcile_fiscal_idempotency_api_key_scope ba83a2f5b050ecdd6a46905af4c5f7ae76195f2c1d5f4009f6a1b1e4710cf36d
-- Reconcile a local historical idempotency index drift without recreating the
-- unavailable 20261103000000_fix_idempotency_api_key_rotation migration.
--
-- Expected legacy state:
--   (tenant_id, company_id, operation, key)
-- Canonical state from 20260911143000_fiscal_idempotency_scope:
--   (tenant_id, company_id, api_key_id, operation, key)
--
-- This migration intentionally fails closed for any other index definition or
-- for canonical-key duplicates before dropping the legacy unique index.

DO $$
DECLARE
  legacy_indexdef text;
  canonical_indexdef text;
BEGIN
  SELECT indexdef
    INTO legacy_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_operation_key';

  SELECT indexdef
    INTO canonical_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_api_key_operation_key';

  IF canonical_indexdef IS NOT NULL THEN
    IF canonical_indexdef <> 'CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_api_key_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, api_key_id, operation, key)' THEN
      RAISE EXCEPTION
        'incompatible fiscal_idempotency_keys_tenant_company_api_key_operation_key: %',
        canonical_indexdef;
    END IF;

    IF legacy_indexdef IS NOT NULL THEN
      RAISE EXCEPTION
        'both canonical and legacy fiscal idempotency unique indexes exist';
    END IF;

    RETURN;
  END IF;

  IF legacy_indexdef IS NULL THEN
    RAISE EXCEPTION
      'missing expected fiscal_idempotency_keys_tenant_company_operation_key';
  END IF;

  IF legacy_indexdef <> 'CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, operation, key)' THEN
    RAISE EXCEPTION
      'incompatible fiscal_idempotency_keys_tenant_company_operation_key: %',
      legacy_indexdef;
  END IF;

  IF EXISTS (
    SELECT 1
    FROM "fiscal_idempotency_keys"
    GROUP BY "tenant_id", "company_id", "api_key_id", "operation", "key"
    HAVING count(*) > 1
  ) THEN
    RAISE EXCEPTION
      'canonical fiscal idempotency key duplicates exist';
  END IF;
END $$;

DROP INDEX IF EXISTS "fiscal_idempotency_keys_tenant_company_operation_key";

CREATE UNIQUE INDEX IF NOT EXISTS "fiscal_idempotency_keys_tenant_company_api_key_operation_key"
  ON "fiscal_idempotency_keys"("tenant_id", "company_id", "api_key_id", "operation", "key");

DO $$
DECLARE
  canonical_indexdef text;
BEGIN
  SELECT indexdef
    INTO canonical_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_api_key_operation_key';

  IF canonical_indexdef <> 'CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_api_key_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, api_key_id, operation, key)' THEN
    RAISE EXCEPTION
      'incompatible canonical fiscal idempotency index after reconciliation: %',
      canonical_indexdef;
  END IF;
END $$;

-- 20261110000000_make_fiscal_idempotency_rotation_safe ea43d0566814497ae1bd0ca5b37905c6d9215098f90cf33046897b26ec9dd7cf
-- Wave 1 / FO-TASK-005: make the fiscal idempotency namespace stable across
-- API-key rotation. The api_key_id column is intentionally retained as immutable
-- audit metadata and receives a non-unique lookup index.
--
-- Accepted starting states are deliberately narrow:
--   1. the API-key-scoped index restored by
--      20261109000000_reconcile_fiscal_idempotency_api_key_scope; or
--   2. the exact stable index state proven to have preceded that reconciliation.
--
-- No reservation is deleted, merged, or rewritten. The table lock closes the
-- old-key/new-key insertion window while uniqueness changes. Any duplicate
-- logical reservation or unexpected index definition aborts before DDL.

BEGIN;

LOCK TABLE "fiscal_idempotency_keys" IN SHARE ROW EXCLUSIVE MODE;

DO $$
DECLARE
  stable_indexdef text;
  key_scoped_indexdef text;
BEGIN
  SELECT indexdef
    INTO stable_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_operation_key';

  SELECT indexdef
    INTO key_scoped_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_api_key_operation_key';

  IF stable_indexdef IS NOT NULL
     AND stable_indexdef <> 'CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, operation, key)' THEN
    RAISE EXCEPTION
      'incompatible fiscal_idempotency_keys_tenant_company_operation_key: %',
      stable_indexdef;
  END IF;

  IF key_scoped_indexdef IS NOT NULL
     AND key_scoped_indexdef <> 'CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_api_key_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, api_key_id, operation, key)' THEN
    RAISE EXCEPTION
      'incompatible fiscal_idempotency_keys_tenant_company_api_key_operation_key: %',
      key_scoped_indexdef;
  END IF;

  IF stable_indexdef IS NULL AND key_scoped_indexdef IS NULL THEN
    RAISE EXCEPTION 'missing recognized fiscal idempotency unique index';
  END IF;

  IF stable_indexdef IS NOT NULL AND key_scoped_indexdef IS NOT NULL THEN
    RAISE EXCEPTION 'both stable and API-key-scoped fiscal idempotency indexes exist';
  END IF;

  IF EXISTS (
    SELECT 1
    FROM "fiscal_idempotency_keys"
    GROUP BY "tenant_id", "company_id", "operation", "key"
    HAVING count(*) > 1
  ) THEN
    RAISE EXCEPTION
      'rotation-safe fiscal idempotency preflight failed: duplicate tenant/company/operation/key reservations exist';
  END IF;
END $$;

DROP INDEX IF EXISTS "fiscal_idempotency_keys_tenant_company_api_key_operation_key";

CREATE UNIQUE INDEX IF NOT EXISTS "fiscal_idempotency_keys_tenant_company_operation_key"
  ON "fiscal_idempotency_keys"("tenant_id", "company_id", "operation", "key");

CREATE INDEX IF NOT EXISTS "fiscal_idempotency_keys_api_key_idx"
  ON "fiscal_idempotency_keys"("api_key_id");

DO $$
DECLARE
  stable_indexdef text;
  key_scoped_indexdef text;
BEGIN
  SELECT indexdef
    INTO stable_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_operation_key';

  SELECT indexdef
    INTO key_scoped_indexdef
  FROM pg_indexes
  WHERE schemaname = 'public'
    AND tablename = 'fiscal_idempotency_keys'
    AND indexname = 'fiscal_idempotency_keys_tenant_company_api_key_operation_key';

  IF stable_indexdef <> 'CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, operation, key)' THEN
    RAISE EXCEPTION
      'incompatible stable fiscal idempotency index after rotation-safe transition: %',
      stable_indexdef;
  END IF;

  IF key_scoped_indexdef IS NOT NULL THEN
    RAISE EXCEPTION
      'API-key-scoped fiscal idempotency index remains after rotation-safe transition: %',
      key_scoped_indexdef;
  END IF;
END $$;

COMMIT;


-- 20261111090000_lab_corrective_note_types 08c76ab165dd93686a8271aef8f4428561ca8e646c1cc71c97acafb80e677a12
-- Separate transaction: PostgreSQL must commit new enum values before they are used.
ALTER TYPE "FiscalDocumentType" ADD VALUE IF NOT EXISTS 'CREDIT_NOTE';
ALTER TYPE "FiscalDocumentType" ADD VALUE IF NOT EXISTS 'DEBIT_NOTE';


-- 20261111100000_lab_corrective_notes 5f8221207747945e75c992df7c3e96aea8f35531730a08802f4062675f43af8b
-- Additive technical storage. Applying this migration never enables note issuance.
ALTER TABLE "fiscal_documents"
  ADD COLUMN "source_fiscal_document_id" UUID,
  ADD COLUMN "reference_snapshot" JSONB;
ALTER TABLE "fiscal_documents"
  ADD CONSTRAINT "fiscal_documents_source_fkey"
  FOREIGN KEY ("source_fiscal_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT;
ALTER TABLE "fiscal_documents"
  ADD CONSTRAINT "fiscal_notes_lab_shape_check"
  CHECK ("type" NOT IN ('CREDIT_NOTE', 'DEBIT_NOTE') OR
    ("environment" = 'SANDBOX' AND "source_fiscal_document_id" IS NOT NULL AND "reference_snapshot" IS NOT NULL));
CREATE INDEX "fiscal_documents_source_scope_idx"
  ON "fiscal_documents"("tenant_id", "company_id", "source_fiscal_document_id");

CREATE TABLE "fiscal_note_audit" (
  "id" UUID NOT NULL PRIMARY KEY,
  "tenant_id" UUID NOT NULL,
  "company_id" UUID NOT NULL,
  "fiscal_document_id" UUID NOT NULL REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT,
  "source_document_id" UUID NOT NULL,
  "api_key_id" UUID NOT NULL,
  "action" VARCHAR(60) NOT NULL,
  "request_hash" CHAR(64) NOT NULL,
  "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX "fiscal_note_audit_tenant_id_company_id_source_document_id_idx"
  ON "fiscal_note_audit"("tenant_id", "company_id", "source_document_id");


-- 20261112000000_add_fiscal_onboarding_v1 1fbf1648df3127425d73017bff1f6f2eefeb841a67b6baf6c3e9ab089d0d092d
-- Wave 3 / FO-TASK-015, FO-TASK-019.
-- Additive, forward-only fiscal onboarding persistence. This migration does not
-- modify fiscal documents, idempotency reservations, claves, consecutives or
-- sequence values.

DO $$
BEGIN
  IF EXISTS (
    SELECT 1
    FROM fiscal_issuance_points
    WHERE active = true AND is_default = true
    GROUP BY tenant_id, company_id, environment
    HAVING count(*) > 1
  ) THEN
    RAISE EXCEPTION
      'wave3 preflight failed: multiple active default issuance points exist for one tenant/company/environment';
  END IF;
END $$;

ALTER TABLE api_keys
  ADD COLUMN integration_profile varchar(80);

ALTER TABLE api_keys
  ADD CONSTRAINT api_keys_integration_profile_check
  CHECK (integration_profile IS NULL OR integration_profile = 'inventori-fiscal-v1');

CREATE TABLE fiscal_integration_associations (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  company_id uuid NOT NULL,
  provider varchar(40) NOT NULL DEFAULT 'INVENTORI',
  external_company_key varchar(128) NOT NULL,
  profile_version varchar(80) NOT NULL DEFAULT 'inventori-fiscal-v1',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_integration_associations_tenant_id_fkey
    FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_integration_associations_company_id_fkey
    FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_integration_associations_profile_check
    CHECK (profile_version = 'inventori-fiscal-v1')
);

CREATE UNIQUE INDEX fiscal_integration_associations_company_id_key
  ON fiscal_integration_associations(company_id);
CREATE UNIQUE INDEX fiscal_integration_associations_tenant_provider_external_key
  ON fiscal_integration_associations(tenant_id, provider, external_company_key);
CREATE INDEX fiscal_integration_associations_tenant_company_idx
  ON fiscal_integration_associations(tenant_id, company_id);

CREATE TABLE fiscal_branches (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  company_id uuid NOT NULL,
  environment "HaciendaEnvironment" NOT NULL,
  code char(3) NOT NULL,
  name varchar(120) NOT NULL,
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_branches_tenant_id_fkey
    FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_branches_company_id_fkey
    FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_branches_code_check CHECK (code ~ '^[0-9]{3}$')
);

CREATE UNIQUE INDEX fiscal_branches_company_environment_code_key
  ON fiscal_branches(company_id, environment, code);
CREATE INDEX fiscal_branches_tenant_company_environment_active_idx
  ON fiscal_branches(tenant_id, company_id, environment, active);

CREATE TABLE fiscal_terminals (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  company_id uuid NOT NULL,
  branch_id uuid NOT NULL,
  environment "HaciendaEnvironment" NOT NULL,
  code char(5) NOT NULL,
  name varchar(120) NOT NULL,
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_terminals_tenant_id_fkey
    FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_terminals_company_id_fkey
    FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_terminals_branch_id_fkey
    FOREIGN KEY (branch_id) REFERENCES fiscal_branches(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_terminals_code_check CHECK (code ~ '^[0-9]{5}$')
);

CREATE UNIQUE INDEX fiscal_terminals_branch_code_key ON fiscal_terminals(branch_id, code);
CREATE INDEX fiscal_terminals_tenant_company_environment_active_idx
  ON fiscal_terminals(tenant_id, company_id, environment, active);

ALTER TABLE fiscal_issuance_points
  ADD COLUMN branch_id uuid,
  ADD COLUMN terminal_id uuid;

INSERT INTO fiscal_branches (id, tenant_id, company_id, environment, code, name, active, created_at, updated_at)
SELECT (
    substr(md5(company_id::text || ':' || environment::text || ':' || branch_code), 1, 8) || '-' ||
    substr(md5(company_id::text || ':' || environment::text || ':' || branch_code), 9, 4) || '-' ||
    substr(md5(company_id::text || ':' || environment::text || ':' || branch_code), 13, 4) || '-' ||
    substr(md5(company_id::text || ':' || environment::text || ':' || branch_code), 17, 4) || '-' ||
    substr(md5(company_id::text || ':' || environment::text || ':' || branch_code), 21, 12)
  )::uuid,
  tenant_id, company_id, environment, branch_code,
  coalesce(min(name), 'Fiscal branch ' || branch_code), bool_or(active), min(created_at), max(updated_at)
FROM fiscal_issuance_points
GROUP BY tenant_id, company_id, environment, branch_code;

INSERT INTO fiscal_terminals (id, tenant_id, company_id, branch_id, environment, code, name, active, created_at, updated_at)
SELECT (
    substr(md5(p.company_id::text || ':' || p.environment::text || ':' || p.branch_code || ':' || p.terminal_code), 1, 8) || '-' ||
    substr(md5(p.company_id::text || ':' || p.environment::text || ':' || p.branch_code || ':' || p.terminal_code), 9, 4) || '-' ||
    substr(md5(p.company_id::text || ':' || p.environment::text || ':' || p.branch_code || ':' || p.terminal_code), 13, 4) || '-' ||
    substr(md5(p.company_id::text || ':' || p.environment::text || ':' || p.branch_code || ':' || p.terminal_code), 17, 4) || '-' ||
    substr(md5(p.company_id::text || ':' || p.environment::text || ':' || p.branch_code || ':' || p.terminal_code), 21, 12)
  )::uuid,
  p.tenant_id, p.company_id, b.id, p.environment, p.terminal_code,
  coalesce(p.name, 'Fiscal terminal ' || p.terminal_code), p.active, p.created_at, p.updated_at
FROM fiscal_issuance_points p
JOIN fiscal_branches b
  ON b.company_id = p.company_id AND b.environment = p.environment AND b.code = p.branch_code;

UPDATE fiscal_issuance_points p
SET branch_id = b.id, terminal_id = t.id
FROM fiscal_branches b
JOIN fiscal_terminals t ON t.branch_id = b.id
WHERE b.company_id = p.company_id
  AND b.environment = p.environment
  AND b.code = p.branch_code
  AND t.code = p.terminal_code;

ALTER TABLE fiscal_issuance_points
  ADD CONSTRAINT fiscal_issuance_points_branch_id_fkey
    FOREIGN KEY (branch_id) REFERENCES fiscal_branches(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  ADD CONSTRAINT fiscal_issuance_points_terminal_id_fkey
    FOREIGN KEY (terminal_id) REFERENCES fiscal_terminals(id) ON UPDATE CASCADE ON DELETE RESTRICT;

CREATE INDEX fiscal_issuance_points_branch_id_idx ON fiscal_issuance_points(branch_id);
CREATE INDEX fiscal_issuance_points_terminal_id_idx ON fiscal_issuance_points(terminal_id);
CREATE UNIQUE INDEX fiscal_issuance_points_one_active_default_per_environment
  ON fiscal_issuance_points(tenant_id, company_id, environment)
  WHERE active = true AND is_default = true;


-- 20261113000000_allow_inventori_bootstrap_profile 209706e4b76e63c6435d1a623f620f2596cdee1b2defd379ba68c8b429b7e0a2
ALTER TABLE api_keys
  DROP CONSTRAINT api_keys_integration_profile_check;

ALTER TABLE api_keys
  ADD CONSTRAINT api_keys_integration_profile_check
  CHECK (
    integration_profile IS NULL
    OR integration_profile IN ('inventori-fiscal-v1', 'inventori-bootstrap-v1')
  );


-- 20261114000000_w1_d2_consumer_m2m_lab b8f17aa80b65571e436f71a8c553229899c5847056bf4011b8c383807bdaeaab
-- W1-D2 laboratory expand migration. Apply only through the guarded disposable
-- PostgreSQL harness until ADR-BIL-011/012 and the DBA gate are formally approved.
-- Existing v1 association, reservation, credentials, documents and indexes remain.

CREATE UNIQUE INDEX companies_id_tenant_v2_key ON companies(id, tenant_id);
CREATE UNIQUE INDEX api_keys_id_tenant_v2_key ON api_keys(id, tenant_id);

ALTER TABLE api_keys DROP CONSTRAINT api_keys_integration_profile_check;
ALTER TABLE api_keys ADD CONSTRAINT api_keys_integration_profile_check
  CHECK (integration_profile IS NULL OR integration_profile IN
    ('inventori-fiscal-v1', 'inventori-bootstrap-v1', 'billing-consumer-v2'));

CREATE TABLE fiscal_consumers (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  provider varchar(64) NOT NULL,
  external_consumer_key varchar(128) NOT NULL,
  status varchar(16) NOT NULL DEFAULT 'ACTIVE',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_consumers_tenant_fkey FOREIGN KEY (tenant_id)
    REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumers_status_check CHECK (status IN ('ACTIVE', 'SUSPENDED')),
  CONSTRAINT fiscal_consumers_provider_check CHECK (provider ~ '^[A-Z][A-Z0-9_]{1,63}$'),
  CONSTRAINT fiscal_consumers_external_key_check CHECK (length(btrim(external_consumer_key)) > 0)
);
CREATE UNIQUE INDEX fiscal_consumers_tenant_provider_external_key
  ON fiscal_consumers(tenant_id, provider, external_consumer_key);
CREATE UNIQUE INDEX fiscal_consumers_id_tenant_key ON fiscal_consumers(id, tenant_id);

CREATE TABLE fiscal_consumer_companies (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  consumer_id uuid NOT NULL,
  company_id uuid NOT NULL,
  external_company_key varchar(128) NOT NULL,
  status varchar(16) NOT NULL DEFAULT 'ACTIVE',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_consumer_companies_tenant_fkey FOREIGN KEY (tenant_id)
    REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_companies_consumer_fkey FOREIGN KEY (consumer_id, tenant_id)
    REFERENCES fiscal_consumers(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_companies_company_fkey FOREIGN KEY (company_id, tenant_id)
    REFERENCES companies(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_companies_status_check CHECK (status IN ('ACTIVE', 'SUSPENDED')),
  CONSTRAINT fiscal_consumer_companies_external_key_check CHECK (length(btrim(external_company_key)) > 0)
);
CREATE UNIQUE INDEX fiscal_consumer_companies_tenant_consumer_company_key
  ON fiscal_consumer_companies(tenant_id, consumer_id, company_id);
CREATE UNIQUE INDEX fiscal_consumer_companies_tenant_consumer_external_key
  ON fiscal_consumer_companies(tenant_id, consumer_id, external_company_key);
CREATE UNIQUE INDEX fiscal_consumer_companies_id_tenant_key
  ON fiscal_consumer_companies(id, tenant_id);

CREATE TABLE fiscal_consumer_associations (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  consumer_company_id uuid NOT NULL,
  environment "HaciendaEnvironment" NOT NULL,
  status varchar(16) NOT NULL DEFAULT 'ACTIVE',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_consumer_associations_tenant_fkey FOREIGN KEY (tenant_id)
    REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_associations_mapping_fkey FOREIGN KEY (consumer_company_id, tenant_id)
    REFERENCES fiscal_consumer_companies(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_associations_status_check CHECK (status IN ('ACTIVE', 'SUSPENDED'))
);
CREATE UNIQUE INDEX fiscal_consumer_associations_company_environment_key
  ON fiscal_consumer_associations(consumer_company_id, environment);
CREATE UNIQUE INDEX fiscal_consumer_associations_id_tenant_key
  ON fiscal_consumer_associations(id, tenant_id);
CREATE UNIQUE INDEX fiscal_consumer_associations_id_tenant_environment_key
  ON fiscal_consumer_associations(id, tenant_id, environment);

CREATE TABLE fiscal_consumer_key_bindings (
  api_key_id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  association_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT fiscal_consumer_key_bindings_tenant_fkey FOREIGN KEY (tenant_id)
    REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_key_bindings_key_fkey FOREIGN KEY (api_key_id, tenant_id)
    REFERENCES api_keys(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_consumer_key_bindings_association_fkey FOREIGN KEY (association_id, tenant_id)
    REFERENCES fiscal_consumer_associations(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
);
CREATE UNIQUE INDEX fiscal_consumer_key_bindings_key_tenant_key
  ON fiscal_consumer_key_bindings(api_key_id, tenant_id);
CREATE INDEX fiscal_consumer_key_bindings_association_idx
  ON fiscal_consumer_key_bindings(association_id, tenant_id);

-- A binding cannot reuse an Inventori key or cross the TEST/LIVE environment.
CREATE FUNCTION billing_validate_consumer_v2_key_binding() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE key_profile text; key_environment "ApiKeyEnv"; association_environment "HaciendaEnvironment";
BEGIN
  SELECT integration_profile, environment INTO key_profile, key_environment
    FROM api_keys WHERE id = NEW.api_key_id AND tenant_id = NEW.tenant_id;
  SELECT environment INTO association_environment
    FROM fiscal_consumer_associations WHERE id = NEW.association_id AND tenant_id = NEW.tenant_id;
  IF key_profile IS DISTINCT FROM 'billing-consumer-v2'
     OR (key_environment = 'TEST' AND association_environment IS DISTINCT FROM 'SANDBOX')
     OR (key_environment = 'LIVE' AND association_environment IS DISTINCT FROM 'PRODUCTION') THEN
    RAISE EXCEPTION 'invalid v2 credential binding' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER fiscal_consumer_key_binding_validate
  BEFORE INSERT OR UPDATE ON fiscal_consumer_key_bindings
  FOR EACH ROW EXECUTE FUNCTION billing_validate_consumer_v2_key_binding();

CREATE FUNCTION billing_protect_bound_consumer_v2_key() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM fiscal_consumer_key_bindings WHERE api_key_id = OLD.id)
     AND (NEW.integration_profile IS DISTINCT FROM OLD.integration_profile
          OR NEW.environment IS DISTINCT FROM OLD.environment
          OR NEW.tenant_id IS DISTINCT FROM OLD.tenant_id) THEN
    RAISE EXCEPTION 'bound v2 key identity is immutable' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER api_keys_protect_bound_consumer_v2_key
  BEFORE UPDATE ON api_keys FOR EACH ROW
  EXECUTE FUNCTION billing_protect_bound_consumer_v2_key();

CREATE TABLE fiscal_idempotency_keys_v2 (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  association_id uuid NOT NULL,
  environment "HaciendaEnvironment" NOT NULL,
  operation varchar(60) NOT NULL,
  key varchar(128) NOT NULL,
  request_hash_version varchar(80) NOT NULL,
  request_hash char(64) NOT NULL,
  state varchar(32) NOT NULL DEFAULT 'RESERVED',
  fiscal_document_id uuid,
  first_api_key_id uuid,
  attempt_count integer NOT NULL DEFAULT 0,
  lease_expires_at timestamptz,
  version integer NOT NULL DEFAULT 0,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL,
  CONSTRAINT fiscal_idempotency_keys_v2_tenant_fkey FOREIGN KEY (tenant_id)
    REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT,
  CONSTRAINT fiscal_idempotency_keys_v2_association_fkey
    FOREIGN KEY (association_id, tenant_id, environment)
    REFERENCES fiscal_consumer_associations(id, tenant_id, environment)
    ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_idempotency_keys_v2_document_fkey FOREIGN KEY (fiscal_document_id)
    REFERENCES fiscal_documents(id) ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_idempotency_keys_v2_first_key_fkey FOREIGN KEY (first_api_key_id, tenant_id)
    REFERENCES api_keys(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT,
  CONSTRAINT fiscal_idempotency_keys_v2_operation_check CHECK (operation = 'CREATE_INVOICE'),
  CONSTRAINT fiscal_idempotency_keys_v2_key_check CHECK (length(btrim(key)) > 0),
  CONSTRAINT fiscal_idempotency_keys_v2_hash_version_check
    CHECK (request_hash_version ~ '^[a-z][a-z0-9.-]*$'),
  CONSTRAINT fiscal_idempotency_keys_v2_hash_check CHECK (request_hash ~ '^[a-fA-F0-9]{64}$'),
  CONSTRAINT fiscal_idempotency_keys_v2_state_check
    CHECK (state IN ('RESERVED', 'COMMITTED', 'RECOVERY_REQUIRED', 'ABORTED_BEFORE_ALLOCATION')),
  CONSTRAINT fiscal_idempotency_keys_v2_state_document_check
    CHECK ((state = 'COMMITTED' AND fiscal_document_id IS NOT NULL)
      OR (state IN ('RESERVED', 'ABORTED_BEFORE_ALLOCATION') AND fiscal_document_id IS NULL)
      OR state = 'RECOVERY_REQUIRED'),
  CONSTRAINT fiscal_idempotency_keys_v2_counters_check
    CHECK (attempt_count >= 0 AND version >= 0)
);
CREATE UNIQUE INDEX fiscal_idempotency_keys_v2_namespace_key
  ON fiscal_idempotency_keys_v2(association_id, environment, operation, key);
CREATE INDEX fiscal_idempotency_keys_v2_recovery_idx
  ON fiscal_idempotency_keys_v2(tenant_id, association_id, state, lease_expires_at);

-- Nullable origin columns preserve every historical v1 document untouched.
ALTER TABLE fiscal_documents
  ADD COLUMN origin_consumer_id uuid,
  ADD COLUMN origin_association_id uuid,
  ADD CONSTRAINT fiscal_documents_v2_origin_pair_check
    CHECK ((origin_consumer_id IS NULL) = (origin_association_id IS NULL)),
  ADD CONSTRAINT fiscal_documents_v2_origin_consumer_fkey
    FOREIGN KEY (origin_consumer_id, tenant_id) REFERENCES fiscal_consumers(id, tenant_id)
    ON UPDATE RESTRICT ON DELETE RESTRICT,
  ADD CONSTRAINT fiscal_documents_v2_origin_association_fkey
    FOREIGN KEY (origin_association_id, tenant_id, environment)
    REFERENCES fiscal_consumer_associations(id, tenant_id, environment)
    ON UPDATE RESTRICT ON DELETE RESTRICT;
CREATE INDEX fiscal_documents_v2_origin_idx
  ON fiscal_documents(tenant_id, origin_association_id, created_at DESC);

CREATE FUNCTION billing_validate_v2_document_origin() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.origin_association_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM fiscal_consumer_associations a
      JOIN fiscal_consumer_companies m ON m.id = a.consumer_company_id
    WHERE a.id = NEW.origin_association_id AND a.tenant_id = NEW.tenant_id
      AND a.environment = NEW.environment AND m.consumer_id = NEW.origin_consumer_id
      AND m.company_id = NEW.company_id
  ) THEN
    RAISE EXCEPTION 'v2 document origin does not match consumer and issuer' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER fiscal_documents_validate_v2_origin
  BEFORE INSERT OR UPDATE OF origin_consumer_id, origin_association_id, company_id, tenant_id, environment
  ON fiscal_documents FOR EACH ROW
  EXECUTE FUNCTION billing_validate_v2_document_origin();


-- 20261115000000_w2_b2_terminal_operation_state 736faf4094c478262bcda95eb0751b85dd02c2d11884bbdf7e672afff09ddd63
-- W2-B2 lab: represent a terminal XML validation failure after allocation.
-- This versioned migration is exercised only on disposable PostgreSQL in W2-B2.
ALTER TABLE fiscal_idempotency_keys_v2
  DROP CONSTRAINT fiscal_idempotency_keys_v2_state_check,
  DROP CONSTRAINT fiscal_idempotency_keys_v2_state_document_check;

ALTER TABLE fiscal_idempotency_keys_v2
  ADD CONSTRAINT fiscal_idempotency_keys_v2_state_check
    CHECK (state IN ('RESERVED', 'COMMITTED', 'RECOVERY_REQUIRED',
      'ABORTED_BEFORE_ALLOCATION', 'FAILED_TERMINAL')),
  ADD CONSTRAINT fiscal_idempotency_keys_v2_state_document_check
    CHECK ((state IN ('COMMITTED', 'FAILED_TERMINAL') AND fiscal_document_id IS NOT NULL)
      OR (state IN ('RESERVED', 'ABORTED_BEFORE_ALLOCATION') AND fiscal_document_id IS NULL)
      OR state = 'RECOVERY_REQUIRED');


-- 20261116000000_w3_a_corrective_lab 492c144ac9700dcc53e9a2f1237f3ff46994c6078f40c1351d96efb67bdd776f
-- W3-A disposable laboratory only. Note type and source columns already come
-- from 20261111090000/20261111100000 in the combined migration history.
ALTER TABLE fiscal_idempotency_keys_v2
  DROP CONSTRAINT fiscal_idempotency_keys_v2_operation_check;
ALTER TABLE fiscal_idempotency_keys_v2
  ADD CONSTRAINT fiscal_idempotency_keys_v2_operation_check
    CHECK (operation IN ('CREATE_INVOICE', 'CREATE_CREDIT_NOTE', 'CREATE_DEBIT_NOTE'));


-- 20261117000000_cancellation_reversal_lab ad54e2b05c7b6af8d1728540c60fdf4ef115bbe83a36754051cba042885f9a5d
-- Additive laboratory orchestration. No fiscal document, v1 route or existing ledger is altered.
CREATE TABLE "fiscal_cancellation_workflows" (
    "id" UUID NOT NULL,
    "tenant_id" UUID NOT NULL,
    "company_id" UUID NOT NULL,
    "environment" "HaciendaEnvironment" NOT NULL,
    "consumer_id" UUID NOT NULL,
    "association_id" UUID NOT NULL,
    "original_document_id" UUID NOT NULL,
    "cancellation_note_id" UUID,
    "replacement_document_id" UUID,
    "replacement_cancellation_note_id" UUID,
    "reversal_note_id" UUID,
    "state" VARCHAR(64) NOT NULL,
    "reason" VARCHAR(180) NOT NULL,
    "cancellation_key" VARCHAR(128) NOT NULL,
    "cancellation_hash" CHAR(64) NOT NULL,
    "draft_key" VARCHAR(128),
    "draft_hash" CHAR(64),
    "replacement_draft" JSONB,
    "replacement_observation" VARCHAR(180),
    "confirm_key" VARCHAR(128),
    "confirm_hash" CHAR(64),
    "reversal_key" VARCHAR(128),
    "reversal_hash" CHAR(64),
    "reversal_plan" JSONB,
    "version" INTEGER NOT NULL DEFAULT 0,
    "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "updated_at" TIMESTAMP(3) NOT NULL,
    CONSTRAINT "fiscal_cancellation_workflows_pkey" PRIMARY KEY ("id"),
    CONSTRAINT "fcw_sandbox_only" CHECK ("environment" = 'SANDBOX'::"HaciendaEnvironment"),
    CONSTRAINT "fcw_reason_required" CHECK (length(trim("reason")) BETWEEN 3 AND 180),
    CONSTRAINT "fcw_state_known" CHECK ("state" IN (
      'CANCEL_REQUESTED', 'CREDIT_NOTE_PENDING', 'CREDIT_NOTE_ACCEPTED', 'CANCELLED',
      'REPLACEMENT_DRAFT', 'REPLACEMENT_ISSUED', 'REVERSAL_REQUESTED',
      'REPLACEMENT_CANCELLATION_PENDING', 'REPLACEMENT_CANCELLATION_ACCEPTED',
      'DEBIT_NOTE_PENDING', 'DEBIT_NOTE_ACCEPTED', 'REVERSAL_COMPLETED',
      'RECOVERY_REQUIRED', 'BLOCKED_FISCAL_POLICY'
    ))
);

CREATE UNIQUE INDEX "fcw_original_doc_key" ON "fiscal_cancellation_workflows"("original_document_id");
CREATE UNIQUE INDEX "fcw_cancel_note_key" ON "fiscal_cancellation_workflows"("cancellation_note_id");
CREATE UNIQUE INDEX "fcw_replacement_doc_key" ON "fiscal_cancellation_workflows"("replacement_document_id");
CREATE UNIQUE INDEX "fcw_replacement_nc_key" ON "fiscal_cancellation_workflows"("replacement_cancellation_note_id");
CREATE UNIQUE INDEX "fcw_reversal_nd_key" ON "fiscal_cancellation_workflows"("reversal_note_id");
CREATE INDEX "fcw_scope_state_idx" ON "fiscal_cancellation_workflows"("tenant_id", "company_id", "association_id", "state");

ALTER TABLE "fiscal_cancellation_workflows" ADD CONSTRAINT "fcw_original_doc_fkey"
  FOREIGN KEY ("original_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_cancellation_workflows" ADD CONSTRAINT "fcw_cancel_note_fkey"
  FOREIGN KEY ("cancellation_note_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_cancellation_workflows" ADD CONSTRAINT "fcw_replacement_doc_fkey"
  FOREIGN KEY ("replacement_document_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_cancellation_workflows" ADD CONSTRAINT "fcw_replacement_nc_fkey"
  FOREIGN KEY ("replacement_cancellation_note_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_cancellation_workflows" ADD CONSTRAINT "fcw_reversal_nd_fkey"
  FOREIGN KEY ("reversal_note_id") REFERENCES "fiscal_documents"("id") ON DELETE RESTRICT ON UPDATE CASCADE;


-- 20261118000000_billing_v2_fe_te_lab 0db23759ce22a592f19c3b6da11b7be2bfeb77e6f8e464ef91da1eacf77c39b5
-- Test-only M2M v2 operation namespace for electronic tickets. Existing FE and
-- corrective operations remain valid. No fiscal document tables are changed.
ALTER TABLE fiscal_idempotency_keys_v2
  DROP CONSTRAINT fiscal_idempotency_keys_v2_operation_check;

ALTER TABLE fiscal_idempotency_keys_v2
  ADD CONSTRAINT fiscal_idempotency_keys_v2_operation_check
    CHECK (operation IN ('CREATE_INVOICE', 'CREATE_TICKET', 'CREATE_CREDIT_NOTE', 'CREATE_DEBIT_NOTE'));


-- 20261119000000_spec09_secure_onboarding c79d1c7928fcd076db82769111e8c81cb84fc767b87c76932bb838d19b361c5c
CREATE TABLE "fiscal_onboarding_mutations_v2" (
    "id" UUID NOT NULL,
    "tenant_id" UUID NOT NULL,
    "company_id" UUID NOT NULL,
    "association_id" UUID NOT NULL,
    "environment" "HaciendaEnvironment" NOT NULL,
    "operation" VARCHAR(40) NOT NULL,
    "idempotency_key" VARCHAR(128) NOT NULL,
    "request_digest" CHAR(64) NOT NULL,
    "state" VARCHAR(40) NOT NULL,
    "new_secret_references" JSONB NOT NULL,
    "retired_secret_references" JSONB NOT NULL,
    "response" JSONB,
    "created_at" TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "updated_at" TIMESTAMP(3) NOT NULL,
    CONSTRAINT "fiscal_onboarding_mutations_v2_pkey" PRIMARY KEY ("id"),
    CONSTRAINT "fiscal_onboarding_mutation_v2_state_check" CHECK ("state" IN ('STAGED', 'COMMITTED', 'COMMITTED_CLEANUP_PENDING', 'COMPENSATED', 'RECOVERY_REQUIRED')),
    CONSTRAINT "fiscal_onboarding_mutation_v2_operation_check" CHECK ("operation" IN ('CERTIFICATE_UPLOAD', 'CREDENTIALS_CONFIGURE', 'CREDENTIALS_ROTATE'))
);

CREATE UNIQUE INDEX "fiscal_onboarding_mutation_v2_idempotency_key" ON "fiscal_onboarding_mutations_v2"("association_id", "operation", "idempotency_key");
CREATE INDEX "fiscal_onboarding_mutation_v2_recovery_idx" ON "fiscal_onboarding_mutations_v2"("state", "updated_at");
CREATE INDEX "fiscal_onboarding_mutation_v2_scope_idx" ON "fiscal_onboarding_mutations_v2"("tenant_id", "company_id", "environment");
ALTER TABLE "fiscal_onboarding_mutations_v2" ADD CONSTRAINT "fiscal_onboarding_mutation_v2_tenant_fkey" FOREIGN KEY ("tenant_id") REFERENCES "tenants"("id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_onboarding_mutations_v2" ADD CONSTRAINT "fiscal_onboarding_mutation_v2_company_fkey" FOREIGN KEY ("company_id", "tenant_id") REFERENCES "companies"("id", "tenant_id") ON DELETE RESTRICT ON UPDATE CASCADE;
ALTER TABLE "fiscal_onboarding_mutations_v2" ADD CONSTRAINT "fiscal_onboarding_mutation_v2_association_fkey" FOREIGN KEY ("association_id", "tenant_id", "environment") REFERENCES "fiscal_consumer_associations"("id", "tenant_id", "environment") ON DELETE RESTRICT ON UPDATE CASCADE;


-- 20261120000000_spec09_fiscal_profile_draft 283ea68edfe6864e8a92ccbee4632d50d5f3adfcf55c583dddfce2bf8f9adb40
-- Allow an issuer to save its fiscal address and contact before verified
-- economic activities are available. Existing values are preserved.
ALTER TABLE "company_fiscal_profiles" ALTER COLUMN "economic_activity_code" DROP NOT NULL;


-- 20261120000000_spec09_self_service_lab 7fdf2f59c2ed0981766fd260fc803b0a52dee335b54b21b485da30ff60c63204
-- Laboratory-only enrollment profile. Apply only in guarded disposable PostgreSQL.
ALTER TABLE api_keys DROP CONSTRAINT api_keys_integration_profile_check;
ALTER TABLE api_keys ADD CONSTRAINT api_keys_integration_profile_check
  CHECK (integration_profile IS NULL OR integration_profile IN
    ('inventori-fiscal-v1', 'inventori-bootstrap-v1', 'billing-consumer-v2',
     'affiliations-enrollment-v2'));

ALTER TABLE fiscal_onboarding_mutations_v2
  DROP CONSTRAINT fiscal_onboarding_mutation_v2_operation_check;
ALTER TABLE fiscal_onboarding_mutations_v2
  ADD CONSTRAINT fiscal_onboarding_mutation_v2_operation_check
  CHECK (operation IN ('CERTIFICATE_UPLOAD', 'CREDENTIALS_CONFIGURE',
                       'CREDENTIALS_ROTATE', 'INITIAL_ENROLLMENT'));

CREATE OR REPLACE FUNCTION billing_validate_consumer_v2_key_binding() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
  key_profile text;
  key_name text;
  key_environment "ApiKeyEnv";
  association_environment "HaciendaEnvironment";
  association_company_id uuid;
  external_company_key text;
BEGIN
  SELECT integration_profile, name, environment
    INTO key_profile, key_name, key_environment
    FROM api_keys WHERE id = NEW.api_key_id AND tenant_id = NEW.tenant_id;
  SELECT a.environment, m.company_id, m.external_company_key
    INTO association_environment, association_company_id, external_company_key
    FROM fiscal_consumer_associations a
    JOIN fiscal_consumer_companies m ON m.id = a.consumer_company_id
    WHERE a.id = NEW.association_id AND a.tenant_id = NEW.tenant_id;
  IF key_profile IS DISTINCT FROM 'billing-consumer-v2'
     AND key_profile IS DISTINCT FROM 'affiliations-enrollment-v2' THEN
    RAISE EXCEPTION 'invalid v2 credential binding' USING ERRCODE = '23514';
  END IF;
  IF (key_environment = 'TEST' AND association_environment IS DISTINCT FROM 'SANDBOX')
     OR (key_environment = 'LIVE' AND association_environment IS DISTINCT FROM 'PRODUCTION') THEN
    RAISE EXCEPTION 'invalid v2 credential binding' USING ERRCODE = '23514';
  END IF;
  IF key_profile = 'affiliations-enrollment-v2'
     AND (key_environment IS DISTINCT FROM 'TEST'
       OR key_name IS DISTINCT FROM 'affiliations-enrollment:' || external_company_key
       OR (SELECT count(*) FROM api_key_companies WHERE api_key_id = NEW.api_key_id) <> 1
       OR NOT EXISTS (SELECT 1 FROM api_key_companies
                      WHERE api_key_id = NEW.api_key_id
                        AND company_id = association_company_id)) THEN
    RAISE EXCEPTION 'invalid enrollment credential binding' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;

CREATE OR REPLACE FUNCTION billing_protect_bound_consumer_v2_key() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM fiscal_consumer_key_bindings WHERE api_key_id = OLD.id)
     AND (NEW.integration_profile IS DISTINCT FROM OLD.integration_profile
          OR NEW.environment IS DISTINCT FROM OLD.environment
          OR NEW.tenant_id IS DISTINCT FROM OLD.tenant_id
          OR (OLD.integration_profile = 'affiliations-enrollment-v2'
              AND NEW.name IS DISTINCT FROM OLD.name)) THEN
    RAISE EXCEPTION 'bound v2 key identity is immutable' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;

