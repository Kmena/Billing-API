//! Explicit creation commands. The read-only pilot never mounts these routes.
mod adjustment;
mod credit_limit;
pub mod delivery;
#[cfg(feature = "lab")]
mod dispose;
mod document;
mod http;
#[cfg(all(feature="lab",feature="lab-multi"))]
mod invoice_scope;
mod payload;
mod receiver;
mod reference_age;
pub mod signing;
pub mod xml;
use crate::{
    access::{self, Allowed, Denied, Environment, EnvironmentSecrets, Event, Operation, Target},
    auth,
};
use axum::http::{HeaderMap, StatusCode};
pub use http::router;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Denied>;
type Reply = (StatusCode, Value);

pub async fn migrate(db: &PgPool) -> std::result::Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate::Migrator::new(std::path::Path::new("migrations"))
        .await?
        .run(db)
        .await?;
    sqlx::query("SELECT provision_receiver_sequences()")
        .execute(db)
        .await?;
    Ok(())
}

fn bad(code: &str) -> Denied {
    Denied::new(400, code)
}
fn conflict(code: &str) -> Denied {
    Denied::new(409, code)
}
fn missing() -> Denied {
    Denied::new(404, "FISCAL_IDENTITY_NOT_FOUND")
}
fn require(ok: bool, code: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(bad(code)) }
}
fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| bad("INVALID_FISCAL_FIELDS"))
}
fn digits(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|x| x.is_ascii_digit())
}
fn point_codes(selection: &Value) -> Result<String> {
    payload::only(selection, &["branchCode", "terminalCode"])?;
    let (branch, terminal) = (
        text(selection, "branchCode")?,
        text(selection, "terminalCode")?,
    );
    require(
        digits(branch, 3) && digits(terminal, 5),
        "SANDBOX_ISSUANCE_POINT_INVALID",
    )?;
    Ok(format!("{branch}{terminal}"))
}
fn uuid(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw)
        .ok()
        .filter(|_| raw.len() == 36)
        .ok_or_else(|| bad("INVALID_ID"))
}
fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let first = values
        .next()
        .map(|v| v.to_str().map_err(|_| bad("INVALID_HEADER")))
        .transpose()?;
    require(values.next().is_none(), "AMBIGUOUS_HEADER")?;
    Ok(first)
}
fn idempotency(headers: &HeaderMap) -> Result<&str> {
    header(headers, "idempotency-key")?
        .filter(|s| !s.trim().is_empty() && s.len() <= 255)
        .ok_or_else(|| bad("IDEMPOTENCY_KEY_REQUIRED"))
}

