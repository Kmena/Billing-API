//! Unsigned XML for persisted orders. No signature, network submission
//! or state transition is implied by preparation.
mod receiver_message;
mod sales;
pub(super) mod validation;
use super::*;
use access::Decision;
use chrono::{DateTime, TimeDelta};
use payload::{amount, units};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Invoice,
    Ticket,
    CreditNote,
    DebitNote,
    Accept,
    Partial,
    Reject,
}

impl Kind {
    pub(super) fn operation(self, invoice_xml: &str) -> Operation<'_> {
        let decision = match self {
            Self::Invoice => return Operation::Invoice,
            Self::Ticket => return Operation::Ticket,
            Self::CreditNote => return Operation::CreditNote,
            Self::DebitNote => return Operation::DebitNote,
            Self::Accept => Decision::Accept,
            Self::Partial => Decision::Partial,
            Self::Reject => Decision::Reject,
        };
        Operation::Respond {
            decision,
            invoice_xml,
        }
    }
    fn root(self) -> &'static str {
        match self {
            Self::Invoice => "FacturaElectronica",
            Self::Ticket => "TiqueteElectronico",
            Self::CreditNote => "NotaCreditoElectronica",
            Self::DebitNote => "NotaDebitoElectronica",
            _ => "MensajeReceptor",
        }
    }
    fn code(self) -> &'static str {
        match self {
            Self::Invoice => "01",
            Self::Ticket => "04",
            Self::DebitNote => "02",
            Self::CreditNote => "03",
            Self::Accept => "05",
            Self::Partial => "06",
            Self::Reject => "07",
        }
    }
}

pub struct ValidatedXml {
    kind: Kind,
    bytes: String,
}
impl ValidatedXml {
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn as_str(&self) -> &str {
        &self.bytes
    }
}

// Tag names come only from static schema constants. Escape all text once.
struct Xml(String);
impl Xml {
    fn new(kind: Kind) -> Self {
        let root = kind.root();
        let namespace = root[..1].to_ascii_lowercase() + &root[1..];
        Self(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><{root} xmlns="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/{namespace}" xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"#
        ))
    }
    fn open(&mut self, name: &'static str) {
        write!(self.0, "<{name}>").unwrap();
    }
    fn close(&mut self, name: &'static str) {
        write!(self.0, "</{name}>").unwrap();
    }
    fn field(&mut self, name: &'static str, value: &str) {
        self.open(name);
        for ch in value.chars() {
            match ch {
                '&' => self.0.push_str("&amp;"),
                '<' => self.0.push_str("&lt;"),
                '>' => self.0.push_str("&gt;"),
                '\r' => self.0.push_str("&#xD;"),
                _ => self.0.push(ch),
            }
        }
        self.close(name);
    }
    fn optional(&mut self, name: &'static str, value: &Value) {
        if let Some(value) = value.as_str().filter(|s| !s.is_empty()) {
            self.field(name, value);
        }
    }
    fn decimal(&mut self, name: &'static str, value: i128) {
        self.field(name, &amount(value));
    }
}

pub(super) fn local_date(utc: &str) -> Result<String> {
    let date = DateTime::parse_from_rfc3339(utc).map_err(|_| bad("FISCAL_XML_INVALID_DATE"))?;
    let local = date
        .to_utc()
        .checked_sub_signed(TimeDelta::hours(6))
        .ok_or_else(|| bad("FISCAL_XML_INVALID_DATE"))?;
    Ok(local.format("%Y-%m-%dT%H:%M:%S-06:00").to_string())
}

/// Verify credentials, scope, issuing point and certificate against one
/// repeatable snapshot. Release the connection before starting Python.
pub async fn prepare(
    pool: &PgPool,
    headers: &HeaderMap,
    target: Target,
    kind: Kind,
    id: Uuid,
) -> Result<ValidatedXml> {
    let key = auth::authenticate(headers, pool).await;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let mut event = Event::new();
    let op = kind.operation("");
    let mut bytes = String::new();
    let grant = async {
        let key = key.map_err(|e| Denied::new(e.status().as_u16(), e.code))?;
        let allowed = access::authorize(&mut tx, &key, target, op, &mut event).await?;
        let (grant, rendered) = render(&mut tx, allowed, target, kind, id, &mut event).await?;
        bytes = rendered.bytes;
        Ok(grant)
    }
    .await;
    event.record(&mut tx, target, op, &grant).await?;
    tx.commit().await?;
    grant?;
    validation::validate(kind, &bytes).await?;
    Ok(ValidatedXml { kind, bytes })
}

pub(super) struct Supplier {
    pub xml: String,
    pub number: String,
    pub fiscal_type: String,
}

pub(super) struct Rendered {
    pub bytes: String,
    pub supplier: Option<Supplier>,
}

/// Re-render persisted sale snapshots to check the fingerprint that was
/// validated before signing. Never sign or publish a second copy.
pub(super) fn sale(doc: &Value, kind: Kind) -> Result<String> {
    let mut xml = Xml::new(kind);
    sales::append(&mut xml, doc, kind)?;
    xml.close(kind.root());
    Ok(xml.0)
}

pub(super) async fn render(
    tx: &mut PgConnection,
    allowed: Allowed,
    target: Target,
    kind: Kind,
    id: Uuid,
    event: &mut Event,
) -> Result<(Allowed, Rendered)> {
    render_with(tx,allowed,target,kind,id,event,&EnvironmentSecrets).await
}

pub(super) async fn render_with(
    tx:&mut PgConnection, allowed:Allowed, target:Target, kind:Kind, id:Uuid,
    event:&mut Event, secrets:&impl access::SecretProvider,
) -> Result<(Allowed,Rendered)> {
    let mut xml = Xml::new(kind);
    let op = kind.operation("");
    if !matches!(target.environment, Environment::Sandbox)
        || (matches!(kind, Kind::Ticket | Kind::CreditNote | Kind::DebitNote) && !cfg!(feature = "lab") && !delivery::permitted(target.company))
    {
        return Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"));
    }
    let tenant = allowed.tenant;
    let receiver = matches!(op, Operation::Respond { .. });
    let doc: Value = sqlx::query_scalar(if receiver {
        include_str!("message.sql")
    } else {
        include_str!("sale.sql")
    })
    .bind(id)
    .bind(tenant)
    .bind(target.company)
    .bind(target.environment.name())
    .bind(op.policy().2)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    let original = if receiver {
        receiver::decode(&doc["order"], "invoiceXmlBase64")?
    } else {
        String::new()
    };
    sqlx::query("SELECT set_config('billing.point',$1,true)")
        .bind(text(&doc, "issuancePointId")?)
        .execute(&mut *tx)
        .await?;
    let grant = access::ready(
        tx,
        allowed,
        target,
        kind.operation(&original),
        secrets,
        event,
    )
    .await?;
    let supplier = if receiver {
        let (number, fiscal_type) =
            receiver_message::append(&mut xml, tx, &doc, &original, target.company, tenant, kind)
                .await?;
        Some(Supplier {
            xml: original,
            number,
            fiscal_type,
        })
    } else {
        if matches!(kind, Kind::CreditNote | Kind::DebitNote) {
            reference_age::check(
                text(&doc["referenceSnapshot"], "issueDate")?,
                reference_age::now(target)?,
            )?;
        }
        sales::append(&mut xml, &doc, kind)?;
        None
    };
    xml.close(kind.root());
    Ok((
        grant,
        Rendered {
            bytes: xml.0,
            supplier,
        },
    ))
}
