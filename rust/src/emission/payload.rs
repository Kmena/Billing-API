//! v1 has two identities. The request hash preserves command and DTO order.
//! Fiscal evidence instead normalizes decimals and sorts keys recursively.
use super::*;
use chrono::{DateTime, SecondsFormat};
use sha2::{Digest, Sha256};

pub const VERSION: &str = "fiscal-payload-equivalence.v1";
const SCALE: i128 = 100_000;
const MAX: i128 = 999_999_999_999_999_999;
const FIELDS: [&str; 8] = [
    "receiver",
    "currency",
    "exchangeRate",
    "saleCondition",
    "creditTermDays",
    "paymentMethod",
    "issuancePoint",
    "lines",
];
const LINE: [&str; 15] = [
    "lineNumber",
    "cabysCode",
    "description",
    "unitMeasure",
    "transactionType",
    "quantity",
    "unitPrice",
    "discountAmount",
    "discountCode",
    "discountNature",
    "discountOther",
    "taxAmount",
    "taxCode",
    "taxRateCode",
    "taxRate",
];

pub fn digest(json: &Value) -> String {
    format!("{:x}", Sha256::digest(json.to_string()))
}
pub fn only(value: &Value, fields: &[&str]) -> Result<()> {
    require(
        value
            .as_object()
            .is_some_and(|m| m.keys().all(|k| fields.contains(&k.as_str()))),
        "INVALID_FISCAL_FIELDS",
    )
}
fn project(value: &Value, fields: &[&str]) -> Value {
    let mut obj = json!({});
    for name in fields {
        if let Some(v) = value.get(name) {
            obj[*name] = v.clone();
        }
    }
    obj
}
pub fn fields(order: &Value) -> Result<()> {
    only(order, &FIELDS)?;
    if let Some(lines) = order["lines"].as_array() {
        for line in lines {
            only(line, &LINE)?;
        }
    }
    if let Some(point) = order.get("issuancePoint") {
        only(point, &["branchCode", "terminalCode"])?;
    }
    Ok(())
}

pub fn request(scope: &Scope, body: &Value) -> String {
    request_for(scope.tenant, scope.target, scope.kind(), body)
}

pub(super) fn request_for(tenant: Uuid, target: Target, kind: &str, body: &Value) -> String {
    let mut command = json!({"tenantId":tenant.to_string(),"companyId":target.company.to_string(),
        "environment":target.environment.name(),"type":kind});
    if kind == "INVOICE" {
        let mut input = project(body, &FIELDS);
        if let Some(lines) = input["lines"].as_array_mut() {
            for line in lines {
                *line = project(line, &LINE);
            }
        }
        if let Some(point) = input.get_mut("issuancePoint") {
            *point = project(point, &["branchCode", "terminalCode"]);
        }
        command
            .as_object_mut()
            .unwrap()
            .extend(input.as_object().unwrap().clone());
    } else {
        let mut order = body.clone();
        order.sort_all_objects();
        command["order"] = order;
    }
    digest(&command)
}

// In v1 createCorrectiveNoteLab spreads the order (including the lines
// property) before it adds the fields from the original accepted invoice.
// Replacing lines keeps its original position in JSON.stringify.
pub fn credit_request(scope: &Scope, order: &Value, source: &Value) -> String {
    let mut command = json!({
        "tenantId":scope.tenant.to_string(),"companyId":scope.company().to_string(),"environment":scope.env(),
        "type":scope.kind(),"sourceDocumentId":order["sourceDocumentId"],
        "referenceCode":order["referenceCode"],"referenceReason":order["referenceReason"],
        "lines":source["lines"],
        "issuancePoint":{"branchCode":source["branchCode"],"terminalCode":source["terminalCode"]},
        "receiver":source["receiverSnapshot"],"currency":source["currency"]
    });
    for key in [
        "exchangeRate",
        "saleCondition",
        "creditTermDays",
        "paymentMethod",
    ] {
        if !source[key].is_null() {
            command[key] = source[key].clone();
        }
    }
    digest(&command)
}

