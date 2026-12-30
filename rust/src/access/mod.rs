//! Preflight for trusted handlers. This is neither an issuance endpoint nor
//! a reusable capability. Check again inside the allocating transaction.
mod readiness;
#[cfg(all(feature="lab",feature="lab-multi"))]
pub(crate) mod invoice_lab;

use crate::auth;
use axum::http::HeaderMap;
pub(crate) use readiness::connection_available;
pub use readiness::{EnvironmentSecrets, SecretKind, SecretProvider};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Environment {
    Sandbox,
    Production,
}

impl Environment {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sandbox => "SANDBOX",
            Self::Production => "PRODUCTION",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Target {
    pub company: Uuid,
    pub environment: Environment,
}

#[derive(Clone, Copy)]
pub enum Decision {
    Accept,
    Partial,
    Reject,
}

#[derive(Clone, Copy)]
pub enum Operation<'a> {
    Invoice,
    #[cfg(feature = "lab")]
    DisposeInvoice,
    Ticket,
    ReadTicket,
    ReadTicketIdentity,
    CreditNote,
    DebitNote,
    Respond {
        decision: Decision,
        invoice_xml: &'a str,
    },
    ReadReceiverMessage,
    ReconcileReceiverMessage,
    ReadInvoiceSubmission,
    ReadInvoiceArtifact,
    ReadCreditArtifact,
    ReadDebitArtifact,
    ReadInvoiceIdentity,
}

impl Operation<'_> {
    pub(crate) fn sequence_table(self) -> &'static str {
        match self {
            Self::Respond { .. } => "receiver_sequences",
            _ => "fiscal_sequences",
        }
    }

    // Scope and sequence kind are chosen by the handler, never from a
    // caller-supplied permission string.
    pub(crate) fn policy(self) -> (&'static str, &'static str, Option<&'static str>) {
        match self {
            Self::Ticket => ("ticket.create","tickets:write",Some("TICKET")),
            Self::ReadTicket => ("ticket.read","tickets:read",None),
            Self::ReadTicketIdentity => ("ticket.identity.read","tickets:read",None),
            #[cfg(feature = "lab")]
            Self::DisposeInvoice => ("invoice.dispose-unsent", "invoices:write", None),
            Self::Invoice => ("invoice.create", "invoices:write", Some("INVOICE")),
            Self::CreditNote => (
                "credit-note.create",
                "credit-notes:write",
                Some("CREDIT_NOTE"),
            ),
            Self::DebitNote => ("debit-note.create", "debit-notes:write", Some("DEBIT_NOTE")),
            Self::Respond { decision, .. } => (
                "receiver-message.create",
                "receiver-messages:write",
                Some(match decision {
                    Decision::Accept => "RECEIVER_ACCEPT",
                    Decision::Partial => "RECEIVER_PARTIAL",
                    Decision::Reject => "RECEIVER_REJECT",
                }),
            ),
            Self::ReconcileReceiverMessage => (
                "receiver-message.reconcile",
                "receiver-messages:write",
                None,
            ),
            Self::ReadReceiverMessage => ("receiver-message.read", "receiver-messages:read", None),
            Self::ReadInvoiceSubmission => ("invoice.submission.read", "invoices:write", None),
            Self::ReadInvoiceArtifact => ("invoice.artifact.read", "invoices:read", None),
            Self::ReadCreditArtifact => ("credit-note.artifact.read", "credit-notes:read", None),
            Self::ReadDebitArtifact => ("debit-note.artifact.read", "debit-notes:read", None),
            Self::ReadInvoiceIdentity => ("invoice.identity.read", "invoices:read", None),
        }
    }
}

#[derive(Debug)]
pub struct Allowed {
    pub tenant: Uuid,
    pub actor: Uuid,
    pub readiness: Option<Value>,
}

#[derive(Debug)]
pub struct Denied {
    pub status: u16,
    pub code: String,
    pub readiness: Option<Value>,
}

impl Denied {
    pub(crate) fn new(status: u16, code: &str) -> Self {
        Self {
            status,
            code: code.to_owned(),
            readiness: None,
        }
    }
}

impl From<sqlx::Error> for Denied {
    fn from(_: sqlx::Error) -> Self {
        Self::new(503, "SERVICE_UNAVAILABLE")
    }
}

