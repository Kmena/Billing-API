//! An in-memory authority for synthetic test markers. No service adapters.
#![cfg(all(test, feature = "lab"))]
#![forbid(unsafe_code)]

use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub struct Issuer {
    pub tenant: u16,
    pub company: u16,
    pub sandbox: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Scope {
    pub issuer: Issuer,
    pub app: u16,
    pub association: u16,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Purpose { Sign, Session, Unknown }

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Role { Administer, Use }

#[derive(Clone, Copy)]
pub struct Binding {
    pub actor: u16,
    pub scope: Scope,
    pub purpose: Purpose,
    pub role: Role,
    pub expires: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Denied { Scope, Role, Stale, Missing, Window, Revoked, Integrity }
type Result<T> = std::result::Result<T, Denied>;

// The opaque handle contains no material. It cannot keep a retired slot alive.
pub struct Handle {
    instance: Rc<()>,
    actor: u16,
    scope: Scope,
    purpose: Purpose,
    generation: u64,
}

// A unique synthetic marker, never an actual PIN, certificate or credential.
// Not serializable, printable or cloneable. It never leaves its slot.
struct Marker(Box<[u8; 8]>);
struct Slot {
    generation: u64,
    from: u64,
    until: u64,
    marker: Option<Marker>,
    ordinal: u64,
    uses: u64,
}

pub struct Lab {
    instance: Rc<()>,
    bindings: BTreeMap<u16, Binding>,
    slots: BTreeMap<(Issuer, Purpose), Slot>,
    now: u64,
    next: u64,
}

impl Lab {
    pub fn new(bindings: &[Binding]) -> Result<Self> {
        let mut lab = Self {
            instance: Rc::new(()), bindings: BTreeMap::new(),
            slots: BTreeMap::new(), now: 0, next: 0,
        };
        for b in bindings {
            let s = b.scope;
            if !s.issuer.sandbox || b.purpose == Purpose::Unknown
                || [b.actor, s.issuer.tenant, s.issuer.company, s.app, s.association].contains(&0)
                || lab.bindings.values().any(|old| {
                    (old.scope.association == s.association && old.scope != s)
                        || (old.scope.issuer == s.issuer && old.scope.app == s.app
                            && old.scope.association != s.association)
                })
                || lab.bindings.insert(b.actor, *b).is_some()
            {
                return Err(Denied::Scope);
            }
        }
        Ok(lab)
    }

    pub fn advance(&mut self, now: u64) -> Result<()> {
        if now < self.now { return Err(Denied::Window); }
        self.now = now;
        Ok(())
    }

    fn check(&self, actor: u16, scope: Scope, purpose: Purpose, role: Role) -> Result<()> {
        let binding = self.bindings.get(&actor).ok_or(Denied::Scope)?;
        if binding.scope != scope || binding.purpose != purpose { return Err(Denied::Scope); }
        if binding.role != role { return Err(Denied::Role); }
        if binding.expires <= self.now { return Err(Denied::Window); }
        Ok(())
    }

    // Compare and replace the issuer's generation; concurrent stale intentions
    // cannot resurrect an earlier slot. Only an explicit install may replace it.
    pub fn install(&mut self, actor: u16, scope: Scope, purpose: Purpose,
                   expected: u64, from: u64, until: u64) -> Result<u64> {
        self.check(actor, scope, purpose, Role::Administer)?;
        let key = (scope.issuer, purpose);
        if self.slots.get(&key).map_or(0, |s| s.generation) != expected {
            return Err(Denied::Stale);
        }
        if until <= self.now || until <= from { return Err(Denied::Window); }
        let generation = expected.checked_add(1).ok_or(Denied::Stale)?;
        self.next = self.next.checked_add(1).ok_or(Denied::Stale)?;
        self.slots.insert(key, Slot {
            generation, from, until, uses: 0, ordinal: self.next,
            marker: Some(Marker(Box::new(self.next.to_be_bytes()))),
        });
        Ok(generation)
    }

    pub fn revoke(&mut self, actor: u16, scope: Scope, purpose: Purpose, expected: u64) -> Result<()> {
        self.check(actor, scope, purpose, Role::Administer)?;
        let slot = self.slots.get_mut(&(scope.issuer, purpose)).ok_or(Denied::Missing)?;
        if slot.generation != expected { return Err(Denied::Stale); }
        slot.marker = None; // Tombstone retains the version, never the material.
        Ok(())
    }

    fn current(&self, scope: Scope, purpose: Purpose) -> Result<&Slot> {
        let slot = self.slots.get(&(scope.issuer, purpose)).ok_or(Denied::Missing)?;
        if slot.marker.is_none() { return Err(Denied::Revoked); }
        if !(slot.from..slot.until).contains(&self.now) { return Err(Denied::Window); }
        Ok(slot)
    }

    pub fn resolve(&self, actor: u16, scope: Scope, purpose: Purpose) -> Result<Handle> {
        self.check(actor, scope, purpose, Role::Use)?;
        Ok(Handle {
            instance: Rc::clone(&self.instance), actor, scope, purpose,
            generation: self.current(scope, purpose)?.generation,
        })
    }

    // Simulate one private use. No callback, bytes, digest or paths escape.
    pub fn exercise(&mut self, actor: u16, scope: Scope, purpose: Purpose, handle: &Handle) -> Result<()> {
        self.check(actor, scope, purpose, Role::Use)?;
        if !Rc::ptr_eq(&self.instance, &handle.instance) || handle.actor != actor
            || handle.scope != scope || handle.purpose != purpose { return Err(Denied::Scope); }
        let slot = self.current(scope, purpose)?;
        if handle.generation != slot.generation { return Err(Denied::Stale); }
        let marker = slot.marker.as_ref().ok_or(Denied::Revoked)?;
        if *marker.0 != slot.ordinal.to_be_bytes() { return Err(Denied::Integrity); }
        let slot = self.slots.get_mut(&(scope.issuer, purpose)).ok_or(Denied::Missing)?;
        slot.uses = slot.uses.checked_add(1).ok_or(Denied::Integrity)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Purpose::{Sign, Session};
    use Role::{Administer, Use};

    const A: Scope = Scope {
        issuer: Issuer { tenant: 1, company: 2, sandbox: true }, app: 3, association: 4,
    };
    const B: Scope = Scope { app: 5, association: 6, ..A };
    const C: Scope = Scope { issuer: Issuer { company: 7, ..A.issuer }, association: 8, ..A };
    const D: Scope = Scope {
        issuer: Issuer { tenant: 9, ..A.issuer }, app: 10, association: 11,
    };
    const ADMIN: Binding = Binding { actor: 1, scope: A, purpose: Sign, role: Administer, expires: 60 };

    fn fixture() -> Lab {
        let mut lab = Lab::new(&[
            ADMIN,
            Binding { actor: 2, role: Use, expires: 30, ..ADMIN },
            Binding { actor: 3, role: Use, scope: B, ..ADMIN },
            Binding { actor: 4, purpose: Session, ..ADMIN },
            Binding { actor: 5, role: Use, purpose: Session, ..ADMIN },
            Binding { actor: 6, scope: C, ..ADMIN },
            Binding { actor: 7, role: Use, scope: C, ..ADMIN },
            Binding { actor: 8, scope: D, ..ADMIN },
            Binding { actor: 9, role: Use, scope: D, ..ADMIN },
        ]).unwrap();
        for (actor, scope, purpose) in [(1,A,Sign),(4,A,Session),(6,C,Sign),(8,D,Sign)] {
            assert_eq!(lab.install(actor, scope, purpose, 0, 5, 50), Ok(1));
        }
        lab.advance(5).unwrap();
        lab
    }

    #[test]
    fn deny_missing_conflicting_and_non_synthetic_assignments() {
        for item in [
            ADMIN, Binding { actor: 2, scope: Scope { app: 99, ..A }, ..ADMIN },
            Binding { actor: 2, scope: Scope { association: 99, ..A }, ..ADMIN },
            Binding { actor: 2, scope: Scope { issuer: Issuer { sandbox: false, ..A.issuer }, ..A }, ..ADMIN },
            Binding { actor: 2, purpose: Purpose::Unknown, ..ADMIN },
            Binding { actor: 0, ..ADMIN },
        ] {
            assert!(matches!(Lab::new(&[ADMIN,item]), Err(Denied::Scope)));
        }
        let empty = Lab::new(&[Binding { role: Use, ..ADMIN }]).unwrap();
        assert!(matches!(empty.resolve(1,A,Sign), Err(Denied::Missing)));
        assert!(matches!(empty.resolve(42,A,Sign), Err(Denied::Scope)));
    }

    #[test]
    fn administrator_cannot_use_and_user_cannot_modify() {
        let mut lab = fixture();
        assert!(matches!(lab.resolve(1,A,Sign), Err(Denied::Role)));
        assert_eq!(lab.install(2,A,Sign,1,5,40), Err(Denied::Role));
        assert_eq!(lab.revoke(2,A,Sign,1), Err(Denied::Role));
        assert_eq!(lab.revoke(1,B,Sign,1), Err(Denied::Scope));
        assert_eq!(lab.revoke(1,A,Session,1), Err(Denied::Scope));
        let handle = lab.resolve(2,A,Sign).unwrap();
        assert_eq!(lab.exercise(1,A,Sign,&handle), Err(Denied::Role));
        assert_eq!(lab.exercise(2,A,Sign,&handle), Ok(()));
    }

    #[test]
    fn no_mixing_across_identity_purpose_generation_or_process() {
        let mut lab = fixture();
        let a = lab.resolve(2,A,Sign).unwrap();
        for (actor,scope,purpose) in [(3,B,Sign),(5,A,Session),(7,C,Sign),(9,D,Sign)] {
            assert_eq!(lab.exercise(actor,scope,purpose,&a), Err(Denied::Scope));
            let own = lab.resolve(actor,scope,purpose).unwrap();
            assert_eq!(lab.exercise(actor,scope,purpose,&own), Ok(()));
        }
        assert_eq!(fixture().exercise(2,A,Sign,&a), Err(Denied::Scope));
        assert_eq!(lab.slots.len(), 4);
        assert!(lab.slots.values().all(|s| s.uses == 1));
        lab.slots.get_mut(&(A.issuer, Sign)).unwrap().marker =
            lab.slots.get_mut(&(C.issuer, Sign)).unwrap().marker.take();
        assert_eq!(lab.exercise(2,A,Sign,&a), Err(Denied::Integrity));
    }

    #[test]
    fn rotate_revokes_handles_for_all_apps_of_issuer_only() {
        let mut lab = fixture();
        let a = lab.resolve(2,A,Sign).unwrap();
        let b = lab.resolve(3,B,Sign).unwrap();
        let c = lab.resolve(7,C,Sign).unwrap();
        let session = lab.resolve(5,A,Session).unwrap();
        assert_eq!(lab.install(1,A,Sign,1,5,45), Ok(2));
        assert_eq!(lab.exercise(2,A,Sign,&a), Err(Denied::Stale));
        assert_eq!(lab.exercise(3,B,Sign,&b), Err(Denied::Stale));
        assert_eq!(lab.exercise(7,C,Sign,&c), Ok(()));
        assert_eq!(lab.exercise(5,A,Session,&session), Ok(()));
        assert_eq!(lab.install(1,A,Sign,1,5,45), Err(Denied::Stale));
        assert_eq!(lab.revoke(1,A,Sign,1), Err(Denied::Stale));
        let next = lab.resolve(2,A,Sign).unwrap();
        assert_eq!(lab.exercise(2,A,Sign,&next), Ok(()));
        lab.revoke(1,A,Sign,2).unwrap();
        assert_eq!(lab.exercise(2,A,Sign,&next), Err(Denied::Revoked));
        assert!(matches!(lab.resolve(2,A,Sign), Err(Denied::Revoked)));
        assert_eq!(lab.install(1,A,Sign,0,5,45), Err(Denied::Stale));
        assert_eq!(lab.install(1,A,Sign,2,5,45), Ok(3));
        assert_eq!(lab.exercise(2,A,Sign,&next), Err(Denied::Stale));
    }

    #[test]
    fn validity_is_rechecked_immediately_before_use() {
        let mut lab = fixture();
        assert_eq!(lab.install(1,A,Sign,1,20,20), Err(Denied::Window));
        assert_eq!(lab.install(1,A,Sign,1,10,35), Ok(2));
        assert!(matches!(lab.resolve(2,A,Sign), Err(Denied::Window)));
        lab.advance(10).unwrap();
        let a = lab.resolve(2,A,Sign).unwrap();
        let b = lab.resolve(3,B,Sign).unwrap();
        lab.advance(30).unwrap();
        assert_eq!(lab.exercise(2,A,Sign,&a), Err(Denied::Window));
        assert_eq!(lab.exercise(3,B,Sign,&b), Ok(()));
        lab.advance(35).unwrap();
        assert_eq!(lab.exercise(3,B,Sign,&b), Err(Denied::Window));
        assert_eq!(lab.advance(10), Err(Denied::Window));
        lab.advance(60).unwrap();
        assert_eq!(lab.revoke(1,A,Sign,2), Err(Denied::Window));
    }
}