pub fn units(value: &Value) -> Result<i128> {
    let raw = value.as_str().ok_or_else(|| bad("INVALID_LINE_AMOUNT"))?;
    let (whole, frac) = match raw.split_once('.') {
        Some((whole, frac)) if !frac.is_empty() => (whole, frac),
        Some(_) => return Err(bad("INVALID_LINE_AMOUNT")),
        None => (raw, ""),
    };
    // v1 limits the value, not the width of a zero-padded integer.
    // Preserve the original text in the separate idempotency command.
    let significant = whole.trim_start_matches('0');
    require(
        !whole.is_empty()
            && significant.len() <= 13
            && frac.len() <= 5
            && significant
                .bytes()
                .chain(frac.bytes())
                .all(|b| b.is_ascii_digit()),
        "INVALID_LINE_AMOUNT",
    )?;
    format!("{significant}{frac:0<5}")
        .parse()
        .map_err(|_| bad("INVALID_LINE_AMOUNT"))
}
pub(super) fn amount(value: i128) -> String {
    format!("{}.{:05}", value / SCALE, value % SCALE)
}
fn normalize(value: &mut Value) -> Result<()> {
    if !value.is_null() {
        *value = json!(amount(units(value)?));
    }
    Ok(())
}
fn dates(field: &str, value: &mut Value) -> Result<()> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                dates(k, v)?
            }
        }
        Value::Array(array) => {
            for item in array {
                dates("", item)?
            }
        }
        Value::String(date)
            if (field.as_bytes().last_chunk::<4>().is_some_and(|s| s.eq_ignore_ascii_case(b"date"))
                || field.as_bytes().last_chunk::<2>().is_some_and(|s| s.eq_ignore_ascii_case(b"at")))
                && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() =>
        {
            *date = DateTime::parse_from_rfc3339(date)
                .map_err(|_| bad("FISCAL_PAYLOAD_EVIDENCE_INVALID"))?
                .to_utc()
                .to_rfc3339_opts(SecondsFormat::Millis, true);
        }
        _ => (),
    }
    Ok(())
}

pub fn evidence(body: &Value) -> Result<String> {
    let mut input = project(body, &FIELDS);
    input.as_object_mut().unwrap().remove("issuancePoint");
    for field in [
        "receiver",
        "exchangeRate",
        "creditTermDays",
        "paymentMethod",
    ] {
        if input.get(field).is_none() {
            input[field] = Value::Null;
        }
    }
    dates("receiver", &mut input["receiver"])?;
    normalize(&mut input["exchangeRate"])?;
    text(&input, "currency")?;
    text(&input, "saleCondition")?;
    for line in input["lines"]
        .as_array_mut()
        .ok_or_else(|| bad("FISCAL_PAYLOAD_EVIDENCE_INVALID"))?
    {
        only(line, &LINE)?;
        for name in LINE {
            if name != "transactionType" && line.get(name).is_none() {
                line[name] = Value::Null;
            }
        }
        for name in [
            "cabysCode",
            "description",
            "unitMeasure",
            "quantity",
            "unitPrice",
        ] {
            text(line, name)?;
        }
        require(line["lineNumber"].is_u64(), "INVALID_LINE_NUMBER")?;
        for name in [
            "quantity",
            "unitPrice",
            "discountAmount",
            "taxAmount",
            "taxRate",
        ] {
            normalize(&mut line[name])?;
        }
    }
    let mut canonical = json!({"contractVersion":VERSION,"fiscalPayload":input});
    canonical.sort_all_objects();
    Ok(digest(&canonical))
}

fn discount(line: &Value, gross: i128) -> Result<i128> {
    let discount = line
        .get("discountAmount")
        .map(units)
        .transpose()?
        .unwrap_or(0);
    require(discount <= gross, "INVALID_FISCAL_DISCOUNT_AMOUNT")?;
    if discount == 0 {
        require(
            ["discountCode", "discountNature", "discountOther"]
                .iter()
                .all(|k| line[*k].is_null()),
            "FISCAL_DISCOUNT_METADATA_WITHOUT_AMOUNT",
        )?;
    } else {
        let code = text(line, "discountCode")?;
        require(
            matches!(
                code,
                "01" | "02" | "03" | "04" | "05" | "06" | "07" | "08" | "09" | "99"
            ),
            "INVALID_FISCAL_DISCOUNT_CODE",
        )?;
        require(
            (3..=80).contains(&text(line, "discountNature")?.trim().encode_utf16().count()),
            "INVALID_FISCAL_DISCOUNT_NATURE",
        )?;
        if code == "99" {
            require(
                (5..=100).contains(&text(line, "discountOther")?.trim().encode_utf16().count()),
                "FISCAL_DISCOUNT_OTHER_REQUIRED",
            )?;
        } else {
            require(
                line["discountOther"].is_null(),
                "FISCAL_DISCOUNT_OTHER_NOT_ALLOWED",
            )?;
        }
    }
    Ok(discount)
}