// Before invoking any XML parser, allow only comments and CDATA after
// "<!". Skip their contents and processing instructions as complete spans
// so their text cannot open or hide a declaration in the surrounding XML.
// PostgreSQL still checks the document's well-formedness and receiver path.
pub(crate) fn invoice_xml_allowed(mut xml: &str) -> bool {
    if xml.len() > 1_048_576 || xml.contains('\0') {
        return false;
    }
    while let Some((_, tail)) = xml.split_once('<') {
        let (content, end) = if let Some(comment) = tail.strip_prefix("!--") {
            (comment, "-->")
        } else if let Some(cdata) = tail.strip_prefix("![CDATA[") {
            (cdata, "]]>")
        } else if let Some(instruction) = tail.strip_prefix('?') {
            (instruction, "?>")
        } else if tail.starts_with('!') {
            return false;
        } else {
            xml = tail;
            continue;
        };
        let Some((_, rest)) = content.split_once(end) else {
            return false;
        };
        xml = rest;
    }
    true
}

async fn receiver_matches(
    db: &mut PgConnection,
    target: Target,
    tenant: Uuid,
    xml: &str,
) -> Result<bool, sqlx::Error> {
    // Guard the parser before submitting UTF-8 XML. No DTD, entity declarations
    // or embedded NUL. Signed invoice and Hacienda acceptance verification
    // belong to the fiscal validation layer, independently of this match.
    if !invoice_xml_allowed(xml) {
        return Ok(false);
    }
    sqlx::query_scalar(include_str!("receiver.sql"))
        .bind(xml)
        .bind(target.company)
        .bind(tenant)
        .fetch_one(db)
        .await
}

pub(crate) struct Event {
    id: Uuid,
    delivery: Option<DeliveryIntent>,
    pub(crate) actor: Option<Uuid>,
    pub(crate) tenant: Option<Uuid>,
    settings: Value,
}

#[derive(Clone, Copy)]
pub(crate) enum DeliveryIntent {
    Submit,
    Read,
    Reconcile,
}

impl DeliveryIntent {
    pub(crate) fn action(self, operation: Operation<'_>) -> String {
        let base = match operation {
            Operation::Invoice => "invoice",
            Operation::Ticket => "ticket",
            Operation::CreditNote => "credit-note",
            Operation::DebitNote => "debit-note",
            _ => return operation.policy().0.to_owned(),
        };
        let intent = match self {
            Self::Submit => "submit",
            Self::Read => "read",
            Self::Reconcile => "reconcile",
        };
        format!("{base}.submission.{intent}")
    }
}

/// Audit even denials. Never copy headers, XML, SQL errors, references or
/// unverified identity claims into a security event.
impl Event {
    pub(crate) fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            delivery: None,
            actor: None,
            tenant: None,
            settings: Value::Null,
        }
    }

    // Audit labels never change the scope used by authorize().
    pub(crate) fn delivery(intent: DeliveryIntent) -> Self {
        Self { delivery: Some(intent), ..Self::new() }
    }

    pub(crate) async fn record(
        &self,
        db: &mut PgConnection,
        target: Target,
        operation: Operation<'_>,
        result: &Result<Allowed, Denied>,
    ) -> Result<(), sqlx::Error> {
        self.record_result(db, target, operation, result.as_ref(), None).await
    }

    // Only for an already locked, tenant-checked document. Never persist an
    // unverified resource supplied by the caller on an initial denial.
    pub(crate) async fn record_document_denial(
        &self,
        db: &mut PgConnection,
        target: Target,
        operation: Operation<'_>,
        document: Uuid,
        denial: &Denied,
    ) -> Result<(), sqlx::Error> {
        self.record_result(db, target, operation, Err(denial), Some(document)).await
    }

    async fn record_result(
        &self,
        db: &mut PgConnection,
        target: Target,
        operation: Operation<'_>,
        result: Result<&Allowed, &Denied>,
        document: Option<Uuid>,
    ) -> Result<(), sqlx::Error> {
        let (action, scope, series) = operation.policy();
        let action = self.delivery.map_or_else(|| action.to_owned(), |intent| intent.action(operation));
        let (status, code, info) = match result {
            Ok(ok) => (200, "ALLOWED", &ok.readiness),
            Err(err) => (err.status, err.code.as_str(), &err.readiness),
        };
        let metadata = json!({
            "environment": target.environment.name(), "scope": scope, "sequence": series,
            "result": code, "settings": self.settings,
            "blockers": info.as_ref().map(|i| &i["reasonCodes"]),
            "warnings": info.as_ref().map(|i| &i["warnings"]),
        });
        sqlx::query("INSERT INTO audit_logs
            (id, tenant_id, company_id, api_key_id, actor, action, status_code, event_class, metadata, resource)
            VALUES ($1,$2,$3,$4,$5,$6,$7,'SECURITY',$8,$9)")
            .bind(self.id).bind(self.tenant).bind(target.company).bind(self.actor)
            .bind(self.actor.map_or_else(|| "anonymous".to_string(), |k| format!("api-key:{k}")))
            .bind(format!("fiscal-access.{action}")).bind(i32::from(status)).bind(metadata)
            .bind(document.map(|id| id.to_string()))
            .execute(db).await?;
        Ok(())
    }
}

