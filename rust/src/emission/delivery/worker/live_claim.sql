AND j.id=$4 AND j.lease_version=$5 AND j.phase=$6
AND EXISTS (SELECT FROM fiscal_documents bound WHERE bound.id=w.document_id
            AND bound.origin_consumer_id=$7 AND bound.tenant_id=w.tenant_id)
AND slots.occupied=0
AND (SELECT count(*) FROM fiscal_jobs active WHERE active.result IS NULL
     AND active.lease_until>statement_timestamp()) < $8