fn tax(line: &Value, base: i128, snapshot: bool) -> Result<i128> {
    require(
        ["taxAmount", "taxCode", "taxRate", "taxRateCode"]
            .iter()
            .all(|name| line[*name].as_str().is_some_and(|v| !v.is_empty())),
        "FISCAL_TAX_METADATA_REQUIRED",
    )?;
    let tax = units(&line["taxAmount"])?;
    let rate = units(&line["taxRate"])?;
    let code = text(line, "taxCode")?;
    let tariff = text(line, "taxRateCode")?;
    require(
        matches!(code, "01" | "07") && digits(tariff, 2) && ("01"..="11").contains(&tariff),
        "INVALID_FISCAL_TAX_METADATA",
    )?;
    if tariff == "10" {
        require(
            code == "01" && tax == 0 && rate == 0,
            "FISCAL_EXEMPT_TAX_INCONSISTENT",
        )?;
    } else if snapshot && code == "01" && tariff == "01" {
        // The reference serializer supports historical zero-rated lines.
        // The v1 creation contract does not permit new orders at this rate.
        require(tax == 0 && rate == 0, "FISCAL_XML_TAX_AMOUNT_RATE_MISMATCH")?;
    } else {
        let expected = (base * rate + 50 * SCALE) / (100 * SCALE);
        if tax == 0 {
            require(
                code == "01" && tariff == "08" && rate == 13 * SCALE,
                "FISCAL_ZERO_TAX_TREATMENT_UNSUPPORTED",
            )?;
            require(expected == 0, "FISCAL_ZERO_TAX_AMOUNT_INCONSISTENT")?;
            // The final STAG classifier rejects a positive base even when
            // its IVA rounded to zero. Never move this line to TotalExento.
            require(base == 0, "FISCAL_XML_UNSUPPORTED_ZERO_TAX_TREATMENT")?;
        }
        if code == "01" {
            require(
                match tariff {
                    "08" => rate == 13 * SCALE,
                    "04" => rate == 4 * SCALE,
                    "01" | "11" => false,
                    _ => true,
                },
                "FISCAL_XML_TAX_AMOUNT_RATE_MISMATCH",
            )?;
        }
        require(
            tax == expected || tax == (expected + 500) / 1000 * 1000,
            "FISCAL_XML_TAX_AMOUNT_RATE_MISMATCH",
        )?;
    }
    Ok(tax)
}

pub fn totals(body: &Value, invoice: bool) -> Result<Value> {
    sale_totals(body,invoice,false)
}
// Structural checks precede lookup. Business rules and selection of the
// current default apply only when there is no committed command.
pub(super) fn ticket_shape(body: &Value) -> Result<()> {
    fields(body)?;
    if let Some(point) = body.get("issuancePoint") {
        point_codes(point)?;
    }
    if !body["receiver"].is_null() {
        let r = &body["receiver"];
        only(r,&["name","identificationType","identificationNumber","email"])?;
        for key in ["name","identificationType","identificationNumber"] {
            text(r,key)?;
        }
        if !r["email"].is_null() { text(r, "email")?; }
    }
    text(body, "currency")?;
    text(body, "saleCondition")?;
    if !body["paymentMethod"].is_null() { text(body, "paymentMethod")?; }
    if !body["exchangeRate"].is_null() { units(&body["exchangeRate"])?; }
    require(body["creditTermDays"].is_null() || body["creditTermDays"].is_u64(), "INVALID_FISCAL_FIELDS")?;
    for line in body["lines"].as_array().filter(|l| !l.is_empty())
        .ok_or_else(|| bad("FISCAL_DOCUMENT_LINES_REQUIRED"))? {
        require(line["lineNumber"].as_u64().is_some_and(|v| v > 0), "INVALID_LINE_NUMBER")?;
        require(digits(text(line,"cabysCode")?,13), "INVALID_CABYS_CODE")?;
        for field in ["description","unitMeasure","taxCode","taxRateCode"] {
            text(line,field)?;
        }
        for field in ["quantity","unitPrice","taxAmount","taxRate"] {
            units(&line[field])?;
        }
        if let Some(amount) = line.get("discountAmount") { units(amount)?; }
        for field in ["discountCode","discountNature","discountOther","transactionType"] {
            if !line[field].is_null() { text(line,field)?; }
        }
    }
    Ok(())
}

