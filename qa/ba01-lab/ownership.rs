//! Test-only model over synthetic integers. No I/O, service binding or authority.
#![cfg(all(test, feature = "lab"))]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Eq, PartialEq)]
struct Scope {
    tenant: u16,
    company: u16,
    sandbox: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Application {
    scope: Scope,
    app: u16,
    association: u16,
}

#[derive(Clone, Copy)]
struct Policy<'a> {
    subject: Application,
    active: bool,
    version: u32,
    from: u32,
    until: u32,
    points: &'a [u16],
    rights: &'static [&'static str],
}

#[derive(Clone, Copy)]
struct Original<'a> {
    owner: Scope,
    point: u16,
    origins: &'a [Application],
}

#[derive(Clone, Copy)]
struct Request<'a> {
    subject: Application,
    credential: u16, // Synthetic ordinal, never a key.
    active_versions: &'a [u16],
    expected_policy: u32,
    time: u32,
    scope: Scope,
    point: u16,
    operation: &'static str,
    source: Option<Original<'a>>,
}

type Decision = Result<(), &'static str>;

// Adapter for ordinal records from the joint LAB projection only.
#[cfg(ba01_joint)]
pub(crate) fn decide(
    actor: &crate::Actor,
    operation: &'static str,
    source: Option<&crate::Actor>,
) -> Decision {
    let application = |a: &crate::Actor| {
        let issuer = a.scope.issuer;
        Application {
            scope: Scope { tenant: issuer.tenant, company: issuer.company, sandbox: issuer.sandbox },
            app: a.scope.app,
            association: a.scope.association,
        }
    };
    let subject = application(actor);
    let origin = source.map(application);
    let source = source.map(|a| Original {
        owner: application(a).scope, point: a.point, origins: origin.as_slice(),
    });
    evaluate(
        Request {
            subject, credential: actor.id, active_versions: &[actor.id], expected_policy: 1,
            time: 1, scope: subject.scope, point: actor.point, operation, source,
        },
        Policy {
            subject, active: true, version: actor.version.into(), from: 1, until: 2,
            points: &[actor.point], rights: crate::RIGHTS,
        },
    )
}

fn evaluate(req: Request, policy: Policy) -> Decision {
    if !req.active_versions.contains(&req.credential) {
        return Err("inactive_credential");
    }
    if req.subject != policy.subject || req.subject.scope != req.scope || !req.scope.sandbox {
        return Err("scope");
    }
    if !policy.active || !(policy.from..policy.until).contains(&req.time) {
        return Err("inactive");
    }
    if req.expected_policy != policy.version {
        return Err("version");
    }
    if !policy.points.contains(&req.point) {
        return Err("point");
    }
    match req.operation {
        "emit" | "admin" if req.source.is_some() => return Err("unexpected_source"),
        "emit" | "admin" => (),
        "read_own" | "read_other" | "download" | "correct" => {
            let source = req.source.ok_or("missing_source")?;
            if source.owner != req.scope {
                return Err("owner");
            }
            if source.point != req.point || !policy.points.contains(&source.point) {
                return Err("source_point");
            }
            let [origin] = source.origins else {
                return Err("origin_count");
            };
            if origin.scope != source.owner || origin.app == 0 || origin.association == 0 {
                return Err("origin_scope");
            }
            // A scope has just one stable association per application.
            let own = *origin == req.subject;
            if !own && (origin.app == req.subject.app || origin.association == req.subject.association) {
                return Err("origin_conflict");
            }
            let read = if own { "read_own" } else { "read_other" };
            if req.operation.starts_with("read_") && req.operation != read {
                return Err("wrong_reader");
            }
            if !policy.rights.contains(&read) {
                return Err("source_read");
            }
        }
        _ => return Err("unknown_operation"),
    }
    if !policy.rights.contains(&req.operation) {
        return Err("operation");
    }
    Ok(())
}

const COMPANY: Scope = Scope { tenant: 1, company: 2, sandbox: true };
const A: Application = Application { scope: COMPANY, app: 3, association: 4 };
const B: Application = Application { scope: COMPANY, app: 5, association: 6 };
const ORIGINAL: Original<'static> = Original { owner: COMPANY, point: 7, origins: &[A] };
const OTHER: Original<'static> = Original { origins: &[B], ..ORIGINAL };
const BASE: Request<'static> = Request {
    subject: A, scope: COMPANY, point: 7, credential: 8, active_versions: &[8],
    expected_policy: 1, time: 10, operation: "read_own", source: Some(ORIGINAL),
};
const POLICY: Policy<'static> = Policy {
    subject: A, active: true, version: 1, from: 10, until: 20,
    points: &[7], rights: &["read_own"],
};

fn compare(case: &str, request: Request, policy: Policy, expected: Decision) {
    let observed = evaluate(request, policy);
    let code = |value: Decision| value.err().unwrap_or("allowed");
    println!("{case} expected={} observed={}", code(expected), code(observed));
    assert_eq!(observed, expected, "{case}");
}

