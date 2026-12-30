-- BA01-scope only. Caller supplies BEGIN READ ONLY, SET LOCAL ROLE vt06
-- and ROLLBACK. One SELECT; the documents and artifacts exist only as CTEs.
WITH actors AS MATERIALIZED (
    SELECT g.actor,g.tenant_id,g.company_id,g.association_id,g.consumer_id,
           g.environment::text AS env,g.version,g.operations,p.id AS point,k.scopes
    FROM billing_lab_grants g
    JOIN tenants t ON t.id=g.tenant_id AND t.status='ACTIVE' AND t.slug IN ('ba08-lab-0','ba08-lab-1')
    JOIN companies c ON c.id=g.company_id AND c.tenant_id=g.tenant_id AND c.status='ACTIVE'
    JOIN fiscal_issuance_points p ON p.id=ANY(g.point_ids) AND p.company_id=c.id
        AND p.tenant_id=t.id AND p.environment=g.environment AND p.active
    JOIN api_keys k ON k.id=g.actor AND k.tenant_id=t.id
    WHERE current_user='vt06' AND current_setting('transaction_read_only')='on'
      AND g.environment='SANDBOX'
), owners AS (
    SELECT DISTINCT tenant_id,company_id,association_id,consumer_id,env,point FROM actors
), kinds(kind,read_scope) AS (
    VALUES ('FE','invoices:read'),('TE','tickets:read'),
           ('NC','credit-notes:read'),('ND','debit-notes:read')
), documents AS MATERIALIZED (
    SELECT o.*,k.*,row_number() OVER (ORDER BY association_id,kind) AS doc
    FROM owners o CROSS JOIN kinds k
), artifacts AS (
    SELECT d.*,a.asset
    FROM documents d CROSS JOIN (VALUES ('signed'),('response')) a(asset)
), scenarios(code,relation,kind,endpoint,variation) AS (
    VALUES
    ('R01','own','FE','detail','base'),
    ('R02','own','TE','detail','base'),
    ('R03','own','NC','detail','base'),
    ('R04','own','ND','detail','base'),
    ('R05','own','FE','status','base'),
    ('R06','own','FE','signed','base'),
    ('R07','own','FE','response','base'),
    ('R08','peer','FE','detail','base'),
    ('R09','peer','FE','detail','delegate'),
    ('R10','peer','FE','signed','delegate'),
    ('R11','peer','FE','response','delegate_no_download'),
    ('R12','company','FE','detail','delegate'),
    ('R13','tenant','FE','detail','delegate'),
    ('R14','own','FE','detail','wrong_env'),
    ('R15','own','FE','detail','wrong_point'),
    ('R16','own','FE','detail','wrong_origin'),
    ('R17','own','FE','detail','old_version'),
    ('R18','own','FE','detail','inactive'),
    ('R19','own','FE','unknown','base'),
    ('R20','own','FE','signed','wrong_asset'),
    ('R21','own','FE','detail','no_scope'),
    ('R22','own','FE','response','no_read'),
    ('R23','peer','FE','response','base'),
    ('R24','peer','FE','response','delegate'),
    ('R25','own','FE','detail','wrong_kind'),
    ('R26','own','FE','status','no_read')
), requests AS (
    SELECT s.*,a.*,d.doc AS requested_doc,d.association_id AS origin_association,
        d.consumer_id AS origin_app,
        CASE s.variation WHEN 'delegate' THEN array_append(a.operations,'read_other')
            WHEN 'delegate_no_download' THEN array_remove(array_append(a.operations,'read_other'),'download')
            WHEN 'no_read' THEN array_remove(a.operations,'read_own')
            ELSE a.operations END AS simulated_rights
    FROM actors a CROSS JOIN scenarios s
    JOIN documents d ON d.kind=s.kind AND CASE s.relation
        WHEN 'own' THEN d.association_id=a.association_id
        WHEN 'peer' THEN d.company_id=a.company_id AND d.association_id<>a.association_id
        WHEN 'company' THEN d.tenant_id=a.tenant_id AND d.company_id<>a.company_id
        WHEN 'tenant' THEN d.tenant_id<>a.tenant_id END
), observations AS (
    SELECT r.code,r.actor,r.requested_doc,r.endpoint,visible.doc,
        (visible.tenant_id,visible.company_id,visible.env,visible.point,visible.consumer_id,
            visible.association_id,visible.kind,visible.doc,visible.resource)
        IS DISTINCT FROM (r.tenant_id,r.company_id,r.env,r.point,r.origin_app,
            r.origin_association,r.kind,r.requested_doc,r.endpoint) AS mismatch
    FROM requests r
    LEFT JOIN LATERAL (
        SELECT d.*,coalesce(x.asset,r.endpoint) AS resource
        FROM documents d
        LEFT JOIN artifacts x ON x.doc=d.doc AND x.env=d.env AND x.point=d.point
            AND x.tenant_id=d.tenant_id AND x.company_id=d.company_id
            AND x.association_id=d.association_id AND x.consumer_id=d.consumer_id
            AND x.asset=r.endpoint
            AND x.doc=CASE WHEN r.variation='wrong_asset' THEN r.requested_doc+1 ELSE r.requested_doc END
        WHERE d.doc=r.requested_doc AND d.tenant_id=r.tenant_id AND d.company_id=r.company_id
          AND d.env=CASE WHEN r.variation='wrong_env' THEN 'UNKNOWN' ELSE r.env END
          AND d.kind=CASE WHEN r.variation='wrong_kind' THEN 'TE' ELSE r.kind END
          AND d.point=CASE WHEN r.variation='wrong_point' THEN NULL::uuid ELSE r.point END
          AND d.consumer_id=CASE WHEN r.variation='wrong_origin' THEN NULL::uuid ELSE r.origin_app END
          AND d.association_id=r.origin_association
          AND EXISTS (SELECT FROM actors actual WHERE actual.actor=r.actor
              AND actual.association_id=r.association_id AND actual.tenant_id=r.tenant_id
              AND actual.company_id=r.company_id AND actual.consumer_id=r.consumer_id
              AND actual.version=CASE WHEN r.variation='old_version' THEN r.version-1 ELSE r.version END
              AND r.variation<>'inactive')
          AND d.read_scope=ANY(CASE WHEN r.variation='no_scope' THEN ARRAY[]::text[] ELSE r.scopes::text[] END)
          AND CASE WHEN d.consumer_id=r.consumer_id AND d.association_id=r.association_id
                   THEN 'read_own' ELSE 'read_other' END=ANY(r.simulated_rights)
          AND (r.endpoint IN ('detail','status') OR
              (r.endpoint IN ('signed','response') AND 'download'=ANY(r.simulated_rights) AND x.doc IS NOT NULL))
    ) visible ON true
)
SELECT code,count(DISTINCT (actor,requested_doc)),count(doc),
       count(*) FILTER (WHERE doc IS NOT NULL AND mismatch)
FROM observations GROUP BY code ORDER BY code;
