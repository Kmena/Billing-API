//! Reuse the reviewed, immutable checkpoints. Fail at build time on any drift.
//! No test binary, pinned test order, stdin driver or secret enters the worker.
use sha2::{Digest, Sha256};
use std::{env,fs,path::PathBuf};

fn frozen(path:&str, expected:&str)->String {
    println!("cargo:rerun-if-changed={path}");
    let source=fs::read_to_string(path).expect("missing reviewed source").replace("\r\n","\n");
    assert_eq!(format!("{:x}",Sha256::digest(source.as_bytes())), expected, "{path}");
    source
}
fn section<'a>(source:&'a str,start:&str,stop:&str)->&'a str{
    let from=source.find(start).expect("missing section");
    let tail=&source[from..];
    &tail[..tail.find(stop).expect("missing boundary")]
}
fn main(){
    let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let lab=env::var_os("CARGO_FEATURE_LAB").is_some();
    let mut tls=frozen("vt03/tls.rs","521589cc4a1cf025589d7579e2d084f0c2c5a2999eb76ac2a010324b8053489f");
    let vt02=frozen("vt02/vt02.rs","0a8083b040e2e3dca2f8f771d5823b887379c6d881ff5b7ac43a2f711229c8a0");
    let issuer=section(&vt02,"type R<T>","async fn pool()");
    // Keep the sealed SQL and general helpers. The enrollment is explicitly
    // labeled VT05 and does not compile the VT02 transaction driver.
    let provisioning=issuer.replace("'VT02'", "'VT05'").replace("'vt02'", "'vt05'");
    fs::write(out.join("vt05_issuer.rs"),provisioning).unwrap();
    fs::write(out.join("fiscal_issuer.rs"), issuer.replace("'VT02'", "'RF01'").replace("'vt02'", "'rf01'")).unwrap();
    if lab {
        // Lab and STAG builds can never switch peers at runtime.
        for host in ["idp.comprobanteselectronicos.go.cr","api-sandbox.comprobanteselectronicos.go.cr"] {
            assert_eq!(tls.matches(host).count(),1);
            tls=tls.replace(host,"vt04-sim:8443");
        }

        fs::write(out.join("lab_seed.rs"),issuer).unwrap();
    }
    fs::write(out.join("tls.rs"),tls.replace("//!","//")).unwrap();
    let vt03=frozen("vt03/main.rs","12200409ddd73bafac3c59bc720372e1fbb69796e38a3ae4cce084cdec0e45e6");
    let oauth=section(&vt03,"fn form(c:","fn record(");
    let token=section(&vt03,"#[derive(Deserialize)]\nstruct Token","fn durable(");
    let absent=section(&vt03,"fn absent(","#[derive(Deserialize)]");
    let guard=section(&vt03,"if !matches!(get.http,400|404)","self.reserved=Path::new(LOCK)");
    let cause=format!("fn prior(get:&tls::Reply,key:&str)->Check<()>{{\n{guard}Ok(())\n}}");
    fs::write(out.join("protocol.rs"),format!("{oauth}{token}{absent}{cause}")).unwrap();
}