struct Scope<'a> {
    tenant: Uuid,
    actor: Uuid,
    target: Target,
    op: Operation<'a>,
    correlation: Uuid,
}
impl Scope<'_> {
    fn company(&self) -> Uuid {
        self.target.company
    }
    fn env(&self) -> &'static str {
        self.target.environment.name()
    }
    fn kind(&self) -> &'static str {
        self.op.policy().2.expect("write operation")
    }
    fn operation(&self) -> String {
        format!(
            "fiscal-document.create.{}",
            self.kind().to_ascii_lowercase()
        )
    }

    async fn allocate(&self, db: &mut PgConnection, selection: &Value) -> Result<Number> {
        self.allocate_with(db, selection, &EnvironmentSecrets).await
    }

    async fn allocate_with(
        &self, db: &mut PgConnection, selection: &Value, provider: &impl access::SecretProvider,
    ) -> Result<Number> {
        let ticket = matches!(self.op, Operation::Ticket);
        if ticket && !selection.is_null() {
            return Err(bad("SANDBOX_ISSUANCE_POINT_INVALID"));
        }
        let requested = if selection.is_null() {
            None
        } else {
            Some(point_codes(selection)?)
        };
        // The company row serializes a single buyer's cross-series MR
        // decisions. Lock all referenced configuration before final checks.
        for table in [
            "company_fiscal_profiles",
            "company_economic_activities",
            "hacienda_connections",
            "fiscal_signing_certificates",
            "fiscal_branches",
            "fiscal_terminals",
            "fiscal_issuance_points",
        ] {
            lab_probe!("allocate.lock",execute, sqlx::query(&format!(
                "SELECT id FROM {table} WHERE company_id=$1 AND tenant_id=$2 ORDER BY id FOR SHARE"
            ))
            .bind(self.company())
            .bind(self.tenant)
            .execute(&mut *db)
            .await)?;
        }
        let (point,branch,terminal):(Uuid,String,String)=lab_probe!("allocate.point",fetch_optional, sqlx::query_as(
            "SELECT id,branch_code,terminal_code FROM fiscal_issuance_points
            WHERE tenant_id=$1 AND company_id=$2 AND environment::text=$3 AND active
            AND CASE WHEN $4::text IS NULL THEN is_default ELSE branch_code||terminal_code=$4 END ORDER BY id LIMIT 1")
            .bind(self.tenant).bind(self.company()).bind(self.env()).bind(requested).fetch_optional(&mut *db).await)?
            .ok_or_else(|| if ticket { bad("FISCAL_ISSUANCE_POINT_REQUIRED") }
                else { Denied::new(422,"ISSUANCE_POINT_MISSING") })?;
        lab_probe!("allocate.select",execute, sqlx::query("SELECT set_config('billing.point',$1,true)")
            .bind(point.to_string())
            .execute(&mut *db)
            .await)?;
        let table = self.op.sequence_table();
        let sequence:Option<Uuid>=lab_probe!("allocate.sequence",fetch_optional, sqlx::query_scalar(&format!("SELECT id FROM {table} WHERE tenant_id=$1 AND company_id=$2
            AND environment::text=$3 AND branch_code=$4 AND terminal_code=$5 AND document_type::text=$6 FOR UPDATE"))
            .bind(self.tenant).bind(self.company()).bind(self.env()).bind(&branch).bind(&terminal).bind(self.kind()).fetch_optional(&mut *db).await)?;
        if ticket && sequence.is_none() {
            return Err(bad("FISCAL_ISSUANCE_POINT_REQUIRED"));
        }
        let mut event = Event::new();
        let check = access::ready(
            db,
            Allowed {
                actor: self.actor,
                tenant: self.tenant,
                readiness: None,
            },
            self.target,
            self.op,
            provider,
            &mut event,
        )
        .await;
        event.actor = Some(self.actor);
        event.tenant = Some(self.tenant);
        let check = check.map_err(|error| {
            if ticket && error.readiness.as_ref()
                .and_then(|v| v["reasonCodes"].as_array())
                .is_some_and(|codes| codes.iter().any(|c| c == "ISSUANCE_POINT_MISSING")) {
                return bad("FISCAL_ISSUANCE_POINT_REQUIRED");
            }
            error
        });
        event.record(db, self.target, self.op, &check).await?;
        check?;
        let updated = match self.op {
            Operation::Respond { .. } => "clock_timestamp()",
            _ => "timezone('UTC',clock_timestamp())",
        };
        let value:i64=lab_probe!("allocate.advance",fetch_optional, sqlx::query_scalar(&format!("UPDATE {table} s SET last_assigned=s.next_value,next_value=s.next_value+1,
            updated_at={updated} FROM fiscal_sequence_review v
            WHERE s.id=$1 AND v.id=s.id AND v.document_type=s.document_type::text
            AND v.reconciled AND s.next_value BETWEEN 1 AND 9999999999
            AND EXISTS (SELECT FROM api_keys WHERE id=$2 AND (expires_at IS NULL OR expires_at>clock_timestamp()))
            RETURNING s.last_assigned"))
            .bind(sequence).bind(self.actor).fetch_optional(&mut *db).await)?
            .ok_or_else(||conflict("FISCAL_SEQUENCE_DISCREPANCY"))?;
        let code = match self.kind() {
            "INVOICE" => "01",
            "TICKET" => "04",
            "DEBIT_NOTE" => "02",
            "CREDIT_NOTE" => "03",
            "RECEIVER_ACCEPT" => "05",
            "RECEIVER_PARTIAL" => "06",
            "RECEIVER_REJECT" => "07",
            _ => unreachable!(),
        };
        let consecutive = format!("{branch}{terminal}{code}{value:010}");
        Ok(Number {
            point,
            value,
            branch,
            terminal,
            consecutive,
        })
    }

    async fn audit(&self, db: &mut PgConnection, id: Uuid) -> Result<()> {
        lab_probe!("create.audit",execute, sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,correlation_id,metadata)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,'FISCAL_AUDIT',$7,$8)")
            .bind(self.tenant).bind(self.company()).bind(self.actor).bind(format!("api-key:{}",self.actor))
            .bind(self.op.policy().0).bind(id.to_string()).bind(self.correlation.to_string())
            .bind(json!({"environment":self.env(),"type":self.kind()})).execute(db).await)?;
        Ok(())
    }
}

struct Number {
    point: Uuid,
    value: i64,
    branch: String,
    terminal: String,
    consecutive: String,
}

async fn execute(
    pool: &PgPool,
    headers: &HeaderMap,
    target: Target,
    op: Operation<'_>,
    body: &Value,
    correlation: Uuid,
) -> Result<Reply> {
    let key = auth::authenticate(headers, pool).await;
    let mut tx = pool.begin().await?;
    #[cfg(feature = "lab")]
    if matches!(op, Operation::DisposeInvoice) {
        // An admission may have committed while waiting for the invoice lock.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
    }
    let mut event = Event::new();
    let grant = match key {
        Err(err) => Err(Denied::new(err.status().as_u16(), err.code)),
        Ok(key) => {
            // Wait for conflicting updates, then use a fresh READ COMMITTED
            // snapshot to check the verified key, scope and assignment.
            let locked=sqlx::query("SELECT c.id FROM api_keys k JOIN tenants t ON t.id=k.tenant_id
                JOIN api_key_companies a ON a.api_key_id=k.id JOIN companies c ON c.id=a.company_id AND c.tenant_id=t.id
                WHERE k.id=$1 AND c.id=$2 FOR UPDATE OF c FOR SHARE OF t,k,a")
                .bind(key.id).bind(target.company).fetch_optional(&mut *tx).await?.is_some();
            match access::authorize(&mut tx, &key, target, op, &mut event).await {
                Ok(_) if !locked => Err(Denied::new(403, "API_KEY_COMPANY_NOT_AUTHORIZED")),
                other => other,
            }
        }
    };
    // Record access separately from the readiness check for new numbers.
    // A replay authorizes the current actor even after credential rotation.
    event.record(&mut tx, target, op, &grant).await?;
    let grant = match grant {
        Ok(g) => g,
        Err(err) => {
            tx.commit().await?;
            return Err(err);
        }
    };
    let scope = Scope {
        tenant: grant.tenant,
        actor: grant.actor,
        target,
        op,
        correlation,
    };
    let response = match op {
        Operation::ReadTicket | Operation::ReadCreditArtifact | Operation::ReadDebitArtifact if delivery::secure() => {
            let ty=if matches!(op,Operation::ReadTicket) {"TICKET"} else if matches!(op,Operation::ReadCreditArtifact) {"CREDIT_NOTE"} else {"DEBIT_NOTE"};
            let id=uuid(text(body,"id")?)?;
            let mut doc=document::fetch(&mut tx,&scope,id,ty).await?;
            for key in ["tenantId","issuerSnapshot","receiverSnapshot","originConsumerId","originAssociationId"] {
                doc.as_object_mut().unwrap().remove(key);
            }
            Ok((StatusCode::OK,doc))
        }
        Operation::ReadReceiverMessage => {
            receiver::status(&mut tx, &scope, uuid(text(body, "operationId")?)?)
                .await
                .map(|v| (StatusCode::OK, v))
        }
        Operation::ReadInvoiceIdentity | Operation::ReadTicketIdentity => document::recover(&mut tx, &scope, body)
            .await
            .map(|v| (StatusCode::OK, v)),
        _ if !matches!(target.environment, Environment::Sandbox) => {
            Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"))
        }
        _ if crate::runtime::writing_api()
            && !delivery::permitted(target.company) =>
        {
            Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"))
        }
        #[cfg(feature = "lab")]
        Operation::DisposeInvoice => dispose::apply(&mut tx, &scope, headers, body).await,
        Operation::Respond { .. } => receiver::create(&mut tx, &scope, headers, body).await,
        Operation::Ticket if delivery::secure() => {
            document::create(&mut tx, &scope, headers, body).await
        }
        Operation::Invoice | Operation::CreditNote | Operation::DebitNote => {
            document::create(&mut tx, &scope, headers, body).await
        }
        _ => Err(bad("OPERATION_UNSUPPORTED")),
    };
    // Before a failed readiness check the only writes are security audits.
    if response.is_ok()
        || matches!(&response,Err(e) if e.readiness.is_some() || e.code=="RECEIVER_MISMATCH")
    {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    response
}
