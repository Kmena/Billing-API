-- Disposable partition only. Guard the same irreversible mutations even
-- if a stale worker or client retained its database connection.
CREATE TABLE qx_owner(singleton boolean PRIMARY KEY CHECK(singleton), authority text NOT NULL
  CHECK(authority IN ('pause','rust','nest')));
INSERT INTO qx_owner VALUES(true,'pause');
CREATE TABLE qx_hold AS
 SELECT s.id, 'MANUAL_REVIEW' AS disposition, 'Rust' AS custodian
 FROM fiscal_submissions s JOIN fiscal_documents d ON s.fiscal_document_id=d.id
 WHERE d.idempotency_key='historical' AND s.status='REQUESTED' AND s.attempt_count=0;

CREATE FUNCTION qx_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE active text; client text := current_setting('application_name');
BEGIN
 SELECT authority INTO STRICT active FROM qx_owner FOR SHARE;
 IF active='pause' AND client='qx09_transfer' AND TG_TABLE_NAME='fiscal_jobs'
    AND TG_OP='INSERT' AND to_jsonb(NEW)->>'legacy_job' IS NOT NULL THEN RETURN NEW; END IF;
 IF active='rust' AND client IN ('qx09_api','qx09_worker') THEN RETURN NEW; END IF;
 IF active='nest' AND client NOT LIKE 'qx09_%' THEN
    IF TG_TABLE_NAME='fiscal_documents' AND to_jsonb(NEW)->>'type'='INVOICE' THEN RETURN NEW; END IF;
    IF TG_TABLE_NAME='fiscal_sequences' AND to_jsonb(NEW)->>'document_type'='INVOICE' THEN RETURN NEW; END IF;
    IF TG_TABLE_NAME='fiscal_submissions' AND to_jsonb(NEW)->>'document_type'='INVOICE'
       AND NOT EXISTS(SELECT FROM qx_hold WHERE id::text=to_jsonb(NEW)->>'id') THEN RETURN NEW; END IF;
    IF TG_TABLE_NAME='fiscal_idempotency_keys' THEN RETURN NEW; END IF;
 END IF;
 RAISE EXCEPTION 'inactive billing writer' USING ERRCODE='42501';
END $$;
DO $$
DECLARE relation text;
BEGIN
 FOREACH relation IN ARRAY ARRAY['fiscal_documents','fiscal_sequences','fiscal_submissions',
   'fiscal_jobs','fiscal_attempts','receiver_sequences','receiver_messages','receiver_artifacts',
   'fiscal_idempotency_keys','fiscal_xml_artifacts','fiscal_artifacts']
 LOOP
   EXECUTE format('CREATE TRIGGER qx_exclusive BEFORE INSERT OR UPDATE OR DELETE ON %I
      FOR EACH ROW EXECUTE FUNCTION qx_guard()',relation);
 END LOOP;
END $$;

-- A lost job is never interpreted as permission to post. This fixture
-- recognizes exactly one REQUESTED in custody, a bounded initial pg-boss
-- delivery and the fully linked jobs of the Rust consumer.
CREATE VIEW qx_balance AS
 SELECT s.id, CASE
   WHEN h.id IS NOT NULL AND j.id IS NULL AND s.status='REQUESTED' AND s.attempt_count=0 THEN h.disposition
   WHEN j.id IS NULL AND s.status='QUEUED' AND s.attempt_count=0 THEN 'CHECK_BOSS'
   WHEN j.id IS NULL THEN 'BLOCK'
   WHEN j.result IS NOT NULL THEN j.result
   WHEN j.uncertain OR j.acknowledged OR j.post_count>0 THEN 'INQUIRY'
   ELSE 'SAFE' END AS disposition
 FROM fiscal_submissions s LEFT JOIN fiscal_jobs j ON j.submission_id=s.id
 LEFT JOIN qx_hold h ON h.id=s.id
 UNION ALL
 SELECT m.id, CASE WHEN j.id IS NULL THEN 'BLOCK' WHEN j.result IS NOT NULL THEN j.result
   WHEN j.uncertain OR j.acknowledged OR j.post_count>0 THEN 'INQUIRY' ELSE 'SAFE' END
 FROM receiver_messages m LEFT JOIN fiscal_jobs j ON j.receiver_message_id=m.id;
