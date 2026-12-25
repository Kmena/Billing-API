-- Reconcile the high water mark without guessing or repairing any sequence.
CREATE VIEW fiscal_sequence_review AS
WITH series AS (
    SELECT tenant_id,company_id,environment,branch_code,terminal_code,document_type::text,
        id,next_value,last_assigned FROM fiscal_sequences
    UNION ALL
    SELECT tenant_id,company_id,environment,branch_code,terminal_code,document_type,
        id,next_value,last_assigned FROM receiver_sequences
), used AS (
    SELECT tenant_id,company_id,environment,branch_code,terminal_code,type::text AS document_type,
        sequence_value AS n, consecutive AS number
    FROM fiscal_documents
    UNION ALL
    SELECT tenant_id,company_id,environment,left(receiver_sequence,3),substr(receiver_sequence,4,5),
        CASE substr(receiver_sequence,9,2) WHEN '05' THEN 'RECEIVER_ACCEPT'
             WHEN '06' THEN 'RECEIVER_PARTIAL' ELSE 'RECEIVER_REJECT' END,
        right(receiver_sequence,10)::bigint,receiver_sequence
    FROM receiver_messages
), totals AS (
    SELECT tenant_id,company_id,environment,branch_code,terminal_code,document_type,
        max(n) AS highest, count(*) AS documents,
        bool_and(n BETWEEN 1 AND 9999999999 AND number=branch_code||terminal_code||
            CASE document_type WHEN 'INVOICE' THEN '01' WHEN 'DEBIT_NOTE' THEN '02'
             WHEN 'CREDIT_NOTE' THEN '03' WHEN 'TICKET' THEN '04'
             WHEN 'RECEIVER_ACCEPT' THEN '05' WHEN 'RECEIVER_PARTIAL' THEN '06'
             WHEN 'RECEIVER_REJECT' THEN '07' END||lpad(n::text,10,'0')) AS consistent
    FROM used GROUP BY 1,2,3,4,5,6
)
SELECT tenant_id,company_id,environment,branch_code,terminal_code,document_type,
    s.id,s.next_value,s.last_assigned,t.highest,t.documents,
    s.id IS NOT NULL AND s.next_value BETWEEN 1 AND 10000000000
      AND (s.last_assigned IS NULL OR s.last_assigned=s.next_value-1)
      -- STAG configures a starting next_value with NULL last_assigned.
      -- No independent opening balance ledger exists in this schema.
      AND CASE WHEN t.highest IS NULL
          THEN coalesce(s.last_assigned,0)=0 AND s.next_value<=9999999999
          ELSE t.consistent AND s.last_assigned IS NOT DISTINCT FROM t.highest END
      AS reconciled
FROM totals t FULL JOIN series s
USING(tenant_id,company_id,environment,branch_code,terminal_code,document_type);