pub fn ticket_totals(body: &Value) -> Result<Value> {
    sale_totals(body,false,true)
}
fn sale_totals(body:&Value,invoice:bool,ticket:bool) -> Result<Value> {
    only(body, &FIELDS)?;
    let receiver = &body["receiver"];
    if !ticket || !receiver.is_null() {
    if ticket {
        only(receiver,&["name","identificationType","identificationNumber","email"])?;
    }
    text(receiver, "name")?;
    if invoice {
        text(receiver, "email")?;
    }
    require(
        matches!(
            text(receiver, "identificationType")?
                .trim()
                .to_ascii_uppercase()
                .as_str(),
            "FISICA" | "JURIDICA" | "DIMEX" | "NITE" | "01" | "02" | "03" | "04"
        ),
        "INVALID_RECEIVER_IDENTIFICATION_TYPE",
    )?;
    let id = text(receiver, "identificationNumber")?.trim();
    require(
        id.len() <= 12 && digits(id, id.len()),
        "INVALID_RECEIVER_IDENTIFICATION_NUMBER",
    )?;
    }
    require(
        matches!(text(body, "currency")?, "CRC" | "USD"),
        "INVALID_CURRENCY",
    )?;
    if !body["exchangeRate"].is_null() || body["currency"] == "USD" {
        require(units(&body["exchangeRate"])? > 0, "EXCHANGE_RATE_REQUIRED")?;
    }
    match text(body, "saleCondition")? {
        "02" => {
            require(
                body["creditTermDays"]
                    .as_u64()
                    .is_some_and(|x| (1..=99999).contains(&x)),
                "FISCAL_CREDIT_TERM_REQUIRED",
            )?;
            require(
                body["paymentMethod"].is_null(),
                "CREDIT_PAYMENT_METHOD_NOT_ALLOWED",
            )?;
        }
        "01" | "03" | "04" | "05" | "06" | "07" | "08" | "10" | "12" => {
            require(
                body["creditTermDays"].is_null(),
                "FISCAL_CREDIT_TERM_NOT_ALLOWED",
            )?;
            require(
                matches!(
                    text(body, "paymentMethod")?,
                    "01" | "02" | "03" | "04" | "05" | "06"
                ),
                "INVALID_PAYMENT_METHOD",
            )?;
        }
        _ => return Err(bad("INVALID_SALE_CONDITION")),
    }
    let amounts = calculate(&body["lines"], invoice, false)?;
    Ok(amounts.totals())
}

pub(super) struct Line<'a> {
    pub fields: &'a Value,
    pub gross: i128,
    pub discount: i128,
    pub tax: i128,
}

#[derive(Default)]
pub(super) struct Amounts<'a> {
    pub lines: Vec<Line<'a>>,
    pub gross: i128,
    pub discounts: i128,
    pub taxes: i128,
}
impl Amounts<'_> {
    pub fn total(&self) -> i128 {
        self.gross - self.discounts + self.taxes
    }
    pub fn totals(&self) -> Value {
        json!({"grossAmount":amount(self.gross),"discountAmount":amount(self.discounts),
        "taxAmount":amount(self.taxes),"totalAmount":amount(self.total())})
    }
}

