# PostgreSQL 15 · Prisma y SQLx

Generado por lab/emission.cjs sobre una base sintética de Qx-Suite. Los timestamp sin zona conservan UTC. Los nuevos timestamptz representan instantes. Se conserva el esquema public.

## _sqlx_migrations · SQLx

~~~sql
SQLx -> version bigint NOT NULL
SQLx -> description text NOT NULL
SQLx -> installed_on timestamp with time zone NOT NULL DEFAULT now()
SQLx -> success boolean NOT NULL
SQLx -> checksum bytea NOT NULL
SQLx -> execution_time bigint NOT NULL
PRIMARY KEY (version)
CREATE UNIQUE INDEX _sqlx_migrations_pkey ON public._sqlx_migrations USING btree (version)
~~~

## api_key_companies · ApiKeyCompany

~~~sql
apiKeyId (String) -> api_key_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (api_key_id, company_id)
CREATE UNIQUE INDEX api_key_companies_pkey ON public.api_key_companies USING btree (api_key_id, company_id)
~~~

## api_keys · ApiKey

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
name (String) -> name character varying(255) NOT NULL
environment (ApiKeyEnv) -> environment "ApiKeyEnv" NOT NULL DEFAULT 'LIVE'::"ApiKeyEnv"
keyPrefix (String) -> key_prefix character varying(16) NOT NULL
keyHash (String) -> key_hash character varying(255) NOT NULL
scopes (String) -> scopes text[] NOT NULL DEFAULT '{}'::text[]
status (ApiKeyStatus) -> status "ApiKeyStatus" NOT NULL DEFAULT 'ACTIVE'::"ApiKeyStatus"
expiresAt (DateTime) -> expires_at timestamp with time zone NULL
lastUsedAt (DateTime) -> last_used_at timestamp with time zone NULL
revokedAt (DateTime) -> revoked_at timestamp with time zone NULL
revokedBy (String) -> revoked_by uuid NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL DEFAULT now()
integrationProfile (String) -> integration_profile character varying(80) NULL
CHECK (((integration_profile IS NULL) OR ((integration_profile)::text = ANY ((ARRAY['inventori-fiscal-v1'::character varying, 'inventori-bootstrap-v1'::character varying, 'billing-consumer-v2'::character varying, 'affiliations-enrollment-v2'::character varying])::text[]))))
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX api_keys_key_prefix_idx ON public.api_keys USING btree (key_prefix)
CREATE INDEX api_keys_tenant_id_status_idx ON public.api_keys USING btree (tenant_id, status)
CREATE UNIQUE INDEX api_keys_id_tenant_v2_key ON public.api_keys USING btree (id, tenant_id)
CREATE UNIQUE INDEX api_keys_key_prefix_key ON public.api_keys USING btree (key_prefix)
CREATE UNIQUE INDEX api_keys_pkey ON public.api_keys USING btree (id)
~~~

## audit_logs · AuditLog

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NULL
companyId (String) -> company_id uuid NULL
apiKeyId (String) -> api_key_id uuid NULL
actor (String) -> actor character varying(255) NULL
action (String) -> action character varying(255) NOT NULL
resource (String) -> resource character varying(255) NULL
endpoint (String) -> endpoint character varying(500) NULL
httpMethod (String) -> http_method character varying(10) NULL
statusCode (Int) -> status_code integer NULL
ipAddress (String) -> ip_address character varying(45) NULL
correlationId (String) -> correlation_id character varying(36) NULL
durationMs (Int) -> duration_ms integer NULL
eventClass (EventClass) -> event_class "EventClass" NOT NULL DEFAULT 'TECHNICAL'::"EventClass"
metadata (Json) -> metadata jsonb NULL
errorMessage (String) -> error_message text NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX audit_logs_action_created_at_idx ON public.audit_logs USING btree (action, created_at DESC)
CREATE INDEX audit_logs_api_key_id_created_at_idx ON public.audit_logs USING btree (api_key_id, created_at DESC)
CREATE INDEX audit_logs_correlation_id_idx ON public.audit_logs USING btree (correlation_id)
CREATE INDEX audit_logs_event_class_created_at_idx ON public.audit_logs USING btree (event_class, created_at DESC)
CREATE INDEX audit_logs_tenant_id_created_at_idx ON public.audit_logs USING btree (tenant_id, created_at DESC)
CREATE UNIQUE INDEX audit_logs_pkey ON public.audit_logs USING btree (id)
~~~

## companies · Company

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
legalName (String) -> legal_name character varying(255) NOT NULL
tradeName (String) -> trade_name character varying(255) NULL
identificationType (IdentificationType) -> identification_type "IdentificationType" NOT NULL
identificationNumber (String) -> identification_number character varying(20) NOT NULL
status (CompanyStatus) -> status "CompanyStatus" NOT NULL DEFAULT 'ACTIVE'::"CompanyStatus"
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL DEFAULT now()
haciendaName (String) -> hacienda_name character varying(255) NULL
haciendaVerifiedAt (DateTime) -> hacienda_verified_at timestamp(3) without time zone NULL
haciendaVerificationStatus (HaciendaVerificationStatus) -> hacienda_verification_status "HaciendaVerificationStatus" NULL
haciendaTaxSituation (String) -> hacienda_tax_situation character varying(50) NULL
haciendaMoroso (Boolean) -> hacienda_moroso boolean NULL
haciendaOmiso (Boolean) -> hacienda_omiso boolean NULL
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX companies_tenant_id_status_idx ON public.companies USING btree (tenant_id, status)
CREATE UNIQUE INDEX companies_id_tenant_v2_key ON public.companies USING btree (id, tenant_id)
CREATE UNIQUE INDEX companies_pkey ON public.companies USING btree (id)
CREATE UNIQUE INDEX companies_tenant_id_identification_number_key ON public.companies USING btree (tenant_id, identification_number)
~~~

## company_economic_activities · CompanyEconomicActivity

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
code (String) -> code character varying(20) NOT NULL
description (String) -> description character varying(255) NOT NULL
haciendaStatus (String) -> hacienda_status character varying(10) NOT NULL
haciendaKind (String) -> hacienda_kind character varying(10) NULL
billingEnabled (Boolean) -> billing_enabled boolean NOT NULL DEFAULT true
verifiedAt (DateTime) -> verified_at timestamp(3) without time zone NOT NULL
lastSeenAt (DateTime) -> last_seen_at timestamp(3) without time zone NOT NULL
verificationSource (String) -> verification_source character varying(50) NOT NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX company_economic_activities_tenant_company_idx ON public.company_economic_activities USING btree (tenant_id, company_id)
CREATE UNIQUE INDEX company_economic_activities_company_id_code_key ON public.company_economic_activities USING btree (company_id, code)
CREATE UNIQUE INDEX company_economic_activities_pkey ON public.company_economic_activities USING btree (id)
~~~

## company_fiscal_profiles · CompanyFiscalProfile

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
economicActivityCode (String) -> economic_activity_code character varying(20) NULL
proveedorSistemas (String) -> proveedor_sistemas character varying(20) NULL
province (String) -> province character(1) NOT NULL
canton (String) -> canton character(2) NOT NULL
district (String) -> district character(2) NOT NULL
barrio (String) -> barrio character varying(50) NULL
otrasSenas (String) -> otras_senas character varying(250) NOT NULL
email (String) -> email character varying(160) NOT NULL
phoneCountryCode (String) -> phone_country_code character varying(3) NULL
phoneNumber (String) -> phone_number character varying(20) NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
defaultEconomicActivityId (String) -> default_economic_activity_id uuid NULL
CHECK ((((economic_activity_code)::text ~ '^[0-9]{6}$'::text) OR ((economic_activity_code)::text ~ '^[0-9]{4}\.[0-9]$'::text)))
CHECK ((((phone_country_code IS NULL) AND (phone_number IS NULL)) OR ((phone_country_code IS NOT NULL) AND (phone_number IS NOT NULL))))
CHECK (((char_length((email)::text) >= 3) AND (char_length((email)::text) <= 160)))
CHECK (((char_length((otras_senas)::text) >= 5) AND (char_length((otras_senas)::text) <= 250)))
CHECK ((canton ~ '^(0[1-9]|[1-9][0-9])$'::text))
CHECK ((district ~ '^(0[1-9]|[1-9][0-9])$'::text))
CHECK ((province ~ '^[1-9]$'::text))
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (default_economic_activity_id) REFERENCES company_economic_activities(id) ON UPDATE CASCADE ON DELETE SET NULL
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX company_fiscal_profile_default_activity_idx ON public.company_fiscal_profiles USING btree (default_economic_activity_id)
CREATE INDEX company_fiscal_profiles_tenant_id_idx ON public.company_fiscal_profiles USING btree (tenant_id)
CREATE UNIQUE INDEX company_fiscal_profiles_company_id_key ON public.company_fiscal_profiles USING btree (company_id)
CREATE UNIQUE INDEX company_fiscal_profiles_pkey ON public.company_fiscal_profiles USING btree (id)
CREATE UNIQUE INDEX company_fiscal_profiles_tenant_id_company_id_key ON public.company_fiscal_profiles USING btree (tenant_id, company_id)
~~~

