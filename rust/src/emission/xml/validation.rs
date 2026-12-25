use super::*;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
    time::timeout,
};

const MAX_OUTPUT: u64 = 64 * 1024;
const LIMIT: Duration = Duration::from_secs(10);
const PYTHON: &str = "/usr/bin/python3";
static SLOTS: Semaphore = Semaphore::const_new(2);

fn unavailable() -> Denied {
    Denied::new(503, "FISCAL_XML_VALIDATOR_UNAVAILABLE")
}

pub(in crate::emission) async fn validate(kind: Kind, xml: &str) -> Result<()> {
    run(PYTHON, kind, xml, LIMIT).await
}

pub(in crate::emission) async fn signed(kind: Kind, xml: &str) -> Result<()> {
    invoke(PYTHON, kind, xml, LIMIT, "validate").await
}

async fn run(python: &str, kind: Kind, xml: &str, limit: Duration) -> Result<()> {
    invoke(python, kind, xml, limit, "validate-unsigned").await
}

async fn invoke(python: &str, kind: Kind, xml: &str, limit: Duration, mode: &str) -> Result<()> {
    // No shell, credentials, inherited paths or temporary document files.
    // Bound concurrency, elapsed time and output. Cancellation drops the
    // subprocess with kill_on_drop, including stalled writes to its stdin.
    timeout(limit, async {
        let _permit = SLOTS.acquire().await.map_err(|_| unavailable())?;
        let schema = format!("/opt/billing/xml-schemas/v4.4/{}.xsd", kind.root());
        let mut process = Command::new(python)
            .env_clear()
            .args([
                "-I",
                "/opt/billing/xmlschema-validator.py",
                mode,
                &schema,
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| unavailable())?;
        let mut input = process.stdin.take().ok_or_else(unavailable)?;
        input
            .write_all(xml.as_bytes())
            .await
            .map_err(|_| unavailable())?;
        drop(input);
        let mut output = Vec::new();
        process
            .stdout
            .take()
            .ok_or_else(unavailable)?
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| unavailable())?;
        if output.len() > MAX_OUTPUT as usize {
            return Err(unavailable());
        }
        let status = process.wait().await.map_err(|_| unavailable())?;
        let result: Value = serde_json::from_slice(&output).map_err(|_| unavailable())?;
        if result["engine"]
            != json!({"name":"python-xmlschema","version":"4.3.2","schemaVersion":"XML Schema 1.1"})
        {
            return Err(unavailable());
        }
        match (
            status.code(),
            result["valid"].as_bool(),
            result["errors"][0]["code"].as_str(),
        ) {
            (Some(0), Some(true), None) if result["errors"] == json!([]) => Ok(()),
            (
                Some(1),
                Some(false),
                Some(
                    code @ ("FISCAL_XML_VALIDATION_FAILED"
                    | "FISCAL_XML_PRE_SIGN_AMOUNT_MISMATCH"
                    | "FISCAL_XML_UNSIGNED_PAYLOAD_CONTAINS_SIGNATURE"
                    | "FISCAL_XML_PRE_SIGN_SIGNATURE_EXPECTATION_FAILED"),
                ),
            ) => Err(Denied::new(422, code)),
            _ => Err(unavailable()),
        }
    })
    .await
    .map_err(|_| Denied::new(503, "FISCAL_XML_VALIDATOR_TIMEOUT"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run the installed Python CLI separately from the Rust consumer so
    // regressions in either the protocol or the status mapping are visible.
    #[cfg(feature = "lab")]
    async fn cli(kind: Kind, xml: &str, command: &str, by_file: bool, expected: Option<&str>) {
        let schema = format!("/opt/billing/xml-schemas/v4.4/{}.xsd", kind.root());
        let mut process = Command::new(PYTHON);
        process
            .env_clear()
            .args([
                "-I",
                "/opt/billing/xmlschema-validator.py",
                command,
                &schema,
            ])
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let output = if by_file {
            let file = std::env::temp_dir().join(format!("qx-{}.xml", Uuid::new_v4()));
            std::fs::write(&file, xml).unwrap();
            let result = timeout(LIMIT, process.arg(&file).output()).await;
            std::fs::remove_file(file).unwrap();
            result.unwrap().unwrap()
        } else {
            let mut child = process.arg("-").stdin(Stdio::piped()).spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(xml.as_bytes())
                .await
                .unwrap();
            timeout(LIMIT, child.wait_with_output())
                .await
                .unwrap()
                .unwrap()
        };
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(i32::from(expected.is_some())));
        assert_eq!(result["valid"], expected.is_none());
        if let Some(code) = expected {
            assert_eq!(result["errors"][0]["code"], code);
        } else {
            assert_eq!(result["errors"], json!([]));
        }
    }

    #[cfg(feature = "lab")]
    async fn structural_case(kind: Kind, label: &str, xml: &str, valid: bool) {
        let expected = (!valid).then_some("FISCAL_XML_VALIDATION_FAILED");
        cli(kind, xml, "validate-unsigned", false, expected).await;
        if kind == Kind::Accept {
            cli(kind, xml, "validate-unsigned", true, expected).await;
        }
        let result = validate(kind, xml).await;
        let status = if let Some(code) = expected {
            let failure = result.unwrap_err();
            assert_eq!((failure.status, failure.code.as_str()), (422, code));
            "Python 1 false, Rust 422 FISCAL_XML_VALIDATION_FAILED"
        } else {
            result.unwrap();
            "Python 0 true, Rust OK"
        };
        println!("VA {kind:?} {label}: {status}");
    }

    #[cfg(feature = "lab")]
    async fn control_and_extra(kind: Kind, xml: &str) {
        structural_case(kind, "control", xml, true).await;
        let closing = format!("</{}>", kind.root());
        let prefix = xml.strip_suffix(&closing).unwrap();
        structural_case(kind, "extra", &format!("{prefix}<Otro/>{closing}"), false).await;
    }

    #[cfg(feature = "lab")]
    #[tokio::test]
    async fn real_xsd_never_ignores_structure_or_signature() {
        let valid = r#"<MensajeReceptor xmlns="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeReceptor" xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><Clave>50601012600310100000200100001010000000001100000001</Clave><NumeroCedulaEmisor>3101000002</NumeroCedulaEmisor><FechaEmisionDoc>2026-01-02T00:01:00-06:00</FechaEmisionDoc><Mensaje>1</Mensaje><TotalFactura>113.00000</TotalFactura><NumeroCedulaReceptor>3101000001</NumeroCedulaReceptor><NumeroConsecutivoReceptor>00100001050000000001</NumeroConsecutivoReceptor></MensajeReceptor>"#;
        for (kind, decision) in [(Kind::Accept, 1), (Kind::Partial, 2), (Kind::Reject, 3)] {
            let mut xml = valid.replace(
                "00100001050000000001",
                &format!("00100001{}0000000001", kind.code()),
            );
            if decision != 1 {
                xml=xml.replace("<Mensaje>1</Mensaje>",&format!("<Mensaje>{decision}</Mensaje><DetalleMensaje>Entrega incompleta</DetalleMensaje>"));
            }
            control_and_extra(kind, &xml).await;
        }
        // Ordinary strict validation must still require the final signature.
        for by_file in [true, false] {
            cli(
                Kind::Accept,
                valid,
                "validate",
                by_file,
                Some("FISCAL_XML_VALIDATION_FAILED"),
            )
            .await;
        }
        for (label, xml) in [
            (
                "duplicate-conflicting",
                valid.replace(
                    "</MensajeReceptor>",
                    "<Mensaje>3</Mensaje></MensajeReceptor>",
                ),
            ),
            (
                "duplicate-identical",
                valid.replace(
                    "</MensajeReceptor>",
                    "<Mensaje>1</Mensaje></MensajeReceptor>",
                ),
            ),
            (
                "order",
                valid.replace(
                    "<Mensaje>1</Mensaje><TotalFactura>113.00000</TotalFactura>",
                    "<TotalFactura>113.00000</TotalFactura><Mensaje>1</Mensaje>",
                ),
            ),
            (
                "missing",
                valid.replace(
                    "<NumeroConsecutivoReceptor>00100001050000000001</NumeroConsecutivoReceptor>",
                    "",
                ),
            ),
            ("precision", valid.replace(">113.00000<", ">113.000001<")),
            (
                "character",
                valid.replace(">113.00000<", ">113.00000\u{1}<"),
            ),
        ] {
            structural_case(Kind::Accept, label, &xml, false).await;
        }
        for (kind, xml, expected) in [
            (
                Kind::Invoice,
                valid.to_string(),
                "FISCAL_XML_VALIDATION_FAILED",
            ),
            (
                Kind::Accept,
                valid.replace("<Mensaje>1", "<Mensaje>4"),
                "FISCAL_XML_VALIDATION_FAILED",
            ),
            (
                Kind::Accept,
                valid.replace("</MensajeReceptor>", "<ds:Signature/></MensajeReceptor>"),
                "FISCAL_XML_UNSIGNED_PAYLOAD_CONTAINS_SIGNATURE",
            ),
        ] {
            let error = validate(kind, &xml).await.unwrap_err();
            assert_eq!((error.status, error.code.as_str()), (422, expected));
        }
    }

    #[cfg(feature = "lab")]
    async fn receiver_optionals(doc: &Value) {
        let mut sample = doc.clone();
        sample["lines"][0]["taxRateCode"] = json!("10");
        for (field, value, node) in [
            (
                "barrio",
                json!(12),
                "<Distrito>02</Distrito><Barrio>12</Barrio><OtrasSenas>",
            ),
            (
                "barrio",
                json!("12"),
                "<Distrito>02</Distrito><Barrio>12</Barrio><OtrasSenas>",
            ),
            (
                "tradeName",
                json!(1),
                "</Identificacion><NombreComercial>1</NombreComercial><CorreoElectronico>",
            ),
            (
                "tradeName",
                json!("1"),
                "</Identificacion><NombreComercial>1</NombreComercial><CorreoElectronico>",
            ),
        ] {
            let mut variant = sample.clone();
            let receiver = &mut variant["receiverSnapshot"];
            if field == "barrio" {
                receiver["provincia"] = json!(1);
                receiver["canton"] = json!("01");
                receiver["distrito"] = json!("02");
                receiver["otrasSenas"] = json!("Entrada de prueba");
            }
            receiver[field] = value;
            let mut prepared = Xml::new(Kind::Invoice);
            sales::append(&mut prepared, &variant, Kind::Invoice).unwrap();
            prepared.close(Kind::Invoice.root());
            assert!(
                prepared
                    .0
                    .split("<Receptor>")
                    .nth(1)
                    .unwrap()
                    .contains(node)
            );
            structural_case(Kind::Invoice, field, &prepared.0, false).await;
        }
        sample["receiverSnapshot"]["provincia"] = json!(1);
        sample["receiverSnapshot"]["canton"] = json!("01");
        sample["receiverSnapshot"]["distrito"] = json!("02");
        sample["receiverSnapshot"]["otrasSenas"] = json!("Entrada de prueba");
        for (field, value) in [
            ("email", json!(123)),
            ("email", Value::Null),
            ("tradeName", json!({"malformed":"value"})),
            ("barrio", json!(["ignored"])),
        ] {
            let mut variant = sample.clone();
            variant["receiverSnapshot"][field] = value;
            let error =
                sales::append(&mut Xml::new(Kind::Invoice), &variant, Kind::Invoice).unwrap_err();
            assert_eq!(error.code, "INVALID_FISCAL_FIELDS");
        }
    }

    #[cfg(feature = "lab")]
    #[tokio::test]
    async fn real_xsd_and_python_reconcile_frozen_amounts() {
        let mut doc = json!({
            "clave":"50601012600310100000200100001010000000001100000001",
            "consecutive":"00100001010000000001","issueDate":"2026-01-02T05:00:00Z",
            "issuerSnapshot":{"legalName":"Emisor & Cía","identificationNumber":"3101000002",
                "identificationType":"JURIDICA","provincia":"1","canton":"01","distrito":"02",
                "otrasSenas":"Dirección de prueba","email":"emisor@example.invalid","codigoActividad":"9609.0"},
            "receiverSnapshot":{"name":"Receptor de prueba","identificationNumber":"3101000001","identificationType":"02","email":"compra@example.invalid"},
            "currency":"CRC","saleCondition":"01","paymentMethod":"01",
            "lines":[{"lineNumber":1,"cabysCode":"0313100000100","description":"Venta a cero por ciento",
                "quantity":"1","unitPrice":"125","unitMeasure":"Unid","taxCode":"01","taxRateCode":"01","taxRate":"0","taxAmount":"0"}],
            "totals":{"grossAmount":"125.00000","discountAmount":"0.00000","taxAmount":"0.00000","totalAmount":"125.00000"}
        });
        let mut xml = Xml::new(Kind::Invoice);
        sales::append(&mut xml, &doc, Kind::Invoice).unwrap();
        xml.close(Kind::Invoice.root());
        assert!(xml.0.contains("<FechaEmision>2026-01-01T23:00:00-06:00"));
        assert!(xml.0.contains("<TotalMercanciasGravadas>125.00000"));
        assert!(!xml.0.contains("TotalExento"));
        control_and_extra(Kind::Invoice, &xml.0).await;
        receiver_optionals(&doc).await;
        for fields in [
            json!({"legalName":"Sociedad de Prueba"}),
            json!({"economicActivity":123456}),
            json!({"provincia":1,"canton":"01","distrito":"02","otrasSenas":"Entrada de prueba"}),
        ] {
            let mut variant = doc.clone();
            variant["receiverSnapshot"]
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let mut prepared = Xml::new(Kind::Invoice);
            sales::append(&mut prepared, &variant, Kind::Invoice).unwrap();
            prepared.close(Kind::Invoice.root());
            control_and_extra(Kind::Invoice, &prepared.0).await;
        }
        structural_case(
            Kind::Invoice,
            "description",
            &xml.0.replace("Venta a cero por ciento", &"x".repeat(201)),
            false,
        )
        .await;
        for kind in [Kind::CreditNote, Kind::DebitNote] {
            let mut note = doc.clone();
            let number = format!("00100001{}0000000001", kind.code());
            note["clave"] = json!(format!("506010126003101000002{number}100000001"));
            note["consecutive"] = json!(number);
            note["referenceSnapshot"] = json!({"documentTypeCode":"01","clave":doc["clave"],
                "issueDate":doc["issueDate"],"code":"01","reason":"Corrección de laboratorio"});
            let mut xml = Xml::new(kind);
            sales::append(&mut xml, &note, kind).unwrap();
            xml.close(kind.root());
            control_and_extra(kind, &xml.0).await;
            note["receiverSnapshot"]["email"] = json!(123);
            let error = sales::append(&mut Xml::new(kind), &note, kind).unwrap_err();
            assert_eq!(error.code, "INVALID_FISCAL_FIELDS");
        }
        for tag in ["SubTotal", "TotalComprobante"] {
            let altered = xml
                .0
                .replace(&format!("<{tag}>125."), &format!("<{tag}>126."));
            let error = validate(Kind::Invoice, &altered).await.unwrap_err();
            assert_eq!(error.code, "FISCAL_XML_PRE_SIGN_AMOUNT_MISMATCH");
        }
        doc["lines"][0]["quantity"] = json!("1.00001");
        let amounts = payload::calculate(&doc["lines"], true, true).unwrap();
        doc["totals"] = amounts.totals();
        assert_eq!(
            sales::append(&mut Xml::new(Kind::Invoice), &doc, Kind::Invoice)
                .unwrap_err()
                .code,
            "FISCAL_XML_QUANTITY_PRECISION"
        );
    }

    #[tokio::test]
    async fn unavailable_and_timeout_are_technical() {
        let failure = run("/nonexistent/validator", Kind::Invoice, "<x/>", LIMIT)
            .await
            .unwrap_err();
        assert_eq!(
            (failure.status, failure.code.as_str()),
            (503, "FISCAL_XML_VALIDATOR_UNAVAILABLE")
        );
        let failure = run(PYTHON, Kind::Invoice, "<x/>", Duration::from_millis(1))
            .await
            .unwrap_err();
        assert_eq!(
            (failure.status, failure.code.as_str()),
            (503, "FISCAL_XML_VALIDATOR_TIMEOUT")
        );
    }
}