pub(super) fn calculate(lines: &Value, invoice: bool, snapshot: bool) -> Result<Amounts<'_>> {
    let lines = lines
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| bad("FISCAL_DOCUMENT_LINES_REQUIRED"))?;
    let mut sums = Amounts::default();
    for line in lines {
        only(line, &LINE)?;
        text(line, "description")?;
        require(
            line["lineNumber"].as_u64().is_some_and(|n| n > 0),
            "INVALID_LINE_NUMBER",
        )?;
        require(digits(text(line, "cabysCode")?, 13), "INVALID_CABYS_CODE")?;
        require(
            matches!(
                text(line, "unitMeasure")?,
                "Unid" | "Kg" | "G" | "L" | "mL" | "M" | "Sp"
            ),
            "UNSUPPORTED_FISCAL_UNIT_MEASURE",
        )?;
        if line.get("transactionType").is_some() {
            let t = text(line, "transactionType")?;
            require(
                invoice && digits(t, 2) && ("01"..="13").contains(&t),
                "FISCAL_TRANSACTION_TYPE_INVALID",
            )?;
            require(
                !(t == "07" && line["taxRateCode"] != "10"
                    || t == "06" && line["taxRateCode"] == "10"),
                "FISCAL_AFFILIATION_TREATMENT_MISMATCH",
            )?;
        }
        // Both factors are capped at 18 digits. Their product fits i128.
        let value = (units(&line["quantity"])? * units(&line["unitPrice"])? + SCALE / 2) / SCALE;
        sums.gross += value;
        require(sums.gross <= MAX, "INVALID_LINE_AMOUNT")?;
        let reduction = discount(line, value)?;
        sums.discounts += reduction;
        let tax = tax(line, value - reduction, snapshot)?;
        sums.taxes += tax;
        require(sums.total() <= MAX, "INVALID_LINE_AMOUNT")?;
        sums.lines.push(Line {
            fields: line,
            gross: value,
            discount: reduction,
            tax,
        });
    }
    Ok(sums)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_keep_ascii_suffix_semantics_and_first_error_order() {
        let mut receiver = json!({
            "nested":[{"próximaDaTe":"2026-12-24T19:20:01.1234-06:00","AT":"2026-12-24"}],
            "x":"unchanged", "中文":"unchanged", "createdＡＴ":"unchanged",
            "invalidAt":"not a date", "laterDate":"2026-12-23T00:00:00Z"
        });
        let error = dates("receiver", &mut receiver).unwrap_err();
        assert_eq!(error.code, "FISCAL_PAYLOAD_EVIDENCE_INVALID");
        assert_eq!(receiver["nested"][0]["próximaDaTe"], "2026-12-25T01:20:01.123Z");
        assert_eq!(receiver["nested"][0]["AT"], "2026-12-24");
        assert_eq!(receiver["laterDate"], "2026-12-23T00:00:00Z");
    }
    #[test]
    fn ticket_dto_retains_structurally_valid_point_for_identity_comparison() {
        let tenant = Uuid::new_v4();
        let target = Target { company: Uuid::new_v4(), environment: Environment::Sandbox };
        let mut body = json!({"currency":"CRC","saleCondition":"02","creditTermDays":30,
            "lines":[{"lineNumber":1,"cabysCode":"9511000000100","description":"Cuota",
              "unitMeasure":"Sp","quantity":"1","unitPrice":"113","taxAmount":"0",
              "taxCode":"01","taxRateCode":"10","taxRate":"0"}]});
        ticket_shape(&body).unwrap();
        ticket_totals(&body).unwrap();
        let hash = request_for(tenant,target,"TICKET",&body);
        let evidence_hash = evidence(&body).unwrap();
        assert_ne!(hash,request_for(tenant,target,"INVOICE",&body));
        for point in [Value::Null,json!({}),json!({"branchCode":1,"terminalCode":"00006"}),
            json!({"branchCode":"001","terminalCode":"0006"}),
            json!({"branchCode":"001","terminalCode":"00006","default":true})] {
            body["issuancePoint"] = point;
            assert_eq!(ticket_shape(&body).unwrap_err().status,400);
        }
        for terminal in ["00006","00007"] {
            body["issuancePoint"] = json!({"branchCode":"001","terminalCode":terminal});
            ticket_shape(&body).unwrap();
            assert_ne!(hash,request_for(tenant,target,"TICKET",&body));
            assert_eq!(evidence_hash,evidence(&body).unwrap());
        }
        body.as_object_mut().unwrap().remove("issuancePoint");
        assert_eq!(hash,request_for(tenant,target,"TICKET",&body));
        body["lines"][0]["quantity"] = json!(1);
        assert_eq!(ticket_shape(&body).unwrap_err().status,400);
    }

    #[test]
    fn decimal_strings_only() {
        for invalid in [
            json!(0.1),
            json!("1.000001"),
            json!("1e3"),
            json!("+1"),
            json!("1."),
            json!("10000000000000"),
            json!("000010000000000000"),
            json!("00000000000002.500000"),
            json!("000-2.5"),
            json!("0002e5"),
            json!(".5"),
            json!(""),
        ] {
            assert!(units(&invalid).is_err());
        }
        assert_eq!(
            amount(units(&json!("9999999999999.99999")).unwrap()),
            "9999999999999.99999"
        );
        assert_eq!(units(&json!("00000000000002.5")).unwrap(), 250_000);
        assert_eq!(units(&json!("00009999999999999.99999")).unwrap(), MAX);
        assert_eq!(units(&json!("00000000000000.00001")).unwrap(), 1);
        assert_eq!(units(&json!("00000000000000")).unwrap(), 0);
    }
}
