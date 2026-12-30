//! Aggregate oracle for the isolated SQL rehearsal. No DB or HTTP client.
//! stdin accepts only case numbers and three unsigned decimal counts.
#![cfg(all(test, feature = "lab"))]
#![forbid(unsafe_code)]

#[cfg(not(ba01_joint))]
use std::io::Read;

const BINDINGS: usize = 12;
const CASES: usize = 26;
const LIMIT: u64 = 2048;
type Verdict = Result<(), (usize, &'static str)>;

// Independently derive request multiplicity from the provisioned topology:
// two applications on each of two companies in each of two tenants.
fn expectation(case: usize) -> [usize; 3] {
    let targets = match case {
        12 => 2, // the other company in this tenant
        13 => 4, // both companies in the other tenant
        _ => 1,
    };
    let hits = match case {
        1..=7 | 9 | 10 | 24 => BINDINGS,
        _ => 0,
    };
    [BINDINGS * targets, hits, 0]
}

pub(crate) fn inspect(input: &str) -> Verdict {
    let mut rows = input.lines();
    for case in 1..=CASES {
        let line = rows.next().ok_or((case, "missing"))?;
        let mut fields = line.split('|');
        if fields.next() != Some(format!("R{case:02}").as_str()) {
            return Err((case, "order"));
        }
        for (position, expected) in expectation(case).into_iter().enumerate() {
            if fields.next() != Some(expected.to_string().as_str()) {
                return Err((case, ["attempts", "visibility", "leak"][position]));
            }
        }
        if fields.next().is_some() {
            return Err((case, "extra_column"));
        }
    }
    if rows.next().is_some() {
        return Err((CASES + 1, "extra_row"));
    }
    Ok(())
}

#[test]
fn database_aggregates() {
    #[cfg(ba01_joint)]
    let input = &crate::sections()[2];
    #[cfg(not(ba01_joint))]
    let mut input = String::new();
    #[cfg(not(ba01_joint))]
    std::io::stdin().lock().take(LIMIT + 1).read_to_string(&mut input)
        .unwrap_or_else(|_| panic!("invalid aggregate stream"));
    assert!(input.len() <= LIMIT as usize, "excess aggregate data");
    assert_eq!(inspect(&input), Ok(()));
}

#[test]
fn reject_empty_repeated_tampered_or_detailed_results() {
    assert_eq!(inspect(""), Err((1, "missing")));
    assert_eq!(inspect("R01|12|12|0\nR01|12|12|0"), Err((2, "order")));
    assert_eq!(inspect("R01|0|0|0"), Err((1, "attempts")));
    assert_eq!(inspect("R01|12|11|0"), Err((1, "visibility")));
    assert_eq!(inspect("R01|12|12|1"), Err((1, "leak")));
    assert_eq!(inspect("R01|12|12|0|1"), Err((1, "extra_column")));
}
