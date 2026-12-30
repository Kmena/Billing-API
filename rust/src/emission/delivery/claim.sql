SELECT w.*,j.review_limits,
    coalesce((SELECT a.http_status=401 FROM fiscal_attempts a WHERE a.job_id=j.id AND a.phase=j.phase
              ORDER BY a.lease_version DESC LIMIT 1),false) AS repeated_unauthorized,
    coalesce(w.status IN ('ACCEPTED','REJECTED','SUPERSEDED','FINISHED')
       OR w.document_status IN ('ACCEPTED','REJECTED','SUPERSEDED'),false) AS terminal,
    age.too_old,
    (SELECT count(*)::int+1 FROM fiscal_attempts a WHERE a.job_id=j.id AND a.phase=j.phase)
       +CASE w.phase WHEN 'POST' THEN w.import_posts WHEN 'QUERY' THEN w.import_queries ELSE 0 END AS phase_attempt
