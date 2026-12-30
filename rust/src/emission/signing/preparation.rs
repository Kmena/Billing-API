//! Eligibility for a local preparation. A ready status never initiates a submission.
use super::*;

const READY: &str = "READY_TO_SUBMIT";
const VALIDATED: &str = "XML_VALIDATED";

fn status(
    kind: Kind,
    environment: Environment,
    lab: bool,
    setting: impl Fn(&str) -> String,
) -> Result<&'static str> {
    let blocked = || Denied::new(403, "FISCAL_ISSUANCE_BLOCKED");
    if !matches!(environment, Environment::Sandbox) {
        return Err(blocked());
    }
    if !matches!(kind, Kind::CreditNote | Kind::DebitNote) {
        return Ok(READY);
    }
    if !lab {
        return Err(blocked());
    }
    let synthetic = setting("NODE_ENV") == "test";
    let credit_enabled =
        kind == Kind::CreditNote && setting("CORRECTIVE_NOTES_STAG_ENABLED") == "true";
    if synthetic {
        return Ok(if credit_enabled { READY } else { VALIDATED });
    }
    if credit_enabled
        && setting("USE_REAL_HACIENDA") == "true"
        && setting("EMAIL_USE_REAL") == "false"
        && setting("HACIENDA_RECEPCION_SANDBOX_BASE_URL")
            == "https://api-sandbox.comprobanteselectronicos.go.cr/recepcion/v1"
        && setting("HACIENDA_RECEPCION_PRODUCTION_BASE_URL") == "https://127.0.0.1:9/"
    {
        return Ok(READY);
    }
    Err(blocked())
}

impl Document {
    pub(in crate::emission) async fn preparation_status(
        self,
        db: &mut PgConnection,
        issuing: bool,
    ) -> Result<&'static str> {
        if issuing {
            self.check_reference_age(db).await?;
        }
        if matches!(self.kind, Kind::CreditNote | Kind::DebitNote)
            && lab_probe!("prepare.status",fetch_one, sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM fiscal_documents
                WHERE id=$1 AND reference_snapshot ? 'adjustment')",
            )
            .bind(self.id)
            .fetch_one(&mut *db)
            .await)?
        {
            adjustment::verify(db, self, issuing).await?;
            return Ok(READY);
        }
        let status = status(
            self.kind,
            self.target.environment,
            cfg!(feature = "lab"),
            |name| std::env::var(name).unwrap_or_default(),
        )?;
        if self.kind == Kind::CreditNote && status == READY {
            // A stored note may predate this implementation. Qualify its
            // accepted source and entire adjustment, also on promotion.
            let source:Option<Value> = lab_probe!("prepare.payload",fetch_optional, sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'totals',s.totals) FROM fiscal_documents d
                JOIN fiscal_documents s ON s.id=d.source_fiscal_document_id AND s.tenant_id=d.tenant_id
                AND s.company_id=d.company_id AND s.environment=d.environment AND s.type='INVOICE'
                AND s.status='ACCEPTED' AND s.disposed_at IS NULL AND s.clave=d.reference_snapshot->>'clave'
                AND s.receiver_snapshot=d.receiver_snapshot AND s.currency=d.currency
                AND s.exchange_rate IS NOT DISTINCT FROM d.exchange_rate AND s.lines=d.lines
                AND s.totals=d.totals WHERE d.id=$1 AND d.type='CREDIT_NOTE' AND d.environment='SANDBOX'
                FOR SHARE OF s").bind(self.id).fetch_optional(&mut *db).await)?;
            let invoice = source.ok_or_else(|| Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"))?;
            if issuing {
                credit_limit::check(db, self.tenant, self.target, &invoice, 0).await?;
            }
        }
        Ok(status)
    }

    pub(super) async fn promote_verified_credit(
        self,
        db: &mut PgConnection,
        status: &str,
    ) -> Result<()> {
        if self.kind == Kind::CreditNote && status == READY {
            sqlx::query("UPDATE fiscal_documents SET status='READY_TO_SUBMIT',updated_at=timezone('UTC',clock_timestamp())
                WHERE id=$1 AND type='CREDIT_NOTE' AND environment='SANDBOX' AND status='XML_VALIDATED'")
                .bind(self.id).execute(db).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrective_note_gate_matches_reference_cases() {
        let config: Value =
            serde_json::from_str(include_str!("../../../tests/evidence/notes.json")).unwrap();
        for row in config["cases"].as_array().unwrap() {
            for (kind, col) in [(Kind::CreditNote, 2), (Kind::DebitNote, 3)] {
                let setting = |key: &str| {
                    row[1]
                        .get(key)
                        .unwrap_or(&config["defaults"][key])
                        .as_str()
                        .unwrap_or_default()
                        .to_owned()
                };
                assert_eq!(
                    status(kind, Environment::Sandbox, true, setting).ok(),
                    row[col].as_str(),
                    "{}",
                    row[0]
                );
                assert_eq!(
                    status(kind, Environment::Sandbox, false, setting)
                        .unwrap_err()
                        .status,
                    403
                );
                assert_eq!(
                    status(kind, Environment::Production, true, setting)
                        .unwrap_err()
                        .status,
                    403
                );
            }
        }
    }
}