/// Check application, company and environment. A read still needs the
/// resource lookup constrained to this tenant, company and environment.
/// A successful check never allocates identity or grants permission to send.
pub async fn check(
    pool: &PgPool,
    headers: &HeaderMap,
    target: Target,
    operation: Operation<'_>,
    secrets: &impl SecretProvider,
) -> Result<Allowed, Denied> {
    let key = auth::authenticate(headers, pool).await;
    let mut db = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *db)
        .await?;
    let mut event = Event::new();
    let result = match key {
        Err(failure) => Err(Denied::new(failure.status().as_u16(), failure.code)),
        Ok(key) => match authorize(&mut db, &key, target, operation, &mut event).await {
            Ok(grant) => ready(&mut db, grant, target, operation, secrets, &mut event).await,
            Err(err) => Err(err),
        },
    };
    event.record(&mut db, target, operation, &result).await?;
    db.commit().await?;
    result
}

pub(crate) async fn authorize(
    db: &mut PgConnection,
    key: &auth::Key,
    target: Target,
    operation: Operation<'_>,
    event: &mut Event,
) -> Result<Allowed, Denied> {
    let (_, scope, _) = operation.policy();
    let (tenant, code) = sqlx::query_as::<_, (Uuid, String)>(include_str!("scope.sql"))
        .bind(key.id)
        .bind(&key.hash)
        .bind(target.company)
        .bind(target.environment.name())
        .bind(scope)
        .bind(
            matches!(operation, Operation::ReconcileReceiverMessage)
                .then_some(Operation::ReadReceiverMessage.policy().1),
        )
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| Denied::new(401, "API_KEY_INVALID"))?;
    event.actor = Some(key.id);
    event.tenant = Some(tenant);
    if code != "ALLOWED" {
        return Err(Denied::new(
            if code == "API_KEY_INVALID" { 401 } else { 403 },
            &code,
        ));
    }
    if matches!(operation, Operation::CreditNote | Operation::DebitNote)
        && matches!(target.environment, Environment::Production)
    {
        return Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"));
    }
    Ok(Allowed {
        tenant,
        actor: key.id,
        readiness: None,
    })
}

pub(crate) async fn ready(
    db: &mut PgConnection,
    mut allowed: Allowed,
    target: Target,
    operation: Operation<'_>,
    secrets: &impl SecretProvider,
    event: &mut Event,
) -> Result<Allowed, Denied> {
    let tenant = allowed.tenant;
    if let Operation::Respond { invoice_xml, .. } = operation
        && !receiver_matches(db, target, tenant, invoice_xml).await?
    {
        return Err(Denied::new(422, "RECEIVER_MISMATCH"));
    }
    if let Some(series) = operation.policy().2 {
        let mut table = operation.sequence_table();
        // The 03 preflight also runs on an unmigrated STAG database. Its
        // original enum has no receiver kinds, so MR remains blocked there.
        if matches!(operation, Operation::Respond { .. })
            && !sqlx::query_scalar::<_, bool>(
                "SELECT to_regclass('public.receiver_sequences') IS NOT NULL",
            )
            .fetch_one(&mut *db)
            .await?
        {
            table = "fiscal_sequences";
        }
        let info = readiness::inspect(db, tenant, target, series, table, secrets, event).await?;
        if info["readyToIssue"] != true {
            return Err(Denied {
                status: 422,
                code: "FISCAL_ISSUANCE_BLOCKED".into(),
                readiness: Some(info),
            });
        }
        allowed.readiness = Some(info);
    }
    Ok(allowed)
}

#[cfg(test)]
mod tests {
    use super::invoice_xml_allowed;

    #[test]
    fn allow_literal_markup_in_comments_and_cdata() {
        assert!(invoice_xml_allowed(
            "<?xml version=\"1.0\"?><!--compra--><x><![CDATA[<!DOCTYPE x>]]></x>"
        ));
        assert!(invoice_xml_allowed("<!-- <!ENTITY sample 'a'> --><x/>"));
    }

    #[test]
    fn block_declarations_before_xml_parsing() {
        for xml in [
            "<!DOCTYPE x><x/>",
            "<!--compra--><!DOCTYPE x [<!ENTITY example 'abc'>]><x/>",
            "<!ENTITY example 'abc'>",
            "<?example <!--?><!DOCTYPE x><!-- --><x/>",
            "<x><![CDATA[abc]]><!ENTITY example 'abc'></x>",
            "<!--unclosed",
            "<x><![CDATA[x</x>",
            "<x/>\0",
        ] {
            assert!(!invoice_xml_allowed(xml));
        }
        assert!(invoice_xml_allowed(&"á".repeat(524_288)));
        assert!(!invoice_xml_allowed(&"á".repeat(524_289)));
    }
}