#[test]
fn six_explicit_rights() {
    for (case, operation, source, rights) in [
        ("A01", "emit", None, &["emit"][..]),
        ("A02", "read_own", Some(ORIGINAL), &["read_own"][..]),
        ("A03", "read_other", Some(OTHER), &["read_other"][..]),
        ("A04", "download", Some(ORIGINAL), &["read_own", "download"][..]),
        ("A05", "correct", Some(ORIGINAL), &["read_own", "correct"][..]),
        ("A06", "admin", None, &["admin"][..]),
    ] {
        compare(case, Request { operation, source, ..BASE }, Policy { rights, ..POLICY }, Ok(()));
    }
    for (case, operation, source, reason) in [
        ("D01", "emit", None, "operation"),
        ("D02", "read_own", Some(ORIGINAL), "source_read"),
        ("D03", "read_other", Some(OTHER), "source_read"),
        ("D04", "download", Some(ORIGINAL), "operation"),
        ("D05", "correct", Some(ORIGINAL), "operation"),
        ("D06", "admin", None, "operation"),
    ] {
        let rights = if operation.starts_with("read_") { &[][..] } else { POLICY.rights };
        compare(case, Request { operation, source, ..BASE }, Policy { rights, ..POLICY }, Err(reason));
    }
}

#[test]
fn original_and_delegation() {
    let no_read = Policy { rights: &["download", "correct", "admin"], ..POLICY };
    let delegated = Policy { rights: &["read_other", "download", "correct"], ..POLICY };
    let owner = Policy { rights: &["read_own", "download", "correct"], ..POLICY };
    for operation in ["download", "correct"] {
        let check = |id: &str, source, grant, expected| {
            compare(&format!("{id}-{operation}"), Request { operation, source, ..BASE }, grant, expected);
        };
        check("X01", Some(ORIGINAL), no_read, Err("source_read"));
        check("X02", Some(OTHER), owner, Err("source_read"));
        check("X03", Some(OTHER), delegated, Ok(()));
        check("X04", None, owner, Err("missing_source"));
    }
    compare("X05", Request { source: Some(OTHER), ..BASE }, POLICY, Err("wrong_reader"));
    compare("X06", Request { operation: "read_other", ..BASE }, delegated, Err("wrong_reader"));
    compare("X07", Request { operation: "admin", ..BASE }, no_read, Err("unexpected_source"));
    compare("X08", Request { operation: "read_other", source: Some(OTHER), ..BASE }, POLICY, Err("source_read"));
}

#[test]
fn tenant_company_environment_and_provenance() {
    for (case, owner) in [
        ("S01", Scope { tenant: 9, ..COMPANY }),
        ("S02", Scope { company: 9, ..COMPANY }),
        ("S03", Scope { sandbox: false, ..COMPANY }),
    ] {
        let src = Original { owner, ..ORIGINAL };
        compare(case, Request { source: Some(src), ..BASE }, POLICY, Err("owner"));
        compare(&format!("{case}-caller"), Request { scope: owner, ..BASE }, POLICY, Err("scope"));
    }
    for (case, src, reason) in [
        ("S04", Original { origins: &[], ..ORIGINAL }, "origin_count"),
        ("S05", Original { origins: &[A, B], ..ORIGINAL }, "origin_count"),
        ("S06", Original { origins: &[Application { association: 6, ..A }], ..ORIGINAL }, "origin_conflict"),
        ("S07", Original { origins: &[Application { scope: Scope { tenant: 8, ..COMPANY }, ..A }], ..ORIGINAL }, "origin_scope"),
        ("S08", Original { point: 8, ..ORIGINAL }, "source_point"),
    ] {
        compare(case, Request { source: Some(src), ..BASE }, POLICY, Err(reason));
    }
    compare("S09", Request { point: 9, ..BASE }, POLICY, Err("point"));
    compare("S10", Request { subject: B, ..BASE }, POLICY, Err("scope"));
    compare("S11", Request { operation: "unknown", ..BASE }, POLICY, Err("unknown_operation"));
}

#[test]
fn time_version_and_rotation_do_not_transfer_ownership() {
    compare("V01", BASE, Policy { active: false, ..POLICY }, Err("inactive"));
    compare("V02", Request { time: 9, ..BASE }, POLICY, Err("inactive"));
    compare("V03", Request { time: 20, ..BASE }, POLICY, Err("inactive"));
    compare("V04", BASE, Policy { version: 2, ..POLICY }, Err("version"));
    compare("V05", Request { active_versions: &[9], ..BASE }, POLICY, Err("inactive_credential"));
    let next = Request { credential: 9, active_versions: &[9], ..BASE };
    compare("V06", next, POLICY, Ok(()));
    compare("V07", Request { source: Some(OTHER), ..next }, POLICY, Err("wrong_reader"));
}
