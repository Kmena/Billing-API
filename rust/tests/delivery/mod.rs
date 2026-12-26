mod adjustments;
mod adoption;
mod age;
mod concurrency;
mod permissions;
mod recovery;
mod resume;
mod transition;
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use billing_read::{
    access::{Environment, Target},
    emission::signing::activate,
};
use sqlx::Row;
use std::{
    env,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::sleep,
};

async fn control(db: &PgPool, action: Value) {
    let mut listener = sqlx::postgres::PgListener::connect_with(db).await.unwrap();
    listener.listen("qx_result").await.unwrap();
    sqlx::query("SELECT pg_notify('qx_action',$1)")
        .bind(action.to_string())
        .execute(db)
        .await
        .unwrap();
    let timeout = if action["action"] == "nest" { 120 } else { 45 };
    let msg = tokio::time::timeout(Duration::from_secs(timeout), listener.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.payload(), "ok");
}
fn child(api: bool, single: bool) -> Child {
    command(api, single).spawn().unwrap()
}
fn command(api: bool, single: bool) -> Command {
    let mut process = Command::new(if api {
        env!("CARGO_BIN_EXE_billing-read")
    } else {
        env!("CARGO_BIN_EXE_billing-worker")
    });
    process
        .env("BILLING_PROCESS", if api { "api" } else { "worker" })
        .env(
            "SPEC10_SINGLE_STAG_POST",
            if single { "true" } else { "false" },
        )
        .env("DATABASE_URL", env::var("QX_TEST_DB").unwrap())
        .kill_on_drop(true);
    process
}
async fn until(db: &PgPool, predicate: &str) {
    let started = std::time::Instant::now();
    for _ in 0..250 {
        let ok: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT FROM fiscal_work WHERE {predicate})"
        ))
        .fetch_one(db)
        .await
        .unwrap();
        if ok {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    eprintln!(
        "timeout after {:?}, predicate {predicate}",
        started.elapsed()
    );
    let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object(
        'job',w.id,'document',w.document_id,'kind',w.kind,'status',w.status,'phase',w.phase,
        'result',w.result,'code',w.last_code,'due',w.run_at,'lease',w.lease_until,'now',clock_timestamp(),
        'attempts',(SELECT jsonb_agg(jsonb_build_array(a.phase,a.phase_attempt,a.result,a.http_status,
            a.started_at,a.finished_at) ORDER BY a.lease_version) FROM fiscal_attempts a WHERE a.job_id=w.id))
        FROM fiscal_work w ORDER BY w.created_at DESC").fetch_all(db).await.unwrap();
    for row in rows {
        eprintln!("queue {row}");
    }
    panic!("timeout {predicate}");
}
async fn http(app: &App, method: &str, route: &str, body: &str) -> (u16, Value) {
    keyed(
        app,
        method,
        route,
        body,
        "77777777-0000-4000-a000-000000000001",
    )
    .await
}
async fn keyed(app: &App, method: &str, route: &str, body: &str, key: &str) -> (u16, Value) {
    let mut socket = TcpStream::connect("127.0.0.1:8080").await.unwrap();
    let api = app.headers.get("x-api-key").map_or(String::new(), |v| {
        format!("X-API-Key: {}\r\n", v.to_str().unwrap())
    });
    let reason = app
        .headers
        .get("x-review-reason")
        .map_or(String::new(), |v| {
            format!("X-Review-Reason: {}\r\n", v.to_str().unwrap())
        });
    let correlation = Uuid::new_v4();
    let request = format!(
        "{method} {route} HTTP/1.1\r\nHost: localhost\r\n{api}{reason}X-Correlation-Id: {correlation}\r\nIdempotency-Key: {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(request.as_bytes()).await;
    let mut r = String::new();
    let _ = socket.read_to_string(&mut r).await;
    let (h, data) = r.split_once("\r\n\r\n").unwrap();
    let code = h.split_whitespace().nth(1).unwrap().parse().unwrap();
    if code < 400 && route.starts_with("/api/v1/") {
        assert!(h.contains(&correlation.to_string()))
    }
    (
        code,
        serde_json::from_str(data).unwrap_or_else(|_| json!(data)),
    )
}

// Transparent fault injector. Count backend connections and withhold one
// real committed response until Nginx's read timeout, without replaying it.
async fn relay(lose: Arc<AtomicBool>, calls: Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:3001").await.unwrap();
    while let Ok((mut peer, _)) = listener.accept().await {
        calls.fetch_add(1, SeqCst);
        let drop_reply = lose.swap(false, SeqCst);
        tokio::spawn(async move {
            let Ok(mut backend) = TcpStream::connect("127.0.0.1:3000").await else {
                return;
            };
            if drop_reply {
                let (mut req, _) = peer.split();
                let (mut response, mut out) = backend.split();
                let copy = tokio::io::copy(&mut req, &mut out);
                tokio::pin!(copy);
                let mut buf = [0u8; 32];
                tokio::select! { _=&mut copy=>return, _=response.read_exact(&mut buf)=>{} }
                assert!(buf.starts_with(b"HTTP/1.1 202"));
                sleep(Duration::from_secs(6)).await;
            } else {
                let _ = tokio::io::copy_bidirectional(&mut peer, &mut backend).await;
            }
        });
    }
}

async fn simulator(db: PgPool, calls: Arc<AtomicUsize>) {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode, Uri},
        response::IntoResponse,
    };
    let listener = TcpListener::bind("127.0.0.1:9751").await.unwrap();
    let route=Router::new().fallback(move |headers:HeaderMap,uri:Uri,body:String|{
        let db=db.clone();
        let calls=calls.clone();
        async move{
            let id:Uuid=headers["x-job-id"].to_str().unwrap().parse().unwrap();
            let lease:i64=headers["x-lease"].to_str().unwrap().parse().unwrap();
            let row=sqlx::query("SELECT w.*,a.phase_attempt,coalesce(d.idempotency_key,CASE WHEN w.kind='RECEIVER_ACCEPT' THEN 've-mr' ELSE 'mr' END) AS scenario
                FROM fiscal_work w JOIN fiscal_attempts a ON a.job_id=w.id AND a.owner_id=w.owner_id AND w.phase=a.phase
                LEFT JOIN fiscal_documents d ON d.id=w.document_id
                WHERE w.id=$1 AND w.lease_version=$2 AND a.lease_version=$2 AND a.finished_at IS NULL AND w.lease_until>clock_timestamp()")
                .bind(id).bind(lease).fetch_one(&db).await.unwrap();
            let phase:&str=row.get("phase");
            let n:i32=row.get("phase_attempt");
            let scenario:&str=match row.get("scenario"){
                "mr"|"ve-mr" if env::var("QX_TRANSITION").is_ok()=>"transition-mr",
                "va-uncertain-hold"|"vf-reserve"=>"va-uncertain",
                scenario=>scenario,
            };
            let key:&str=row.get("clave");
            let seq:&str=row.get("sequence");
            let mr=matches!(scenario,"mr"|"ve-mr"|"transition-mr");
            assert_eq!(headers["x-correlation-id"],row.get::<Uuid,_>("correlation_id").to_string());
            let count=sqlx::query("INSERT INTO qx_calls(job,lease,phase,scenario) VALUES($1,$2,$3,$4)").bind(id).bind(lease).bind(phase).bind(scenario).execute(&db).await.unwrap();
            assert_eq!(count.rows_affected(),1);
            calls.fetch_add(1,SeqCst);
            let status=|code|StatusCode::from_u16(code).unwrap().into_response();
            let path=uri.path();
            if phase=="TOKEN"{
                assert_eq!(path,"/token");
                if scenario.starts_with("vb-") {
                    sleep(Duration::from_millis(300)).await;
                }
                let credentials:Value=serde_json::from_str(&body).unwrap();
                assert!(credentials["username"].is_string() && credentials["password"].is_string());
                if scenario=="ve-persist" && n==3 {
                    return (StatusCode::SERVICE_UNAVAILABLE,[("retry-after","12")]).into_response()
                }
                if scenario=="ve-persist" || (scenario=="ve-token" && n==1) {return status(503)}
                return Json(json!({"access_token":"synthetic-worker-token"})).into_response()
            }
            assert!(headers["authorization"]=="Bearer synthetic-worker-token");
            match phase{
                "VALIDATE"=>{
                    assert_eq!(path,"/validate");
                    let answer=Json(json!({"valid":true}));
                    if scenario=="ve-validate" && n==1 {return status(503)}
                    if scenario=="ve-future" {return ([("retry-after","10")],answer).into_response()}
                    if scenario.starts_with("vc-") {
                        return ([("retry-after","1")],answer).into_response()
                    }
                    answer.into_response()
                },
                "POST"=>{
                    assert_eq!(path,"/recepcion");
                    let payload:Value=serde_json::from_str(&body).unwrap();
                    assert!(payload["clave"]==key);
                    let xml=String::from_utf8(STANDARD.decode(payload["comprobanteXml"].as_str().unwrap()).unwrap()).unwrap();
                    assert!(xml.contains("SignatureValue")&&xml.contains(key)&&xml.contains(seq));
                    if scenario=="rc-lines" {
                        use sha2::{Digest,Sha256};
                        assert_eq!(format!("{:x}",Sha256::digest(&xml)), row.get::<&str,_>("signed_digest"));
                    }
                    assert!(payload["fecha"].as_str().is_some_and(|s|s.ends_with('Z')));
                    let reverse=env::var("QX_TRANSITION").is_ok() && row.get::<Uuid,_>("company_id").to_string()==B;
                    let (seller,buyer)=if mr != reverse {("3101000002","3101000001")}else{("3101000001","3101000002")};
                    assert!(payload["emisor"]["tipoIdentificacion"]=="02"&&payload["emisor"]["numeroIdentificacion"]==seller);
                    assert!(payload["receptor"]["tipoIdentificacion"]=="02"&&payload["receptor"]["numeroIdentificacion"]==buyer);
                    if mr{assert!(payload["consecutivoReceptor"]==seq)}
                    match scenario{
                        "lost"=>{sleep(Duration::from_secs(8)).await;status(201)},
                        "mr"|"ve-mr"=>status(503),
                        "va-uncertain"|"rd-review-nc"|"rd-review-nd"=>status(503),
                        "renew" if n==1=>status(401),
                        "review" | "vb-401" | "vb-process"=>status(401),
                        _=>(StatusCode::CREATED,[("location",format!("/recepcion/{key}"))]).into_response()
                    }
                }
                "QUERY"=>{
                    let expected=if mr{format!("/recepcion/{key}-{seq}")}else{format!("/recepcion/{key}")};
                    assert!(path==expected);
                    match (scenario,n){
                        ("ve-mr",1..=2)=>return status(404),
                        ("va-uncertain"|"rd-review-nc"|"rd-review-nd",1..=3)=>return status(404),
                        ("vd-throttle",1)=>return (StatusCode::TOO_MANY_REQUESTS,[("retry-after","10")]).into_response(),
                        ("lost",1)=>return (StatusCode::TOO_MANY_REQUESTS,[("retry-after","3")]).into_response(),
                        ("lost",2) | ("vc-reserved" | "vc-partial",_)=>return status(404),
                        ("review",1..=3) | ("vb-history",3)=>return status(404),
                        ("legacy",1)=>{
                            // Expire this worker's reservation before it hands back
                            // an otherwise valid ACCEPTED response.
                            sqlx::query("UPDATE fiscal_jobs SET lease_until=clock_timestamp()-interval '1 second' WHERE id=$1 AND lease_version=$2")
                                .bind(id).bind(lease).execute(&db).await.unwrap();
                            sleep(Duration::from_millis(550)).await;
                        }
                        ("legacy",2)=>return Json(json!({"clave":key,"ind-estado":"procesando"})).into_response(),
                        _=>{}
                    }
                    let reject=scenario=="legacy" && n>1 || matches!(scenario,"nd-reject"|"va-debit-reject"|"va-uncertain");
                    let xml=format!(r#"<MensajeHacienda xmlns="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda"><Clave>{key}</Clave><Mensaje>{}</Mensaje>{}</MensajeHacienda>"#,if reject{3}else{1},if mr{format!("<NumeroConsecutivoReceptor>{seq}</NumeroConsecutivoReceptor>")}else{String::new()});
                    let mut response=json!({"clave":key,"ind-estado":if reject{"rechazado"}else{"aceptado"},"respuesta-xml":STANDARD.encode(xml)});
                    if scenario=="transition-mr" {
                        response["companyId"]=json!(row.get::<Uuid,_>("company_id").to_string());
                        response["consecutivoReceptor"]=json!(seq);
                    } else if mr && n!=1 {response["companyId"]=json!(A);response["consecutivoReceptor"]=json!(seq)}
                    Json(response).into_response()
                }
                _=>panic!("unexpected phase")
            }
        }
    });
    axum::serve(listener, route).await.unwrap()
}

async fn prepare(db: &PgPool, app: &App, sale: &Value, key: &str) -> String {
    let doc = expect(request(db, app, "invoices", key, sale).await, 201);
    let id = doc["id"].as_str().unwrap();
    let path = format!("/api/v1/fiscal-documents/{id}/prepare-xml");
    expect(request(db, app, &path, "", &json!({})).await, 201);
    id.to_owned()
}
pub async fn check(db: &PgPool, app: &App, wrong: &App, sale: &Value) {
    let target = Target {
        company: A.parse().unwrap(),
        environment: Environment::Sandbox,
    };
    activate(
        db,
        TENANT.parse().unwrap(),
        target,
        &env::var("QX_FIRST").unwrap(),
    )
    .await
    .unwrap();
    exec(db,"CREATE TABLE qx_calls(job uuid,lease bigint,phase text,scenario text,received timestamptz DEFAULT clock_timestamp(),PRIMARY KEY(job,lease))").await;
    let lose = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    tokio::spawn(relay(lose.clone(), traffic.clone()));
    tokio::spawn(simulator(db.clone(), calls.clone()));
    if env::var("QX_TRANSITION").as_deref() == Ok("true") {
        transition::run(db, app, wrong, sale, &calls).await;
        return;
    }
    let mut api = child(true, true);
    control(db, json!({"action":"start"})).await;
    control(db, json!({"action":"reload"})).await;
    let base = format!("/api/v1/companies/{A}/fiscal-documents/SANDBOX");
    if env::var("BILLING_SIMULATED_ADJUSTMENTS").as_deref() == Ok("true") {
        adjustments::verify(db, &base, app, wrong, sale).await;
        adjustments::accumulated::verify(db, &base, app, wrong, sale, &mut api).await;
        adjustments::reference::verify(db, &base, app, sale).await;
        adjustments::debit_lines::verify(db, &base, app, sale).await;
        adjustments::anniversary::verify(db, &base, app, sale, &mut api).await;
        api.kill().await.unwrap();
        return;
    }
    let lost = prepare(db, app, sale, "lost").await;
    let route = format!("{base}/invoices/{lost}");
    let submit = format!("{route}/submit");
    let nobody = App {
        id: app.id,
        headers: axum::http::HeaderMap::new(),
    };
    assert_eq!(http(&nobody, "POST", &submit, "{}").await.0, 401);
    assert_eq!(http(wrong, "POST", &submit, "{}").await.0, 403);
    assert_eq!(http(app, "GET", "/api/v2/lab", "").await.0, 404);
    assert_eq!(http(app, "PUT", &submit, "").await.0, 405);
    assert_eq!(
        http(app, "POST", &submit, &"x".repeat(3 * 1024 * 1024 + 1))
            .await
            .0,
        413
    );
    expect(
        http(
            app,
            "POST",
            &submit,
            &format!("{{}}{}", " ".repeat(3 * 1024 * 1024 - 2)),
        )
        .await,
        202,
    );
    let first = expect(
        http(app, "GET", &format!("{route}/submission"), "").await,
        200,
    );
    assert_eq!(first["status"], "QUEUED");
    let review = prepare(db, app, sale, "review").await;
    let review_route = format!("{base}/invoices/{review}");
    let post = format!("{review_route}/submit");
    exec(
        db,
        "ALTER TABLE fiscal_jobs ADD CONSTRAINT test_rollback CHECK(phase<>'TOKEN') NOT VALID",
    )
    .await;
    assert_eq!(http(app, "POST", &post, "{}").await.0, 503);
    assert_eq!(count(db, "SELECT count(*) FROM fiscal_jobs").await, 1);
    exec(db, "ALTER TABLE fiscal_jobs DROP CONSTRAINT test_rollback").await;
    let sent = traffic.load(SeqCst);
    lose.store(true, SeqCst);
    assert_eq!(http(app, "POST", &post, "{}").await.0, 504);
    assert_eq!(traffic.load(SeqCst), sent + 1);
    assert_eq!(count(db, "SELECT count(*) FROM fiscal_jobs").await, 2);
    api.kill().await.unwrap();
    api = child(true, true);
    sleep(Duration::from_millis(200)).await;
    let (a, b) = tokio::join!(
        http(app, "POST", &post, "{}"),
        http(app, "POST", &post, "{}")
    );
    assert_eq!(
        expect(a, 202)["submissionId"],
        expect(b, 202)["submissionId"]
    );
    assert_eq!(count(db, "SELECT count(*) FROM fiscal_jobs").await, 2);
    assert_eq!(calls.load(SeqCst), 0);
    println!(
        "07-F body limits, route guards, rollback, 504 after commit, API restart, repeat and parallel submit passed"
    );
    // Hold the second order out of the crash window. Only the first
    // request should be in flight when we kill both workers.
    exec(db,"UPDATE fiscal_jobs SET run_at=now()+interval '1 hour' WHERE submission_id IN (SELECT s.id FROM fiscal_submissions s JOIN fiscal_documents d ON d.id=s.fiscal_document_id WHERE d.idempotency_key='review')").await;
    let mut worker = child(false, true);
    for _ in 0..150 {
        if count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='lost' AND phase='POST'",
        )
        .await
            == 1
        {
            break;
        }
        sleep(Duration::from_millis(75)).await;
    }
    worker.kill().await.unwrap();
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='lost' AND phase='POST'"
        )
        .await,
        1
    );
    worker = child(false, true);
    let mut other = child(false, true);
    until(db, "last_code='ERROR_RATE_LIMIT'").await;
    worker.kill().await.unwrap();
    other.kill().await.unwrap();
    let callback = json!({"clave":first["clave"],"ind-estado":"rechazado"}).to_string();
    let reconcile = format!("{route}/submission/reconcile");
    let (a, b, c) = tokio::join!(
        http(app, "POST", "/api/v1/hacienda/callback", &callback),
        http(app, "POST", "/api/v1/hacienda/callback", &callback),
        http(app, "POST", &reconcile, "{}")
    );
    assert_eq!(expect(a, 200)["enqueued"], true);
    assert_eq!(expect(b, 200)["enqueued"], true);
    expect(c, 202);
    control(db, json!({"action":"stop"})).await;
    exec(db,"UPDATE fiscal_jobs SET run_at=clock_timestamp() WHERE submission_id IN (SELECT s.id FROM fiscal_submissions s JOIN fiscal_documents d ON d.id=s.fiscal_document_id WHERE d.idempotency_key='review')").await;
    worker = child(false, true);
    other = child(false, true);
    until(db, "result='ACCEPTED'").await;
    until(db, "result='REVIEW'").await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='lost' AND phase='POST'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_attempts WHERE result='ERROR_LEASE_EXPIRED'"
        )
        .await,
        1
    );
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_attempts a JOIN fiscal_attempts b ON a.job_id=b.job_id AND b.lease_version=a.lease_version+1 WHERE a.http_status=429 AND b.started_at>=a.next_at AND a.next_at-a.finished_at>interval '2.9 seconds'").await,1);
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='review' AND phase='QUERY'"
        )
        .await,
        3
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM audit_logs WHERE action='submission.review-required'"
        )
        .await,
        1
    );
    control(db, json!({"action":"start"})).await;
    let status = expect(
        http(app, "GET", &format!("{route}/submission"), "").await,
        200,
    );
    assert_eq!(status["status"], "ACCEPTED");
    assert_eq!(status["attemptCount"], 1);
    assert_eq!(status["reconciliationAttemptCount"], 3);
    assert_eq!(status["responseSha256"].as_str().unwrap().len(), 64);
    assert_eq!(http(app, "POST", &reconcile, "{}").await.0, 409);
    assert_eq!(
        expect(
            http(app, "POST", "/api/v1/hacienda/callback", &callback).await,
            200
        )["enqueued"],
        false
    );
    let review_path = format!("invoices/{review}/submission/reconcile");
    expect(request(db, app, &review_path, "", &json!({})).await, 400);
    let mut reviewer = App {
        id: app.id,
        headers: app.headers.clone(),
    };
    reviewer
        .headers
        .insert("x-review-reason", "VERIFY_RECEIPT".parse().unwrap());
    expect(
        request(db, &reviewer, &review_path, "", &json!({})).await,
        202,
    );
    until(db, "result='ACCEPTED' AND review_grants=1").await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='review' AND phase='POST'"
        )
        .await,
        1
    );
    println!(
        "07-B/D/E crash after transmit, restart while waiting, two workers, callbacks, 429, 404, limit and manual inquiry passed"
    );
    let mr = format!("{base}/receiver-messages");
    let mut payload = message("REJECT", 3);
    for name in ["invoiceXmlBase64", "invoiceAcceptanceXmlBase64"] {
        let mut bytes = STANDARD.decode(payload[name].as_str().unwrap()).unwrap();
        bytes.resize(1_048_576, b' ');
        payload[name] = json!(STANDARD.encode(bytes));
    }
    let mut msg = payload.to_string();
    msg.push_str(&" ".repeat(3 * 1024 * 1024 - msg.len()));
    assert_eq!(http(app, "POST", &mr, &format!("{msg} ")).await.0, 413);
    assert_eq!(count(db, "SELECT count(*) FROM receiver_messages").await, 0);
    let receiver = expect(http(app, "POST", &mr, &msg).await, 202);
    assert_eq!(
        expect(http(app, "POST", &mr, &msg).await, 200)["operationId"],
        receiver["operationId"]
    );
    until(
        db,
        "receiver_message_id IS NOT NULL AND result='REVIEW' AND last_code='ERROR_IDENTITY'",
    )
    .await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM receiver_artifacts WHERE kind='HACIENDA_RESPONSE_XML'"
        )
        .await,
        0
    );
    let reconcile_mr = format!(
        "receiver-messages/{}/submission/reconcile",
        receiver["operationId"].as_str().unwrap()
    );
    expect(
        request(db, &reviewer, &reconcile_mr, "", &json!({})).await,
        202,
    );
    until(db, "receiver_message_id IS NOT NULL AND result='ACCEPTED'").await;
    let state = expect(
        http(
            app,
            "GET",
            &format!("{mr}/{}", receiver["operationId"].as_str().unwrap()),
            "",
        )
        .await,
        200,
    );
    assert_eq!(state["decision"], "REJECT");
    assert_eq!(state["deliveryStatus"], "FINISHED");
    assert_eq!(state["haciendaStatus"], "ACCEPTED");
    assert_eq!(state["artifacts"].as_array().unwrap().len(), 2);
    worker.kill().await.unwrap();
    other.kill().await.unwrap();
    api.kill().await.unwrap();
    let legacy = prepare(db, app, sale, "legacy").await;
    control(
        db,
        json!({"action":"legacy","actor":app.id.to_string(),"orders":[{"doc":legacy,"scenario":"legacy",
              "policy":billing_read::emission::delivery::policy().unwrap()}]}),
    )
    .await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_jobs WHERE legacy_job IS NOT NULL AND policy IS NULL"
        )
        .await,
        0,
        "VB missing policy before Rust"
    );
    worker = child(false, true);
    other = child(false, true);
    until(db, "result='REJECTED' AND legacy_job IS NOT NULL").await;
    sleep(Duration::from_millis(650)).await;
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_work WHERE legacy_job IS NOT NULL AND result='REJECTED' AND query_count=3").await,1);
    other.kill().await.unwrap();
    worker.kill().await.unwrap();
    let renew = prepare(db, app, sale, "renew").await;
    api = child(true, false);
    sleep(Duration::from_millis(200)).await;
    expect(
        http(
            app,
            "POST",
            &format!("{base}/invoices/{renew}/submit"),
            "{}",
        )
        .await,
        202,
    );
    worker = child(false, false);
    until(db, "result='ACCEPTED' AND post_count=2").await;
    worker.kill().await.unwrap();
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='renew' AND phase='TOKEN'"
        )
        .await,
        2
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='legacy' AND phase='POST'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='mr' AND phase='POST'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_attempts WHERE finished_at IS NULL"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_attempts WHERE phase<>'PREPARE_MR'"
        )
        .await,
        calls.load(SeqCst) as i64
    );
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_queue_metrics WHERE pending=0 AND alerts=0 AND decision_time IS NOT NULL").await,1);
    println!(
        "07-A/C/MR accepted buyer rejection, legacy rejected after processing, 401 renew passed; {} calls with prior committed attempts",
        calls.load(SeqCst)
    );
    api.kill().await.unwrap();
    adoption::verify(db, app, sale).await;
    concurrency::verify(db, app, sale).await;
    recovery::verify(db, &base, app, sale).await;
    resume::verify(db, &base, app, sale).await;
    age::verify(db, &base, app, sale).await;
    api = child(true, false);
    sleep(Duration::from_millis(200)).await;
    permissions::verify(db, &base, app, wrong).await;
    api.kill().await.unwrap();
}
