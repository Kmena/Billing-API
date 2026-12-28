"""Add read witnesses only inside the ephemeral build copy. No secret values."""
from pathlib import Path
assert Path.cwd()==Path("/tmp/vt") and Path("/.dockerenv").exists()
for path, targets in [
    ("examples/fiscal_setup.rs", ["env::var(reference)"]),
    ("src/access/readiness.rs", ["std::env::var(reference)", "std::env::var(cert)", "std::env::var(pin)"])
]:
    file=Path(path)
    s=file.read_text()
    for target in targets:
        assert s.count(target)==1
        arg=target.split("(")[-1][:-1]
        s=s.replace(target, "witness(&"+arg+")")
    file.write_text(s+"""
fn witness(name:&str)->std::result::Result<String,std::env::VarError> {
    if std::env::var("CL02_RETIRED").ok().is_some_and(|keys|keys.split(',').any(|key|key==name)) {
        eprintln!("RETIRED_REFERENCE_READ");
    }
    std::env::var(name)
}
""")