## company_pdf_settings · CompanyPdfSettings

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
templateId (String) -> template_id character varying(80) NOT NULL DEFAULT 'BILLING_DEFAULT_V1'::character varying
logoStorageKey (String) -> logo_storage_key character varying(700) NULL
logoSha256 (String) -> logo_sha256 character(64) NULL
logoContentType (String) -> logo_content_type character varying(60) NULL
primaryColor (String) -> primary_color character varying(7) NULL
secondaryColor (String) -> secondary_color character varying(7) NULL
footerText (String) -> footer_text character varying(500) NULL
showCommercialName (Boolean) -> show_commercial_name boolean NOT NULL DEFAULT true
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX company_pdf_settings_scope_idx ON public.company_pdf_settings USING btree (tenant_id, company_id)
CREATE UNIQUE INDEX company_pdf_settings_company_id_key ON public.company_pdf_settings USING btree (company_id)
CREATE UNIQUE INDEX company_pdf_settings_pkey ON public.company_pdf_settings USING btree (id)
~~~

## delivery_attempts · DeliveryAttempt

~~~sql
id (String) -> id uuid NOT NULL
deliveryId (String) -> delivery_id uuid NOT NULL
attemptNumber (Int) -> attempt_number integer NOT NULL
status (String) -> status character varying(40) NOT NULL
providerStatus (String) -> provider_status character varying(80) NULL
errorCode (String) -> error_code character varying(120) NULL
sanitizedError (String) -> sanitized_error character varying(500) NULL
startedAt (DateTime) -> started_at timestamp(3) without time zone NOT NULL
completedAt (DateTime) -> completed_at timestamp(3) without time zone NULL
providerMessageId (String) -> provider_message_id character varying(255) NULL
FOREIGN KEY (delivery_id) REFERENCES document_deliveries(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX delivery_attempt_delivery_idx ON public.delivery_attempts USING btree (delivery_id, attempt_number)
CREATE UNIQUE INDEX delivery_attempts_pkey ON public.delivery_attempts USING btree (id)
~~~

## document_deliveries · DocumentDelivery

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
fiscalDocumentId (String) -> fiscal_document_id uuid NOT NULL
kind (DocumentDeliveryKind) -> kind "DocumentDeliveryKind" NOT NULL
channel (DocumentDeliveryChannel) -> channel "DocumentDeliveryChannel" NOT NULL DEFAULT 'EMAIL'::"DocumentDeliveryChannel"
recipient (String) -> recipient character varying(320) NOT NULL
packageVersion (String) -> package_version character varying(80) NULL
status (DocumentDeliveryStatus) -> status "DocumentDeliveryStatus" NOT NULL DEFAULT 'PENDING'::"DocumentDeliveryStatus"
attemptCount (Int) -> attempt_count integer NOT NULL DEFAULT 0
lastAttemptAt (DateTime) -> last_attempt_at timestamp(3) without time zone NULL
nextAttemptAt (DateTime) -> next_attempt_at timestamp(3) without time zone NULL
deliveredAt (DateTime) -> delivered_at timestamp(3) without time zone NULL
lastErrorCode (String) -> last_error_code character varying(120) NULL
lastSanitizedError (String) -> last_sanitized_error character varying(500) NULL
providerMessageId (String) -> provider_message_id character varying(255) NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX document_delivery_due_work_idx ON public.document_deliveries USING btree (status, next_attempt_at)
CREATE INDEX document_delivery_scope_doc_idx ON public.document_deliveries USING btree (tenant_id, company_id, fiscal_document_id)
CREATE INDEX document_delivery_scope_status_idx ON public.document_deliveries USING btree (tenant_id, company_id, status)
CREATE UNIQUE INDEX document_deliveries_pkey ON public.document_deliveries USING btree (id)
CREATE UNIQUE INDEX document_delivery_unique_null_pkg_idx ON public.document_deliveries USING btree (fiscal_document_id, kind, channel, recipient) WHERE (package_version IS NULL)
CREATE UNIQUE INDEX document_delivery_unique_versioned_pkg_idx ON public.document_deliveries USING btree (fiscal_document_id, kind, channel, recipient, package_version) WHERE (package_version IS NOT NULL)
~~~

## fiscal_artifacts · FiscalArtifact

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
fiscalDocumentId (String) -> fiscal_document_id uuid NOT NULL
type (FiscalArtifactType) -> type "FiscalArtifactType" NOT NULL
storageKey (String) -> storage_key character varying(700) NOT NULL
sha256 (String) -> sha256 character(64) NOT NULL
contentType (String) -> content_type character varying(120) NOT NULL
sizeBytes (Int) -> size_bytes integer NOT NULL
templateId (String) -> template_id character varying(80) NULL
rendererVersion (String) -> renderer_version character varying(40) NULL
supersededAt (DateTime) -> superseded_at timestamp(3) without time zone NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_artifact_scope_date_idx ON public.fiscal_artifacts USING btree (tenant_id, company_id, created_at DESC)
CREATE INDEX fiscal_artifact_scope_type_idx ON public.fiscal_artifacts USING btree (tenant_id, company_id, fiscal_document_id, type)
CREATE UNIQUE INDEX fiscal_artifact_unique_active_xml_idx ON public.fiscal_artifacts USING btree (fiscal_document_id, type) WHERE ((superseded_at IS NULL) AND (type = ANY (ARRAY['SIGNED_XML'::"FiscalArtifactType", 'HACIENDA_RESPONSE_XML'::"FiscalArtifactType"])))
CREATE UNIQUE INDEX fiscal_artifact_unique_pdf_idx ON public.fiscal_artifacts USING btree (fiscal_document_id, type, template_id, renderer_version)
CREATE UNIQUE INDEX fiscal_artifacts_pkey ON public.fiscal_artifacts USING btree (id)
~~~

## fiscal_attempts · SQLx

~~~sql
SQLx -> job_id uuid NOT NULL
SQLx -> attempt integer NOT NULL
SQLx -> owner_id uuid NOT NULL
SQLx -> lease_version bigint NOT NULL
SQLx -> started_at timestamp with time zone NOT NULL DEFAULT clock_timestamp()
SQLx -> finished_at timestamp with time zone NULL
SQLx -> result text NULL
SQLx -> phase text NOT NULL
SQLx -> phase_attempt integer NOT NULL
SQLx -> http_status integer NULL
SQLx -> next_at timestamp with time zone NULL
SQLx -> next_phase text NULL
CHECK ((attempt > 0))
CHECK ((phase_attempt > 0))
FOREIGN KEY (job_id) REFERENCES fiscal_jobs(id)
PRIMARY KEY (job_id, attempt)
UNIQUE (job_id, phase, phase_attempt)
CREATE UNIQUE INDEX fiscal_attempts_job_id_phase_phase_attempt_key ON public.fiscal_attempts USING btree (job_id, phase, phase_attempt)
CREATE UNIQUE INDEX fiscal_attempts_pkey ON public.fiscal_attempts USING btree (job_id, attempt)
~~~

## fiscal_branches · FiscalBranch

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
code (String) -> code character(3) NOT NULL
name (String) -> name character varying(120) NOT NULL
active (Boolean) -> active boolean NOT NULL DEFAULT true
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK ((code ~ '^[0-9]{3}$'::text))
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_branches_tenant_company_environment_active_idx ON public.fiscal_branches USING btree (tenant_id, company_id, environment, active)
CREATE UNIQUE INDEX fiscal_branches_company_environment_code_key ON public.fiscal_branches USING btree (company_id, environment, code)
CREATE UNIQUE INDEX fiscal_branches_pkey ON public.fiscal_branches USING btree (id)
~~~

## fiscal_cancellation_workflows · FiscalCancellationWorkflow

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
consumerId (String) -> consumer_id uuid NOT NULL
associationId (String) -> association_id uuid NOT NULL
originalDocumentId (String) -> original_document_id uuid NOT NULL
cancellationNoteId (String) -> cancellation_note_id uuid NULL
replacementDocumentId (String) -> replacement_document_id uuid NULL
replacementCancellationNoteId (String) -> replacement_cancellation_note_id uuid NULL
reversalNoteId (String) -> reversal_note_id uuid NULL
state (String) -> state character varying(64) NOT NULL
reason (String) -> reason character varying(180) NOT NULL
cancellationKey (String) -> cancellation_key character varying(128) NOT NULL
cancellationHash (String) -> cancellation_hash character(64) NOT NULL
draftKey (String) -> draft_key character varying(128) NULL
draftHash (String) -> draft_hash character(64) NULL
replacementDraft (Json) -> replacement_draft jsonb NULL
replacementObservation (String) -> replacement_observation character varying(180) NULL
confirmKey (String) -> confirm_key character varying(128) NULL
confirmHash (String) -> confirm_hash character(64) NULL
reversalKey (String) -> reversal_key character varying(128) NULL
reversalHash (String) -> reversal_hash character(64) NULL
reversalPlan (Json) -> reversal_plan jsonb NULL
version (Int) -> version integer NOT NULL DEFAULT 0
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
CHECK (((length(TRIM(BOTH FROM reason)) >= 3) AND (length(TRIM(BOTH FROM reason)) <= 180)))
CHECK (((state)::text = ANY ((ARRAY['CANCEL_REQUESTED'::character varying, 'CREDIT_NOTE_PENDING'::character varying, 'CREDIT_NOTE_ACCEPTED'::character varying, 'CANCELLED'::character varying, 'REPLACEMENT_DRAFT'::character varying, 'REPLACEMENT_ISSUED'::character varying, 'REVERSAL_REQUESTED'::character varying, 'REPLACEMENT_CANCELLATION_PENDING'::character varying, 'REPLACEMENT_CANCELLATION_ACCEPTED'::character varying, 'DEBIT_NOTE_PENDING'::character varying, 'DEBIT_NOTE_ACCEPTED'::character varying, 'REVERSAL_COMPLETED'::character varying, 'RECOVERY_REQUIRED'::character varying, 'BLOCKED_FISCAL_POLICY'::character varying])::text[])))
CHECK ((environment = 'SANDBOX'::"HaciendaEnvironment"))
FOREIGN KEY (cancellation_note_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (original_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (replacement_cancellation_note_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (replacement_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (reversal_note_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fcw_scope_state_idx ON public.fiscal_cancellation_workflows USING btree (tenant_id, company_id, association_id, state)
CREATE UNIQUE INDEX fcw_cancel_note_key ON public.fiscal_cancellation_workflows USING btree (cancellation_note_id)
CREATE UNIQUE INDEX fcw_original_doc_key ON public.fiscal_cancellation_workflows USING btree (original_document_id)
CREATE UNIQUE INDEX fcw_replacement_doc_key ON public.fiscal_cancellation_workflows USING btree (replacement_document_id)
CREATE UNIQUE INDEX fcw_replacement_nc_key ON public.fiscal_cancellation_workflows USING btree (replacement_cancellation_note_id)
CREATE UNIQUE INDEX fcw_reversal_nd_key ON public.fiscal_cancellation_workflows USING btree (reversal_note_id)
CREATE UNIQUE INDEX fiscal_cancellation_workflows_pkey ON public.fiscal_cancellation_workflows USING btree (id)
~~~

## fiscal_consumer_associations · FiscalConsumerAssociation

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
consumerCompanyId (String) -> consumer_company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
status (String) -> status character varying(16) NOT NULL DEFAULT 'ACTIVE'::character varying
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK (((status)::text = ANY ((ARRAY['ACTIVE'::character varying, 'SUSPENDED'::character varying])::text[])))
FOREIGN KEY (consumer_company_id, tenant_id) REFERENCES fiscal_consumer_companies(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE UNIQUE INDEX fiscal_consumer_associations_company_environment_key ON public.fiscal_consumer_associations USING btree (consumer_company_id, environment)
CREATE UNIQUE INDEX fiscal_consumer_associations_id_tenant_environment_key ON public.fiscal_consumer_associations USING btree (id, tenant_id, environment)
CREATE UNIQUE INDEX fiscal_consumer_associations_id_tenant_key ON public.fiscal_consumer_associations USING btree (id, tenant_id)
CREATE UNIQUE INDEX fiscal_consumer_associations_pkey ON public.fiscal_consumer_associations USING btree (id)
~~~

## fiscal_consumer_companies · FiscalConsumerCompany

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
consumerId (String) -> consumer_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
externalCompanyKey (String) -> external_company_key character varying(128) NOT NULL
status (String) -> status character varying(16) NOT NULL DEFAULT 'ACTIVE'::character varying
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK (((status)::text = ANY ((ARRAY['ACTIVE'::character varying, 'SUSPENDED'::character varying])::text[])))
CHECK ((length(btrim((external_company_key)::text)) > 0))
FOREIGN KEY (company_id, tenant_id) REFERENCES companies(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (consumer_id, tenant_id) REFERENCES fiscal_consumers(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE UNIQUE INDEX fiscal_consumer_companies_id_tenant_key ON public.fiscal_consumer_companies USING btree (id, tenant_id)
CREATE UNIQUE INDEX fiscal_consumer_companies_pkey ON public.fiscal_consumer_companies USING btree (id)
CREATE UNIQUE INDEX fiscal_consumer_companies_tenant_consumer_company_key ON public.fiscal_consumer_companies USING btree (tenant_id, consumer_id, company_id)
CREATE UNIQUE INDEX fiscal_consumer_companies_tenant_consumer_external_key ON public.fiscal_consumer_companies USING btree (tenant_id, consumer_id, external_company_key)
~~~

## fiscal_consumer_key_bindings · FiscalConsumerKeyBinding

~~~sql
apiKeyId (String) -> api_key_id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
associationId (String) -> association_id uuid NOT NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
FOREIGN KEY (api_key_id, tenant_id) REFERENCES api_keys(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (association_id, tenant_id) REFERENCES fiscal_consumer_associations(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (api_key_id)
CREATE INDEX fiscal_consumer_key_bindings_association_idx ON public.fiscal_consumer_key_bindings USING btree (association_id, tenant_id)
CREATE UNIQUE INDEX fiscal_consumer_key_bindings_key_tenant_key ON public.fiscal_consumer_key_bindings USING btree (api_key_id, tenant_id)
CREATE UNIQUE INDEX fiscal_consumer_key_bindings_pkey ON public.fiscal_consumer_key_bindings USING btree (api_key_id)
~~~

## fiscal_consumers · FiscalConsumer

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
provider (String) -> provider character varying(64) NOT NULL
externalConsumerKey (String) -> external_consumer_key character varying(128) NOT NULL
status (String) -> status character varying(16) NOT NULL DEFAULT 'ACTIVE'::character varying
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK (((provider)::text ~ '^[A-Z][A-Z0-9_]{1,63}$'::text))
CHECK (((status)::text = ANY ((ARRAY['ACTIVE'::character varying, 'SUSPENDED'::character varying])::text[])))
CHECK ((length(btrim((external_consumer_key)::text)) > 0))
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE UNIQUE INDEX fiscal_consumers_id_tenant_key ON public.fiscal_consumers USING btree (id, tenant_id)
CREATE UNIQUE INDEX fiscal_consumers_pkey ON public.fiscal_consumers USING btree (id)
CREATE UNIQUE INDEX fiscal_consumers_tenant_provider_external_key ON public.fiscal_consumers USING btree (tenant_id, provider, external_consumer_key)
~~~

## fiscal_documents · FiscalDocument

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
type (FiscalDocumentType) -> type "FiscalDocumentType" NOT NULL
status (FiscalDocumentStatus) -> status "FiscalDocumentStatus" NOT NULL DEFAULT 'READY_FOR_XML'::"FiscalDocumentStatus"
issuancePointId (String) -> issuance_point_id uuid NOT NULL
branchCode (String) -> branch_code character(3) NOT NULL
terminalCode (String) -> terminal_code character(5) NOT NULL
sequenceValue (BigInt) -> sequence_value bigint NOT NULL
consecutive (String) -> consecutive character(20) NOT NULL
clave (String) -> clave character(50) NOT NULL
securityCode (String) -> security_code character(8) NOT NULL
situation (String) -> situation character(1) NOT NULL DEFAULT '1'::bpchar
issueDate (DateTime) -> issue_date timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
issuerSnapshot (Json) -> issuer_snapshot jsonb NOT NULL
receiverSnapshot (Json) -> receiver_snapshot jsonb NULL
currency (String) -> currency character(3) NOT NULL
exchangeRate (Decimal) -> exchange_rate numeric(18,5) NULL
saleCondition (String) -> sale_condition character(2) NOT NULL
paymentMethod (String) -> payment_method character(2) NULL
lines (Json) -> lines jsonb NOT NULL
totals (Json) -> totals jsonb NOT NULL
idempotencyKey (String) -> idempotency_key character varying(255) NULL
requestHash (String) -> request_hash character(64) NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
creditTermDays (Int) -> credit_term_days integer NULL
disposedAt (DateTime) -> disposed_at timestamp(3) without time zone NULL
disposedBy (String) -> disposed_by character varying(255) NULL
dispositionReason (String) -> disposition_reason character varying(500) NULL
supersededByFiscalDocumentId (String) -> superseded_by_fiscal_document_id uuid NULL
sourceFiscalDocumentId (String) -> source_fiscal_document_id uuid NULL
referenceSnapshot (Json) -> reference_snapshot jsonb NULL
originConsumerId (String) -> origin_consumer_id uuid NULL
originAssociationId (String) -> origin_association_id uuid NULL
CHECK (((origin_consumer_id IS NULL) = (origin_association_id IS NULL)))
CHECK (((type <> ALL (ARRAY['CREDIT_NOTE'::"FiscalDocumentType", 'DEBIT_NOTE'::"FiscalDocumentType"])) OR ((environment = 'SANDBOX'::"HaciendaEnvironment") AND (source_fiscal_document_id IS NOT NULL) AND (reference_snapshot IS NOT NULL))))
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (issuance_point_id) REFERENCES fiscal_issuance_points(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (origin_association_id, tenant_id, environment) REFERENCES fiscal_consumer_associations(id, tenant_id, environment) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (origin_consumer_id, tenant_id) REFERENCES fiscal_consumers(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (source_fiscal_document_id) REFERENCES fiscal_documents(id) ON DELETE RESTRICT
FOREIGN KEY (superseded_by_fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE SET NULL
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_documents_source_scope_idx ON public.fiscal_documents USING btree (tenant_id, company_id, source_fiscal_document_id)
CREATE INDEX fiscal_documents_superseded_by_idx ON public.fiscal_documents USING btree (superseded_by_fiscal_document_id)
CREATE INDEX fiscal_documents_tenant_company_created_at_idx ON public.fiscal_documents USING btree (tenant_id, company_id, created_at DESC)
CREATE INDEX fiscal_documents_tenant_company_idempotency_key_idx ON public.fiscal_documents USING btree (tenant_id, company_id, idempotency_key)
CREATE INDEX fiscal_documents_tenant_company_status_idx ON public.fiscal_documents USING btree (tenant_id, company_id, status)
CREATE INDEX fiscal_documents_v2_origin_idx ON public.fiscal_documents USING btree (tenant_id, origin_association_id, created_at DESC)
CREATE UNIQUE INDEX fiscal_documents_clave_key ON public.fiscal_documents USING btree (clave)
CREATE UNIQUE INDEX fiscal_documents_pkey ON public.fiscal_documents USING btree (id)
CREATE UNIQUE INDEX fiscal_documents_tenant_company_environment_consecutive_key ON public.fiscal_documents USING btree (tenant_id, company_id, environment, consecutive)
~~~

## fiscal_idempotency_keys · FiscalIdempotencyKey

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
key (String) -> key character varying(255) NOT NULL
requestHash (String) -> request_hash character(64) NOT NULL
status (FiscalIdempotencyStatus) -> status "FiscalIdempotencyStatus" NOT NULL DEFAULT 'IN_PROGRESS'::"FiscalIdempotencyStatus"
fiscalDocumentId (String) -> fiscal_document_id uuid NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
apiKeyId (String) -> api_key_id uuid NULL
operation (String) -> operation character varying(60) NOT NULL DEFAULT 'fiscal-document.create'::character varying
FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON UPDATE CASCADE ON DELETE SET NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE SET NULL
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_idempotency_keys_api_key_idx ON public.fiscal_idempotency_keys USING btree (api_key_id)
CREATE UNIQUE INDEX fiscal_idempotency_keys_pkey ON public.fiscal_idempotency_keys USING btree (id)
CREATE UNIQUE INDEX fiscal_idempotency_keys_tenant_company_operation_key ON public.fiscal_idempotency_keys USING btree (tenant_id, company_id, operation, key)
~~~

## fiscal_idempotency_keys_v2 · FiscalIdempotencyKeyV2

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
associationId (String) -> association_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
operation (String) -> operation character varying(60) NOT NULL
key (String) -> key character varying(128) NOT NULL
requestHashVersion (String) -> request_hash_version character varying(80) NOT NULL
requestHash (String) -> request_hash character(64) NOT NULL
state (String) -> state character varying(32) NOT NULL DEFAULT 'RESERVED'::character varying
fiscalDocumentId (String) -> fiscal_document_id uuid NULL
firstApiKeyId (String) -> first_api_key_id uuid NULL
attemptCount (Int) -> attempt_count integer NOT NULL DEFAULT 0
leaseExpiresAt (DateTime) -> lease_expires_at timestamp with time zone NULL
version (Int) -> version integer NOT NULL DEFAULT 0
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK (((((state)::text = ANY ((ARRAY['COMMITTED'::character varying, 'FAILED_TERMINAL'::character varying])::text[])) AND (fiscal_document_id IS NOT NULL)) OR (((state)::text = ANY ((ARRAY['RESERVED'::character varying, 'ABORTED_BEFORE_ALLOCATION'::character varying])::text[])) AND (fiscal_document_id IS NULL)) OR ((state)::text = 'RECOVERY_REQUIRED'::text)))
CHECK (((attempt_count >= 0) AND (version >= 0)))
CHECK (((operation)::text = ANY ((ARRAY['CREATE_INVOICE'::character varying, 'CREATE_TICKET'::character varying, 'CREATE_CREDIT_NOTE'::character varying, 'CREATE_DEBIT_NOTE'::character varying])::text[])))
CHECK (((request_hash_version)::text ~ '^[a-z][a-z0-9.-]*$'::text))
CHECK (((state)::text = ANY ((ARRAY['RESERVED'::character varying, 'COMMITTED'::character varying, 'RECOVERY_REQUIRED'::character varying, 'ABORTED_BEFORE_ALLOCATION'::character varying, 'FAILED_TERMINAL'::character varying])::text[])))
CHECK ((length(btrim((key)::text)) > 0))
CHECK ((request_hash ~ '^[a-fA-F0-9]{64}$'::text))
FOREIGN KEY (association_id, tenant_id, environment) REFERENCES fiscal_consumer_associations(id, tenant_id, environment) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (first_api_key_id, tenant_id) REFERENCES api_keys(id, tenant_id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE RESTRICT ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_idempotency_keys_v2_recovery_idx ON public.fiscal_idempotency_keys_v2 USING btree (tenant_id, association_id, state, lease_expires_at)
CREATE UNIQUE INDEX fiscal_idempotency_keys_v2_namespace_key ON public.fiscal_idempotency_keys_v2 USING btree (association_id, environment, operation, key)
CREATE UNIQUE INDEX fiscal_idempotency_keys_v2_pkey ON public.fiscal_idempotency_keys_v2 USING btree (id)
~~~

## fiscal_integration_associations · FiscalIntegrationAssociation

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
provider (String) -> provider character varying(40) NOT NULL DEFAULT 'INVENTORI'::character varying
externalCompanyKey (String) -> external_company_key character varying(128) NOT NULL
profileVersion (String) -> profile_version character varying(80) NOT NULL DEFAULT 'inventori-fiscal-v1'::character varying
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK (((profile_version)::text = 'inventori-fiscal-v1'::text))
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_integration_associations_tenant_company_idx ON public.fiscal_integration_associations USING btree (tenant_id, company_id)
CREATE UNIQUE INDEX fiscal_integration_associations_company_id_key ON public.fiscal_integration_associations USING btree (company_id)
CREATE UNIQUE INDEX fiscal_integration_associations_pkey ON public.fiscal_integration_associations USING btree (id)
CREATE UNIQUE INDEX fiscal_integration_associations_tenant_provider_external_key ON public.fiscal_integration_associations USING btree (tenant_id, provider, external_company_key)
~~~

## fiscal_issuance_points · FiscalIssuancePoint

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
branchCode (String) -> branch_code character(3) NOT NULL
terminalCode (String) -> terminal_code character(5) NOT NULL
name (String) -> name character varying(120) NULL
active (Boolean) -> active boolean NOT NULL DEFAULT true
isDefault (Boolean) -> is_default boolean NOT NULL DEFAULT false
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
branchId (String) -> branch_id uuid NULL
terminalId (String) -> terminal_id uuid NULL
FOREIGN KEY (branch_id) REFERENCES fiscal_branches(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (terminal_id) REFERENCES fiscal_terminals(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_issuance_points_branch_id_idx ON public.fiscal_issuance_points USING btree (branch_id)
CREATE INDEX fiscal_issuance_points_tenant_company_environment_active_idx ON public.fiscal_issuance_points USING btree (tenant_id, company_id, environment, active)
CREATE INDEX fiscal_issuance_points_terminal_id_idx ON public.fiscal_issuance_points USING btree (terminal_id)
CREATE UNIQUE INDEX fiscal_issuance_points_company_id_environment_branch_code_termi ON public.fiscal_issuance_points USING btree (company_id, environment, branch_code, terminal_code)
CREATE UNIQUE INDEX fiscal_issuance_points_one_active_default_per_environment ON public.fiscal_issuance_points USING btree (tenant_id, company_id, environment) WHERE ((active = true) AND (is_default = true))
CREATE UNIQUE INDEX fiscal_issuance_points_pkey ON public.fiscal_issuance_points USING btree (id)
~~~

## fiscal_jobs · SQLx

~~~sql
SQLx -> id uuid NOT NULL
SQLx -> receiver_message_id uuid NULL
SQLx -> submission_id uuid NULL
SQLx -> phase text NOT NULL
SQLx -> correlation_id uuid NOT NULL
SQLx -> owner_id uuid NULL
SQLx -> lease_version bigint NOT NULL DEFAULT 0
SQLx -> lease_until timestamp with time zone NULL
SQLx -> run_at timestamp with time zone NOT NULL DEFAULT clock_timestamp()
SQLx -> result text NULL
SQLx -> actor_id uuid NOT NULL
SQLx -> created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp()
SQLx -> resolved_at timestamp with time zone NULL
SQLx -> policy jsonb NULL
SQLx -> continuation text NOT NULL DEFAULT 'VALIDATE'::text
SQLx -> last_code text NULL
SQLx -> acknowledged boolean NOT NULL DEFAULT false
SQLx -> uncertain boolean NOT NULL DEFAULT false
SQLx -> token_version bigint NOT NULL DEFAULT 0
SQLx -> import_posts integer NOT NULL DEFAULT 0
SQLx -> import_queries integer NOT NULL DEFAULT 0
SQLx -> post_count integer NOT NULL DEFAULT 0
SQLx -> query_count integer NOT NULL DEFAULT 0
SQLx -> review_grants integer NOT NULL DEFAULT 0
SQLx -> location text NULL
SQLx -> legacy_job uuid NULL
SQLx -> review_until timestamp with time zone NULL
SQLx -> review_limits jsonb NOT NULL DEFAULT '{}'::jsonb
CHECK (((owner_id IS NULL) = (lease_until IS NULL)))
CHECK ((jsonb_typeof(review_limits) = 'object'::text))
CHECK ((num_nonnulls(receiver_message_id, submission_id) = 1))
CHECK ((post_count >= 0))
CHECK ((query_count >= 0))
FOREIGN KEY (actor_id) REFERENCES api_keys(id)
FOREIGN KEY (receiver_message_id) REFERENCES receiver_messages(id)
FOREIGN KEY (submission_id) REFERENCES fiscal_submissions(id)
PRIMARY KEY (id)
UNIQUE (legacy_job)
UNIQUE (receiver_message_id)
UNIQUE (receiver_message_id, phase)
UNIQUE (submission_id)
UNIQUE (submission_id, phase)
CREATE INDEX fiscal_jobs_due ON public.fiscal_jobs USING btree (run_at) WHERE (result IS NULL)
CREATE UNIQUE INDEX fiscal_jobs_legacy_job_key ON public.fiscal_jobs USING btree (legacy_job)
CREATE UNIQUE INDEX fiscal_jobs_pkey ON public.fiscal_jobs USING btree (id)
CREATE UNIQUE INDEX fiscal_jobs_receiver_message_id_key ON public.fiscal_jobs USING btree (receiver_message_id)
CREATE UNIQUE INDEX fiscal_jobs_receiver_message_id_phase_key ON public.fiscal_jobs USING btree (receiver_message_id, phase)
CREATE UNIQUE INDEX fiscal_jobs_submission_id_key ON public.fiscal_jobs USING btree (submission_id)
CREATE UNIQUE INDEX fiscal_jobs_submission_id_phase_key ON public.fiscal_jobs USING btree (submission_id, phase)
~~~

## fiscal_note_audit · FiscalNoteAudit

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
fiscalDocumentId (String) -> fiscal_document_id uuid NOT NULL
sourceDocumentId (String) -> source_document_id uuid NOT NULL
apiKeyId (String) -> api_key_id uuid NOT NULL
action (String) -> action character varying(60) NOT NULL
requestHash (String) -> request_hash character(64) NOT NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_note_audit_tenant_id_company_id_source_document_id_idx ON public.fiscal_note_audit USING btree (tenant_id, company_id, source_document_id)
CREATE UNIQUE INDEX fiscal_note_audit_pkey ON public.fiscal_note_audit USING btree (id)
~~~

## fiscal_onboarding_mutations_v2 · FiscalOnboardingMutationV2

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
associationId (String) -> association_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
operation (String) -> operation character varying(40) NOT NULL
idempotencyKey (String) -> idempotency_key character varying(128) NOT NULL
requestDigest (String) -> request_digest character(64) NOT NULL
state (String) -> state character varying(40) NOT NULL
newSecretReferences (Json) -> new_secret_references jsonb NOT NULL
retiredSecretReferences (Json) -> retired_secret_references jsonb NOT NULL
response (Json) -> response jsonb NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
CHECK (((operation)::text = ANY ((ARRAY['CERTIFICATE_UPLOAD'::character varying, 'CREDENTIALS_CONFIGURE'::character varying, 'CREDENTIALS_ROTATE'::character varying, 'INITIAL_ENROLLMENT'::character varying])::text[])))
CHECK (((state)::text = ANY ((ARRAY['STAGED'::character varying, 'COMMITTED'::character varying, 'COMMITTED_CLEANUP_PENDING'::character varying, 'COMPENSATED'::character varying, 'RECOVERY_REQUIRED'::character varying])::text[])))
FOREIGN KEY (association_id, tenant_id, environment) REFERENCES fiscal_consumer_associations(id, tenant_id, environment) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (company_id, tenant_id) REFERENCES companies(id, tenant_id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_onboarding_mutation_v2_recovery_idx ON public.fiscal_onboarding_mutations_v2 USING btree (state, updated_at)
CREATE INDEX fiscal_onboarding_mutation_v2_scope_idx ON public.fiscal_onboarding_mutations_v2 USING btree (tenant_id, company_id, environment)
CREATE UNIQUE INDEX fiscal_onboarding_mutation_v2_idempotency_key ON public.fiscal_onboarding_mutations_v2 USING btree (association_id, operation, idempotency_key)
CREATE UNIQUE INDEX fiscal_onboarding_mutations_v2_pkey ON public.fiscal_onboarding_mutations_v2 USING btree (id)
~~~

## fiscal_sequences · FiscalSequence

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
branchCode (String) -> branch_code character(3) NOT NULL
terminalCode (String) -> terminal_code character(5) NOT NULL
documentType (FiscalDocumentType) -> document_type "FiscalDocumentType" NOT NULL
nextValue (BigInt) -> next_value bigint NOT NULL
lastAssigned (BigInt) -> last_assigned bigint NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_sequences_tenant_company_environment_idx ON public.fiscal_sequences USING btree (tenant_id, company_id, environment)
CREATE UNIQUE INDEX fiscal_sequences_pkey ON public.fiscal_sequences USING btree (id)
CREATE UNIQUE INDEX fiscal_sequences_scope_key ON public.fiscal_sequences USING btree (tenant_id, company_id, environment, branch_code, terminal_code, document_type)
~~~

## fiscal_signing_certificates · FiscalSigningCertificate

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
status (FiscalSigningCertificateStatus) -> status "FiscalSigningCertificateStatus" NOT NULL DEFAULT 'ACTIVE'::"FiscalSigningCertificateStatus"
certificateType (FiscalSigningCertificateType) -> certificate_type "FiscalSigningCertificateType" NOT NULL
certificateSecretReference (String) -> certificate_secret_reference character varying(500) NOT NULL
passwordSecretReference (String) -> password_secret_reference character varying(500) NOT NULL
fingerprintSha256 (String) -> fingerprint_sha256 character(64) NULL
serialNumber (String) -> serial_number character varying(120) NULL
subjectName (String) -> subject_name character varying(500) NULL
issuerName (String) -> issuer_name character varying(500) NULL
validFrom (DateTime) -> valid_from timestamp(3) without time zone NULL
validTo (DateTime) -> valid_to timestamp(3) without time zone NULL
activeFrom (DateTime) -> active_from timestamp(3) without time zone NULL
replacedById (String) -> replaced_by_id uuid NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
extractedIdentityNumber (String) -> extracted_identity_number character varying(30) NULL
extractedIdentityType (String) -> extracted_identity_type character varying(20) NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (replaced_by_id) REFERENCES fiscal_signing_certificates(id) ON UPDATE CASCADE ON DELETE SET NULL
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_signing_cert_scope_status_idx ON public.fiscal_signing_certificates USING btree (tenant_id, company_id, environment, status)
CREATE INDEX fiscal_signing_cert_scope_type_idx ON public.fiscal_signing_certificates USING btree (tenant_id, company_id, environment, certificate_type)
CREATE UNIQUE INDEX fiscal_signing_cert_one_active_per_scope ON public.fiscal_signing_certificates USING btree (tenant_id, company_id, environment) WHERE (status = 'ACTIVE'::"FiscalSigningCertificateStatus")
CREATE UNIQUE INDEX fiscal_signing_certificates_pkey ON public.fiscal_signing_certificates USING btree (id)
~~~

## fiscal_submissions · FiscalSubmission

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
fiscalDocumentId (String) -> fiscal_document_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
documentType (FiscalDocumentType) -> document_type "FiscalDocumentType" NOT NULL
clave (String) -> clave character(50) NOT NULL
signedXmlSha256 (String) -> signed_xml_sha256 character(64) NOT NULL
signedXmlStorageKey (String) -> signed_xml_storage_key character varying(700) NOT NULL
status (FiscalSubmissionStatus) -> status "FiscalSubmissionStatus" NOT NULL DEFAULT 'REQUESTED'::"FiscalSubmissionStatus"
technicalStatus (String) -> technical_status character varying(80) NULL
attemptCount (Int) -> attempt_count integer NOT NULL DEFAULT 0
reconciliationAttemptCount (Int) -> reconciliation_attempt_count integer NOT NULL DEFAULT 0
firstSubmittedAt (DateTime) -> first_submitted_at timestamp(3) without time zone NULL
lastAttemptAt (DateTime) -> last_attempt_at timestamp(3) without time zone NULL
nextAttemptAt (DateTime) -> next_attempt_at timestamp(3) without time zone NULL
acceptedAt (DateTime) -> accepted_at timestamp(3) without time zone NULL
rejectedAt (DateTime) -> rejected_at timestamp(3) without time zone NULL
providerLocation (String) -> provider_location character varying(700) NULL
providerReference (String) -> provider_reference character varying(255) NULL
lastHttpStatus (Int) -> last_http_status integer NULL
lastNormalizedErrorCode (String) -> last_normalized_error_code character varying(120) NULL
lastSanitizedErrorMessage (String) -> last_sanitized_error_message character varying(500) NULL
lastProviderStatus (String) -> last_provider_status character varying(40) NULL
lastProviderMetadata (Json) -> last_provider_metadata jsonb NULL
responseStorageKey (String) -> response_storage_key character varying(700) NULL
responseSha256 (String) -> response_sha256 character(64) NULL
responseContentType (String) -> response_content_type character varying(120) NULL
responseReceivedAt (DateTime) -> response_received_at timestamp(3) without time zone NULL
version (Int) -> version integer NOT NULL DEFAULT 0
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_submission_due_work_idx ON public.fiscal_submissions USING btree (status, next_attempt_at)
CREATE INDEX fiscal_submission_environment_status_idx ON public.fiscal_submissions USING btree (environment, status)
CREATE INDEX fiscal_submission_scope_status_idx ON public.fiscal_submissions USING btree (tenant_id, company_id, status)
CREATE UNIQUE INDEX fiscal_submissions_clave_key ON public.fiscal_submissions USING btree (clave)
CREATE UNIQUE INDEX fiscal_submissions_fiscal_document_id_key ON public.fiscal_submissions USING btree (fiscal_document_id)
CREATE UNIQUE INDEX fiscal_submissions_pkey ON public.fiscal_submissions USING btree (id)
~~~

## fiscal_terminals · FiscalTerminal

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
branchId (String) -> branch_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
code (String) -> code character(5) NOT NULL
name (String) -> name character varying(120) NOT NULL
active (Boolean) -> active boolean NOT NULL DEFAULT true
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL
CHECK ((code ~ '^[0-9]{5}$'::text))
FOREIGN KEY (branch_id) REFERENCES fiscal_branches(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_terminals_tenant_company_environment_active_idx ON public.fiscal_terminals USING btree (tenant_id, company_id, environment, active)
CREATE UNIQUE INDEX fiscal_terminals_branch_code_key ON public.fiscal_terminals USING btree (branch_id, code)
CREATE UNIQUE INDEX fiscal_terminals_pkey ON public.fiscal_terminals USING btree (id)
~~~

## fiscal_xml_artifacts · FiscalXmlArtifact

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
fiscalDocumentId (String) -> fiscal_document_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
documentType (FiscalDocumentType) -> document_type "FiscalDocumentType" NOT NULL
schemaVersion (String) -> schema_version character varying(20) NOT NULL
xmlProfileVersion (String) -> xml_profile_version character varying(40) NOT NULL
unsignedXmlStorageKey (String) -> unsigned_xml_storage_key character varying(700) NULL
unsignedXmlSha256 (String) -> unsigned_xml_sha256 character(64) NULL
signedXmlStorageKey (String) -> signed_xml_storage_key character varying(700) NULL
signedXmlSha256 (String) -> signed_xml_sha256 character(64) NULL
xsdValidationStatus (FiscalXmlValidationStatus) -> xsd_validation_status "FiscalXmlValidationStatus" NOT NULL DEFAULT 'NOT_VALIDATED'::"FiscalXmlValidationStatus"
xsdValidatedAt (DateTime) -> xsd_validated_at timestamp(3) without time zone NULL
xsdValidationErrors (Json) -> xsd_validation_errors jsonb NULL
signingCertificateId (String) -> signing_certificate_id uuid NULL
signatureProfile (String) -> signature_profile character varying(60) NULL
signatureAlgorithm (String) -> signature_algorithm character varying(120) NULL
digestAlgorithm (String) -> digest_algorithm character varying(120) NULL
canonicalizationMethod (String) -> canonicalization_method character varying(120) NULL
signedAt (DateTime) -> signed_at timestamp(3) without time zone NULL
signatureVerifiedAt (DateTime) -> signature_verified_at timestamp(3) without time zone NULL
processingAttemptCount (Int) -> processing_attempt_count integer NOT NULL DEFAULT 0
lastErrorCode (String) -> last_error_code character varying(120) NULL
lastErrorMessage (String) -> last_error_message character varying(500) NULL
createdAt (DateTime) -> created_at timestamp(3) without time zone NOT NULL DEFAULT CURRENT_TIMESTAMP
updatedAt (DateTime) -> updated_at timestamp(3) without time zone NOT NULL
FOREIGN KEY (company_id) REFERENCES companies(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (fiscal_document_id) REFERENCES fiscal_documents(id) ON UPDATE CASCADE ON DELETE RESTRICT
FOREIGN KEY (signing_certificate_id) REFERENCES fiscal_signing_certificates(id) ON UPDATE CASCADE ON DELETE SET NULL
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX fiscal_xml_artifact_scope_type_idx ON public.fiscal_xml_artifacts USING btree (tenant_id, company_id, environment, document_type)
CREATE INDEX fiscal_xml_artifact_validation_idx ON public.fiscal_xml_artifacts USING btree (tenant_id, company_id, xsd_validation_status)
CREATE UNIQUE INDEX fiscal_xml_artifacts_pkey ON public.fiscal_xml_artifacts USING btree (id)
CREATE UNIQUE INDEX fiscal_xml_artifacts_tenant_id_company_id_fiscal_document_id_sc ON public.fiscal_xml_artifacts USING btree (tenant_id, company_id, fiscal_document_id, schema_version, xml_profile_version)
~~~

## hacienda_connections · HaciendaConnection

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
companyId (String) -> company_id uuid NOT NULL
environment (HaciendaEnvironment) -> environment "HaciendaEnvironment" NOT NULL
status (HaciendaConnectionStatus) -> status "HaciendaConnectionStatus" NOT NULL DEFAULT 'NOT_CONFIGURED'::"HaciendaConnectionStatus"
secretReference (String) -> secret_reference character varying(500) NOT NULL
lastValidatedAt (DateTime) -> last_validated_at timestamp with time zone NULL
lastSuccessfulAuthAt (DateTime) -> last_successful_auth_at timestamp with time zone NULL
lastValidationErrorCode (String) -> last_validation_error_code character varying(100) NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL DEFAULT now()
FOREIGN KEY (company_id) REFERENCES companies(id)
FOREIGN KEY (tenant_id) REFERENCES tenants(id)
PRIMARY KEY (id)
UNIQUE (company_id, environment)
CREATE INDEX idx_hacienda_connections_tenant_id ON public.hacienda_connections USING btree (tenant_id)
CREATE INDEX idx_hacienda_connections_tenant_status ON public.hacienda_connections USING btree (tenant_id, status)
CREATE UNIQUE INDEX hacienda_connections_company_env_unique ON public.hacienda_connections USING btree (company_id, environment)
CREATE UNIQUE INDEX hacienda_connections_pkey ON public.hacienda_connections USING btree (id)
~~~

## receiver_artifacts · SQLx

~~~sql
SQLx -> id uuid NOT NULL
SQLx -> tenant_id uuid NOT NULL
SQLx -> company_id uuid NOT NULL
SQLx -> environment "HaciendaEnvironment" NOT NULL
SQLx -> message_id uuid NOT NULL
SQLx -> kind text NOT NULL
SQLx -> storage_key text NOT NULL
SQLx -> sha256 character(64) NOT NULL
SQLx -> size_bytes integer NOT NULL
SQLx -> signing_certificate_id uuid NULL
SQLx -> unsigned_xml_storage_key text NULL
SQLx -> unsigned_xml_sha256 character(64) NULL
SQLx -> created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp()
CHECK ((((kind = 'SIGNED_XML'::text) AND (num_nonnulls(signing_certificate_id, unsigned_xml_storage_key, unsigned_xml_sha256) = 3)) OR ((kind = 'HACIENDA_RESPONSE_XML'::text) AND (num_nonnulls(signing_certificate_id, unsigned_xml_storage_key, unsigned_xml_sha256) = 0))))
CHECK ((kind = ANY (ARRAY['SIGNED_XML'::text, 'HACIENDA_RESPONSE_XML'::text])))
CHECK ((size_bytes > 0))
FOREIGN KEY (signing_certificate_id) REFERENCES fiscal_signing_certificates(id)
FOREIGN KEY (tenant_id, company_id, environment, message_id) REFERENCES receiver_messages(tenant_id, company_id, environment, id)
PRIMARY KEY (id)
UNIQUE (message_id, kind)
UNIQUE (storage_key)
CREATE UNIQUE INDEX receiver_artifacts_message_id_kind_key ON public.receiver_artifacts USING btree (message_id, kind)
CREATE UNIQUE INDEX receiver_artifacts_pkey ON public.receiver_artifacts USING btree (id)
CREATE UNIQUE INDEX receiver_artifacts_storage_key_key ON public.receiver_artifacts USING btree (storage_key)
~~~

## receiver_message_keys · SQLx

~~~sql
SQLx -> tenant_id uuid NOT NULL
SQLx -> company_id uuid NOT NULL
SQLx -> environment "HaciendaEnvironment" NOT NULL
SQLx -> key uuid NOT NULL
SQLx -> operation_id uuid NOT NULL
FOREIGN KEY (tenant_id, company_id, environment, operation_id) REFERENCES receiver_messages(tenant_id, company_id, environment, id)
PRIMARY KEY (tenant_id, company_id, environment, key)
CREATE UNIQUE INDEX receiver_message_keys_pkey ON public.receiver_message_keys USING btree (tenant_id, company_id, environment, key)
~~~

## receiver_messages · SQLx

~~~sql
SQLx -> id uuid NOT NULL
SQLx -> tenant_id uuid NOT NULL
SQLx -> company_id uuid NOT NULL
SQLx -> environment "HaciendaEnvironment" NOT NULL
SQLx -> api_key_id uuid NOT NULL
SQLx -> issuance_point_id uuid NOT NULL
SQLx -> invoice_key character(50) NOT NULL
SQLx -> receiver_sequence character(20) NOT NULL
SQLx -> decision text NOT NULL
SQLx -> authorization_id text NOT NULL
SQLx -> reason text NULL
SQLx -> order_body jsonb NOT NULL
SQLx -> total numeric(18,5) NOT NULL
SQLx -> tax numeric(18,5) NOT NULL
SQLx -> request_hash character(64) NOT NULL
SQLx -> delivery_status text NOT NULL DEFAULT 'QUEUED'::text
SQLx -> hacienda_status text NOT NULL DEFAULT 'UNKNOWN'::text
SQLx -> created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp()
CHECK (((((decision = 'ACCEPT'::text) AND (substr((receiver_sequence)::text, 9, 2) = '05'::text)) OR ((decision = 'PARTIAL'::text) AND (substr((receiver_sequence)::text, 9, 2) = '06'::text))) OR ((decision = 'REJECT'::text) AND (substr((receiver_sequence)::text, 9, 2) = '07'::text))))
CHECK (((decision = 'ACCEPT'::text) OR (reason IS NOT NULL)))
CHECK (((length(btrim(reason)) >= 5) AND (length(btrim(reason)) <= 160)))
CHECK ((btrim(authorization_id) <> ''::text))
CHECK ((invoice_key ~ '^506[0-9]{26}01[0-9]{19}$'::text))
CHECK ((receiver_sequence ~ '^[0-9]{8}0[567][0-9]{10}$'::text))
CHECK ((tax >= (0)::numeric))
CHECK ((total >= (0)::numeric))
FOREIGN KEY (api_key_id) REFERENCES api_keys(id)
FOREIGN KEY (company_id) REFERENCES companies(id)
FOREIGN KEY (issuance_point_id) REFERENCES fiscal_issuance_points(id)
FOREIGN KEY (tenant_id) REFERENCES tenants(id)
PRIMARY KEY (id)
UNIQUE (tenant_id, company_id, environment, id)
UNIQUE (tenant_id, company_id, environment, receiver_sequence)
CREATE UNIQUE INDEX receiver_messages_pkey ON public.receiver_messages USING btree (id)
CREATE UNIQUE INDEX receiver_messages_tenant_id_company_id_environment_id_key ON public.receiver_messages USING btree (tenant_id, company_id, environment, id)
CREATE UNIQUE INDEX receiver_messages_tenant_id_company_id_environment_receiver_key ON public.receiver_messages USING btree (tenant_id, company_id, environment, receiver_sequence)
CREATE UNIQUE INDEX receiver_pending_invoice ON public.receiver_messages USING btree (tenant_id, company_id, environment, invoice_key) WHERE (delivery_status <> 'FINISHED'::text)
~~~

## receiver_sequences · SQLx

~~~sql
SQLx -> id uuid NOT NULL
SQLx -> tenant_id uuid NOT NULL
SQLx -> company_id uuid NOT NULL
SQLx -> environment "HaciendaEnvironment" NOT NULL
SQLx -> branch_code character(3) NOT NULL
SQLx -> terminal_code character(5) NOT NULL
SQLx -> document_type text NOT NULL
SQLx -> next_value bigint NOT NULL DEFAULT 1
SQLx -> last_assigned bigint NULL
SQLx -> created_at timestamp with time zone NOT NULL DEFAULT now()
SQLx -> updated_at timestamp with time zone NOT NULL DEFAULT now()
CHECK ((document_type = ANY (ARRAY['RECEIVER_ACCEPT'::text, 'RECEIVER_PARTIAL'::text, 'RECEIVER_REJECT'::text])))
FOREIGN KEY (company_id) REFERENCES companies(id)
FOREIGN KEY (tenant_id) REFERENCES tenants(id)
PRIMARY KEY (id)
UNIQUE (tenant_id, company_id, environment, branch_code, terminal_code, document_type)
CREATE UNIQUE INDEX receiver_sequences_pkey ON public.receiver_sequences USING btree (id)
CREATE UNIQUE INDEX receiver_sequences_tenant_id_company_id_environment_branch__key ON public.receiver_sequences USING btree (tenant_id, company_id, environment, branch_code, terminal_code, document_type)
~~~

## refresh_tokens · RefreshToken

~~~sql
id (String) -> id uuid NOT NULL
userId (String) -> user_id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
tokenHash (String) -> token_hash character varying(255) NOT NULL
used (Boolean) -> used boolean NOT NULL DEFAULT false
expiresAt (DateTime) -> expires_at timestamp with time zone NOT NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
FOREIGN KEY (user_id) REFERENCES users(id) ON UPDATE CASCADE ON DELETE CASCADE
PRIMARY KEY (id)
CREATE INDEX refresh_tokens_expires_at_idx ON public.refresh_tokens USING btree (expires_at)
CREATE INDEX refresh_tokens_user_id_idx ON public.refresh_tokens USING btree (user_id)
CREATE UNIQUE INDEX refresh_tokens_pkey ON public.refresh_tokens USING btree (id)
CREATE UNIQUE INDEX refresh_tokens_token_hash_key ON public.refresh_tokens USING btree (token_hash)
~~~

## tenants · Tenant

~~~sql
id (String) -> id uuid NOT NULL
name (String) -> name character varying(255) NOT NULL
slug (String) -> slug character varying(100) NOT NULL
status (TenantStatus) -> status "TenantStatus" NOT NULL DEFAULT 'ACTIVE'::"TenantStatus"
plan (TenantPlan) -> plan "TenantPlan" NOT NULL DEFAULT 'TRIAL'::"TenantPlan"
metadata (Json) -> metadata jsonb NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL DEFAULT now()
PRIMARY KEY (id)
CREATE UNIQUE INDEX tenants_pkey ON public.tenants USING btree (id)
CREATE UNIQUE INDEX tenants_slug_key ON public.tenants USING btree (slug)
~~~

## users · User

~~~sql
id (String) -> id uuid NOT NULL
tenantId (String) -> tenant_id uuid NOT NULL
email (String) -> email character varying(255) NOT NULL
passwordHash (String) -> password_hash character varying(255) NOT NULL
firstName (String) -> first_name character varying(100) NULL
lastName (String) -> last_name character varying(100) NULL
role (UserRole) -> role "UserRole" NOT NULL DEFAULT 'MEMBER'::"UserRole"
status (UserStatus) -> status "UserStatus" NOT NULL DEFAULT 'ACTIVE'::"UserStatus"
lastLoginAt (DateTime) -> last_login_at timestamp with time zone NULL
createdAt (DateTime) -> created_at timestamp with time zone NOT NULL DEFAULT now()
updatedAt (DateTime) -> updated_at timestamp with time zone NOT NULL DEFAULT now()
FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON UPDATE CASCADE ON DELETE RESTRICT
PRIMARY KEY (id)
CREATE INDEX users_tenant_id_status_idx ON public.users USING btree (tenant_id, status)
CREATE UNIQUE INDEX users_pkey ON public.users USING btree (id)
CREATE UNIQUE INDEX users_tenant_id_email_key ON public.users USING btree (tenant_id, email)
~~~

## Enumeraciones

- ApiKeyEnv · LIVE, TEST
- ApiKeyStatus · ACTIVE, REVOKED, EXPIRED
- CompanyStatus · ACTIVE, INACTIVE
- DocumentDeliveryChannel · EMAIL
- DocumentDeliveryKind · INITIAL_DOCUMENT, HACIENDA_RESPONSE, ACCEPTED_FISCAL_PACKAGE
- DocumentDeliveryStatus · PENDING, QUEUED, SENDING, DELIVERED, RETRY_PENDING, FAILED, MANUAL_REVIEW_REQUIRED, CANCELLED
- EventClass · FISCAL_AUDIT, TECHNICAL, SECURITY
- FiscalArtifactType · SIGNED_XML, HACIENDA_RESPONSE_XML, PDF
- FiscalDocumentStatus · READY_FOR_XML, XML_GENERATED, XML_VALIDATED, SIGNED, READY_TO_SUBMIT, ACCEPTED, REJECTED, SUPERSEDED
- FiscalDocumentType · INVOICE, TICKET, CREDIT_NOTE, DEBIT_NOTE
- FiscalIdempotencyStatus · IN_PROGRESS, COMPLETED
- FiscalSigningCertificateStatus · ACTIVE, DISABLED, EXPIRED, REPLACED, INVALID
- FiscalSigningCertificateType · HACIENDA_CRYPTOGRAPHIC_KEY, LEGAL_DIGITAL_SIGNATURE
- FiscalSubmissionStatus · REQUESTED, QUEUED, SUBMITTING, POST_OUTCOME_UNKNOWN, ACKNOWLEDGED, PROCESSING, ACCEPTED, REJECTED, TECHNICAL_RETRY_PENDING, MANUAL_REVIEW_REQUIRED, SUPERSEDED
- FiscalXmlValidationStatus · NOT_VALIDATED, VALID, INVALID
- HaciendaConnectionStatus · NOT_CONFIGURED, PENDING_VALIDATION, CONNECTED, INVALID_CREDENTIALS, UNAVAILABLE, DISABLED
- HaciendaEnvironment · PRODUCTION, SANDBOX
- HaciendaVerificationStatus · VERIFIED, NOT_FOUND, UNAVAILABLE, ERROR, SKIPPED
- IdentificationType · FISICA, JURIDICA, DIMEX, NITE
- TenantPlan · TRIAL, STARTER, PROFESSIONAL, ENTERPRISE
- TenantStatus · ACTIVE, SUSPENDED, CANCELLED
- UserRole · TENANT_ADMIN, MEMBER, READ_ONLY
- UserStatus · ACTIVE, INACTIVE, PENDING_VERIFICATION
