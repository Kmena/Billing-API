use super::*;

async fn invalid(db: &PgPool, client: &App, path: &str, key: &str, order: &Value) {
    let before = fiscal_snapshot(db).await;
    let denied = create(client, path, key, order, 400).await;
    assert_eq!(denied["error"]["code"], "INVALID_ADJUSTMENT_LINE");
    assert_eq!(before, fiscal_snapshot(db).await);
    println!(
        "VC {key} 400 INVALID_ADJUSTMENT_LINE, unchanged fiscal tables and no simulator calls"
    );
}

// Match the bytes received by the simulator to the document's signed file,
// then compare each field in the signed XML in the original order.
async fn received(db: &PgPool, client: &App, path: &str, doc: &Value) {
    let id = doc["id"].as_str().unwrap();
    let (artifact,digest):(Uuid,String)=sqlx::query_as("SELECT a.id,w.signed_digest FROM fiscal_work w
        JOIN fiscal_artifacts a ON a.fiscal_document_id=w.document_id AND a.sha256=w.signed_digest
        JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=w.document_id AND x.signed_xml_sha256=w.signed_digest
        WHERE w.document_id=$1 AND w.result='ACCEPTED' AND w.post_count=1 AND w.query_count=1
        AND x.xsd_validation_status='VALID' AND x.signature_verified_at IS NOT NULL
        AND a.type='SIGNED_XML' AND a.superseded_at IS NULL AND x.signed_xml_storage_key=a.storage_key")
        .bind(id.parse::<Uuid>().unwrap()).fetch_one(db).await.unwrap();
    let route = format!("{path}/{id}/artifacts/{artifact}/download");
    let data = expect(http(client, "GET", &route, "").await, 200);
    let xml = data.as_str().unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(xml)), digest);
    let lines:Value=sqlx::query_scalar(r#"SELECT jsonb_agg(jsonb_build_array(num,cabys,unit,qty,price,gross,tax,total) ORDER BY pos)
        FROM XMLTABLE(XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/notaDebitoElectronica' AS n),
        '/n:NotaDebitoElectronica/n:DetalleServicio/n:LineaDetalle' PASSING XMLPARSE(DOCUMENT $1)
        COLUMNS pos FOR ORDINALITY, num int PATH 'n:NumeroLinea',cabys text PATH 'n:CodigoCABYS',
            unit text PATH 'n:UnidadMedida',qty text PATH 'n:Cantidad',price text PATH 'n:PrecioUnitario',
            gross text PATH 'n:MontoTotal',tax text PATH 'n:ImpuestoNeto',total text PATH 'n:MontoTotalLinea')"#)
        .bind(xml).fetch_one(db).await.unwrap();
    assert_eq!(
        lines,
        json!([
            [
                1,
                "8313100000100",
                "Unid",
                "1.250",
                "64.00000",
                "80.00000",
                "10.40000",
                "90.40000"
            ],
            [
                2,
                "0313100000100",
                "Kg",
                "3.125",
                "16.40000",
                "51.25000",
                "6.66250",
                "57.91250"
            ]
        ])
    );
    println!("VC {id} {digest} signed lines {lines}, one matching POST and ACCEPTED");
}

pub(in crate::delivery) async fn verify(db: &PgPool, base: &str, client: &App, sale: &Value) {
    let mut worker = child(false, true);
    let fe = format!("{base}/invoices");
    let nd = format!("{base}/debit-notes");
    let invoice = create(client, &fe, "rc-fe", sale, 201).await;
    submit(db, client, &fe, &invoice, "ACCEPTED").await;
    assert_eq!(invoice["totals"]["totalAmount"], "1017.00000");
    assert_eq!(invoice["lines"][0]["cabysCode"], "8313100000100");
    let line = json!({"lineNumber":1,"cabysCode":"8313100000100","unitMeasure":"Unid","description":"Ajuste",
        "quantity":"1","unitPrice":"400","taxCode":"01","taxRateCode":"08","taxRate":"13","taxAmount":"52"});
    let mut increase = json!({"sourceDocumentId":invoice["id"],"adjustment":"INCREASE","referenceCode":"02",
        "referenceReason":"Ajuste sintetico","lines":[line]});
    for (key, name, value) in [
        ("qa-nd-cabys", "cabysCode", json!("0313100000100")),
        ("rc-number", "lineNumber", json!(2)),
        ("rc-unit", "unitMeasure", json!("Kg")),
    ] {
        let mut bad = increase.clone();
        bad["lines"][0][name] = value;
        invalid(db, client, &nd, key, &bad).await;
    }
    let mut duplicate = increase.clone();
    duplicate["lines"] = json!([line, line]);
    invalid(db, client, &nd, "rc-duplicate", &duplicate).await;

    // Now the same second code and unit exist, but only on line 2.
    let mut other = line.clone();
    other["lineNumber"] = json!(2);
    other["cabysCode"] = json!("0313100000100");
    other["unitMeasure"] = json!("Kg");
    other["quantity"] = json!("2");
    other["unitPrice"] = json!("100");
    other["taxAmount"] = json!("26");
    let mut multi = sale.clone();
    multi["lines"].as_array_mut().unwrap().push(other.clone());
    let source = create(client, &fe, "rc-multi", &multi, 201).await;
    submit(db, client, &fe, &source, "ACCEPTED").await;
    assert_eq!(source["lines"], multi["lines"]);
    increase["sourceDocumentId"] = source["id"].clone();
    increase["lines"] = json!([line, other]);
    for field in ["cabysCode", "unitMeasure"] {
        let mut mixed = increase.clone();
        mixed["lines"][1][field] = line[field].clone();
        invalid(db, client, &nd, &format!("rc-mixed-{field}"), &mixed).await;
    }
    let mut mixed = increase.clone();
    mixed["lines"] = json!([other]);
    mixed["lines"][0]["lineNumber"] = json!(1);
    invalid(db, client, &nd, "rc-mixed-number", &mixed).await;

    for (idx, quantity, price, tax) in [(0, "1.250", "64", "10.4"), (1, "3.125", "16.4", "6.66250")]
    {
        let fields = &mut increase["lines"][idx];
        fields["quantity"] = json!(quantity);
        fields["unitPrice"] = json!(price);
        fields["taxAmount"] = json!(tax);
    }
    let doc = create(client, &nd, "rc-lines", &increase, 201).await;
    assert_eq!(doc["lines"], increase["lines"]);
    assert_eq!(doc["referenceSnapshot"]["clave"], source["clave"]);
    assert_eq!(doc["referenceSnapshot"]["issueDate"], source["issueDate"]);
    assert_eq!(doc["sourceFiscalDocumentId"], source["id"]);
    assert_eq!(
        doc["totals"],
        json!({"grossAmount":"131.25000","discountAmount":"0.00000",
        "taxAmount":"17.06250","totalAmount":"148.31250"})
    );
    assert_eq!(create(client, &nd, "rc-lines", &increase, 201).await, doc);
    submit(db, client, &nd, &doc, "ACCEPTED").await;
    received(db, client, &nd, &doc).await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='rc-lines'"
        )
        .await,
        4
    );
    worker.kill().await.unwrap();
}
