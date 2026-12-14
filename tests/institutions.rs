//! Institutional procedures (EDICT §10.3–10.5, §19): appointment and decision authority are validated, the
//! external procedure's question records its participants and deadline and resolves to a recorded outcome, an
//! invalid or expired answer changes nothing, and a checkpoint, a restore and a replay preserve a pending
//! procedure and its outcome. The vote procedures themselves are frozen (D4 (a)) and are not changed here.

use edict::{Content, World, WorldConfig};
use nexus::{ErrorCode, Intent, Status, Value};

fn s(x: &str) -> Value {
    x.into()
}

fn cmd(id: &str, ty: &str, p: Value) -> Intent {
    Intent { operation_id: id.into(), issuer_id: "host:test".into(), actor_ref: None, action_type: ty.into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: p }
}

struct T {
    w: World,
    n: usize,
}

impl T {
    fn new() -> T {
        let mut c = Content::new();
        c.add_resource("example:food").unwrap();
        T { w: World::create(WorldConfig::new("institutions", 3), c).unwrap(), n: 0 }
    }
    fn submit(&mut self, ty: &str, p: Value) -> String {
        self.n += 1;
        let id = format!("op{}", self.n);
        self.w.submit_command(&cmd(&id, ty, p)).unwrap();
        id
    }
    fn run(&mut self, ty: &str, p: Value) -> Status {
        let id = self.submit(ty, p);
        self.w.step().unwrap();
        self.w.command_status(&id).unwrap().status
    }
    fn receipt(&mut self, ty: &str, p: Value) -> nexus::Receipt {
        let id = self.submit(ty, p);
        self.w.step().unwrap();
        self.w.command_status(&id).unwrap()
    }
    fn last(&self, ty: &str) -> &nexus::Event {
        self.w.events().iter().rev().find(|e| e.event_type == ty).unwrap_or_else(|| panic!("no {ty} event"))
    }
    fn holder(&self, office: &str) -> Value {
        self.w.state().rec("offices", office).unwrap().get("holder").unwrap().clone()
    }
    fn task_of(&self, kind: &str) -> (String, Value) {
        self.w.state().recs("external_tasks").map(|(id, x)| (id.clone(), x.clone())).find(|(_, x)| x.get("kind") == Some(&s(kind))).expect(kind)
    }
}

/// An institution of three members (person:3 without the lead capability) and an office that requires it.
fn guild(t: &mut T, office_params: Vec<(&str, Value)>) -> String {
    for (who, caps) in [("person:1", true), ("person:2", true), ("person:3", false)] {
        let mut p = vec![("id", s(who)), ("display_name", s(who))];
        if caps {
            p.push(("capabilities", Value::List(vec![s("lead")])));
        }
        t.run("core:create_individual", Value::map(p));
    }
    let charter = Value::map([("decision_procedure", s("majority")), ("delegate_office", s("office:master"))]);
    t.run("core:create_institution", Value::map([("id", s("inst:guild")), ("name", s("Guild")), ("charter", charter)]));
    for who in ["person:1", "person:2", "person:3"] {
        t.run("core:add_member", Value::map([("institution", s("inst:guild")), ("individual", s(who))]));
    }
    let mut p: Vec<(&str, Value)> = vec![("id", s("office:master")), ("institution", s("inst:guild")), ("title", s("Master")), ("required_capabilities", Value::List(vec![s("lead")]))];
    p.extend(office_params);
    t.run("core:create_office", m(p));
    "office:master".into()
}

fn accounts(t: &mut T) {
    for who in ["person:1", "person:2"] {
        let acct = format!("acct:{who}");
        t.run("core:create_account", Value::map([("id", s(&acct)), ("owner", s(who))]));
        t.run("core:produce", Value::map([("account", s(&acct)), ("resource", s("example:food")), ("quantity", 5.into())]));
    }
}

fn m(pairs: Vec<(&str, Value)>) -> Value {
    Value::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// ED-R02.T1: appointment and decision authority are validated (spec 10.3 "Use eligibility ... available
/// candidates"; 10.4 "A grant shall identify the grantor, grantee, permitted operations, scope, validity period,
/// and revocation conditions ... Use deny-overrides as the default policy-combination rule. Permit an alternative
/// explicit rule in the charter"; ED-A020 one decision authority per collective).
#[test]
fn ed_r02_t1_appointment_and_decision_authority_are_validated() {
    let mut t = T::new();
    let office = guild(&mut t, vec![]);
    // 1. An appointment outside the office's required capabilities is refused, whoever makes it.
    assert_eq!(t.run("core:appoint", m(vec![("office", s(&office)), ("individual", s("person:3"))])), Status::Failed);
    assert_eq!(t.receipt("core:appoint", m(vec![("office", s(&office)), ("individual", s("person:3"))])).code, Some(ErrorCode::PreconditionFailed));
    assert_eq!(t.holder(&office), Value::Null);
    assert_eq!(t.run("core:appoint", m(vec![("office", s(&office)), ("individual", s("person:2"))])), Status::Completed, "a member with the capability is appointed");

    // 2. A grant identifies its grantor and revocation conditions; an unknown grantor is refused.
    accounts(&mut t);
    let grant = |id: &str, extra: Vec<(&str, Value)>| {
        let mut pairs = vec![("id", s(id)), ("subject", s("person:1")), ("action", s("core:transfer")), ("effect", s("allow")), ("scope", s("example:stockroom"))];
        pairs.extend(extra);
        m(pairs)
    };
    assert_eq!(t.run("core:grant_authority", grant("grant:bad", vec![("grantor", s("person:missing"))])), Status::Failed);
    assert_eq!(t.run("core:grant_authority", grant("grant:stock", vec![("grantor", s("person:2")), ("revocation_conditions", Value::List(vec![s("office:master vacated")]))])), Status::Completed);
    let record = t.w.state().rec("authority_grants", "grant:stock").unwrap();
    assert_eq!((record.get("grantor").cloned(), record.get("revocation_conditions").cloned()), (Some(s("person:2")), Some(Value::List(vec![s("office:master vacated")]))));
    // A grant whose command names no grantor is the issuer's (ANIMUS asks the world this way).
    assert_eq!(t.run("core:grant_authority", m(vec![("id", s("grant:issuer")), ("subject", s("person:2")), ("action", s("core:transfer")), ("effect", s("allow"))])), Status::Completed);
    assert_eq!(t.w.state().rec("authority_grants", "grant:issuer").unwrap().get("grantor"), Some(&s("host:test")));
    // A named revoker must be the grantor.
    assert_eq!(t.run("core:revoke_authority", m(vec![("grant", s("grant:stock")), ("revoker", s("person:1"))])), Status::Failed);
    assert_eq!(t.receipt("core:revoke_authority", m(vec![("grant", s("grant:stock")), ("revoker", s("person:1"))])).code, Some(ErrorCode::NotAuthorised));
    assert_eq!(t.w.state().rec("authority_grants", "grant:stock").unwrap().get("revoked"), Some(&Value::Bool(false)));
    assert_eq!(t.run("core:revoke_authority", m(vec![("grant", s("grant:stock")), ("revoker", s("person:2"))])), Status::Completed);
    assert_eq!((t.last("authority.revoked").payload.get("grantor").cloned(), t.last("authority.revoked").payload.get("revoker").cloned()), (Some(s("person:2")), Some(s("person:2"))));
    assert_eq!(t.w.state().rec("authority_grants", "grant:stock").unwrap().get("revoked"), Some(&Value::Bool(true)));

    // 3. A scoped grant authorises only within its scope, and only where authority is required.
    t.run("core:grant_authority", grant("grant:scoped", vec![("grantor", s("person:2"))]));
    t.run("core:revoke_authority", m(vec![("grant", s("grant:issuer"))]));
    let transfer = |t: &mut T, id: &str, extra: Vec<(&str, Value)>| {
        let mut pairs = vec![("from", s("acct:person:1")), ("to", s("acct:person:2")), ("resource", s("example:food")), ("quantity", 1.into())];
        pairs.extend(extra);
        let mut i = cmd(id, "core:transfer", m(pairs));
        i.actor_ref = Some("person:1".into());
        t.w.submit_command(&i).unwrap();
        t.w.step().unwrap();
        t.w.command_status(id).unwrap()
    };
    assert_eq!(transfer(&mut t, "x:none", vec![("require_authority", true.into())]).status, Status::Failed, "no unscoped grant remains");
    let ok = transfer(&mut t, "x:scoped", vec![("require_authority", true.into()), ("authority_scope", s("example:stockroom"))]);
    assert_eq!(ok.status, Status::Completed, "{}", ok.message);
    assert_eq!(transfer(&mut t, "x:other", vec![("require_authority", true.into()), ("authority_scope", s("example:elsewhere"))]).status, Status::Failed);
    assert_eq!(transfer(&mut t, "x:unscoped", vec![("require_authority", true.into())]).status, Status::Failed, "a scoped grant does not authorise an unscoped request");
    assert_eq!(transfer(&mut t, "x:free", vec![]).status, Status::Completed, "authority is checked where the command requires it");

    // 4. Deny overrides allow by default; a charter may declare allow_overrides.
    let mut t = T::new();
    let _ = guild(&mut t, vec![]);
    accounts(&mut t);
    let grant = |t: &mut T, id: &str, subject: &str, effect: &str| {
        t.run("core:grant_authority", m(vec![("id", s(id)), ("grantor", s("host:test")), ("subject", s(subject)), ("action", s("core:transfer")), ("effect", s(effect))]));
    };
    let transfer = |t: &mut T, id: &str| {
        let mut i = cmd(id, "core:transfer", m(vec![("from", s("acct:person:1")), ("to", s("acct:person:2")), ("resource", s("example:food")), ("quantity", 1.into()), ("require_authority", true.into())]));
        i.actor_ref = Some("person:1".into());
        t.w.submit_command(&i).unwrap();
        t.w.step().unwrap();
        t.w.command_status(id).unwrap().status
    };
    grant(&mut t, "grant:deny", "person:1", "deny");
    grant(&mut t, "grant:allow", "inst:guild", "allow");
    assert_eq!(transfer(&mut t, "t:deny"), Status::Failed, "deny overrides allow by default");
    assert_eq!(t.run("core:create_institution", m(vec![("id", s("inst:council")), ("name", s("Council")), ("charter", m(vec![("authority_combination", s("allow_overrides"))]))])), Status::Completed);
    assert_eq!(t.run("core:create_institution", m(vec![("id", s("inst:bad")), ("name", s("Bad")), ("charter", m(vec![("authority_combination", s("last_wins"))]))])), Status::Failed, "an unknown combination rule is refused");
    t.run("core:add_member", m(vec![("institution", s("inst:council")), ("individual", s("person:1"))]));
    grant(&mut t, "grant:council", "inst:council", "allow");
    assert_eq!(transfer(&mut t, "t:allow"), Status::Completed, "the council's charter lets its allow override the individual's deny");

    // 5. An institutional question is answered by the institution's decision authority.
    let mut t = T::new();
    let _ = guild(&mut t, vec![]);
    t.run("core:institution_decide", m(vec![("institution", s("inst:guild")), ("proposal", s("duel:feast")), ("procedure", s("external"))]));
    let (task, _) = t.task_of("institution_decision");
    let mut i = cmd("k:anyone", "core:resolve_external_task", m(vec![("task", s(&task)), ("idempotency_key", s("k:anyone")), ("result", m(vec![("outcome", s("accepted"))]))]));
    i.issuer_id = "host:anyone".into();
    t.w.submit_command(&i).unwrap();
    t.w.step().unwrap();
    assert_eq!(t.w.command_status("k:anyone").unwrap().status, Status::Completed, "nobody holds the decision scope: the host answers");
    let mut t = T::new();
    let _ = guild(&mut t, vec![]);
    let lease = t.w.register_decision_provider("inst:guild", "host:council").unwrap();
    assert_eq!(lease.holder, "host:council");
    t.run("core:institution_decide", m(vec![("institution", s("inst:guild")), ("proposal", s("duel:feast")), ("procedure", s("external"))]));
    let (task, _) = t.task_of("institution_decision");
    let answer = |t: &mut T, issuer: &str, key: &str| {
        let mut i = cmd(key, "core:resolve_external_task", m(vec![("task", s(&task)), ("idempotency_key", s(key)), ("result", m(vec![("outcome", s("accepted"))]))]));
        i.issuer_id = issuer.into();
        t.w.submit_command(&i).unwrap();
        t.w.step().unwrap();
        t.w.command_status(key).unwrap()
    };
    let outsider = answer(&mut t, "host:other", "k:other");
    assert_eq!((outsider.status.clone(), outsider.code), (Status::Failed, Some(ErrorCode::NotAuthorised)), "{}", outsider.message);
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("pending")), "the question stays open");
    let holder = answer(&mut t, "host:council", "k:council");
    assert_eq!(holder.status, Status::Completed, "{}", holder.message);
    let decided = t.last("institution.decided");
    assert_eq!(
        (decided.payload.get("institution").cloned(), decided.payload.get("proposal").cloned(), decided.payload.get("procedure").cloned(), decided.payload.get("outcome").cloned()),
        (Some(s("inst:guild")), Some(s("duel:feast")), Some(s("external")), Some(s("accepted")))
    );
    t.w.check_invariants().unwrap();
}

/// ED-R02.T2 and T3: the external procedure's question records its participants and deadline and resolves to a
/// recorded outcome; weighted votes, abstentions and ties are deterministic; an invalid vote, an invalid result
/// and an expired answer change nothing (spec 10.5, 19, 19.1).
#[test]
fn ed_r02_t2_t3_institutional_procedures_record_participants_deadlines_and_refuse_invalid_or_expired_answers() {
    let mut t = T::new();
    t.run("core:create_institution", m(vec![("id", s("inst:tribe")), ("name", s("Tribe"))]));
    for (who, weight) in [("person:1", 1), ("person:2", 1), ("person:3", 3)] {
        t.run("core:create_individual", m(vec![("id", s(who)), ("display_name", s(who))]));
        t.run("core:add_member", m(vec![("institution", s("inst:tribe")), ("individual", s(who)), ("weight", weight.into())]));
    }
    let votes = |pairs: Vec<(&str, &str)>| Value::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), s(v))).collect());
    let decide = |t: &mut T, proposal: &str, procedure: &str, votes: Value| {
        t.run("core:institution_decide", m(vec![("institution", s("inst:tribe")), ("proposal", s(proposal)), ("procedure", s(procedure)), ("votes", votes)]))
    };
    assert_eq!(decide(&mut t, "duel:weighted", "weighted", votes(vec![("person:1", "yes"), ("person:2", "yes"), ("person:3", "no")])), Status::Completed);
    assert_eq!(t.last("institution.decided").payload.get("outcome"), Some(&s("rejected")), "3 against 2 by weight");
    assert_eq!(decide(&mut t, "duel:weighted", "majority", votes(vec![("person:1", "yes"), ("person:2", "yes"), ("person:3", "no")])), Status::Completed);
    assert_eq!(t.last("institution.decided").payload.get("outcome"), Some(&s("accepted")), "2 against 1 by head");
    assert_eq!(decide(&mut t, "duel:abstain", "majority", votes(vec![("person:1", "abstain"), ("person:2", "yes"), ("person:3", "no")])), Status::Completed);
    assert_eq!(t.last("institution.decided").payload.get("outcome"), Some(&s("rejected")), "an abstention counts for neither side; a tie is not a majority");
    for (bad, why) in [
        (votes(vec![("person:ghost", "yes")]), "a non-member"),
        (votes(vec![("person:1", "maybe")]), "a value that is not a vote"),
        (Value::List(vec![]), "votes that are not an object"),
    ] {
        let before = t.w.events().iter().filter(|e| e.event_type == "institution.decided").count();
        assert_ne!(decide(&mut t, "duel:bad", "majority", bad), Status::Completed, "{why}");
        assert_eq!(t.w.events().iter().filter(|e| e.event_type == "institution.decided").count(), before, "{why} changed nothing");
    }
    t.run("core:set_availability", m(vec![("individual", s("person:2")), ("status", s("unavailable"))]));
    assert_ne!(decide(&mut t, "duel:unavailable", "majority", votes(vec![("person:2", "yes")])), Status::Completed, "an unavailable member does not vote");
    assert_eq!(decide(&mut t, "duel:unavailable", "majority", votes(vec![("person:1", "yes")])), Status::Completed, "the remaining members decide");

    // The external procedure: participants, deadline and late-result policy on the task; a recorded outcome.
    let mut t = T::new();
    let office = guild(&mut t, vec![("appointment_procedure", s("external")), ("appointment_expires_ticks", 6.into())]);
    let asked = t.w.tick();
    t.run("core:institution_decide", m(vec![("institution", s("inst:guild")), ("proposal", s("duel:feast")), ("procedure", s("external")), ("expires_tick", (asked + 3).into())]));
    let (task, record) = t.task_of("institution_decision");
    assert_eq!(record.get("participants"), Some(&Value::List(vec![m(vec![("individual", s("person:1")), ("weight", 1.into())]), m(vec![("individual", s("person:2")), ("weight", 1.into())]), m(vec![("individual", s("person:3")), ("weight", 1.into())])])));
    assert_eq!((record.get("expires_tick").cloned(), record.get("late_results").cloned(), record.get("request").and_then(|r| r.get("procedure")).cloned()), (Some(Value::Int(asked + 3)), Some(s("reject")), Some(s("external"))));
    let (question, question_record) = t.task_of("office_appointment");
    assert_eq!(question_record.get("expires_tick"), Some(&Value::Int(asked + 6)), "the office's appointment deadline is on its question, from the tick it was asked");
    let answer = |t: &mut T, task: &str, key: &str, result: Value| t.receipt("core:resolve_external_task", m(vec![("task", s(task)), ("idempotency_key", s(key)), ("result", result)]));
    // An invalid result changes nothing: the question stays open.
    let invalid = answer(&mut t, &task, "k:maybe", m(vec![("outcome", s("maybe"))]));
    assert_eq!((invalid.status, invalid.code), (Status::Failed, Some(ErrorCode::InvalidSchema)), "{}", invalid.message);
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("pending")));
    assert!(!t.w.events().iter().any(|e| e.event_type == "institution.decided"));
    // An expired answer changes nothing either (late_results is reject by default).
    while t.w.tick() < asked + 3 {
        t.w.step().unwrap();
    }
    assert_eq!(t.w.tick(), asked + 3);
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("expired")));
    assert!(t.w.events().iter().any(|e| e.event_type == "task.expired" && e.subject_ids.contains(&task)));
    let late = answer(&mut t, &task, "k:late", m(vec![("outcome", s("accepted"))]));
    assert_eq!(late.status, Status::Failed, "{}", late.message);
    assert!(!t.w.events().iter().any(|e| e.event_type == "institution.decided"), "an expired answer is not a decision");
    while t.w.tick() <= asked + 6 {
        t.w.step().unwrap();
    }
    assert_eq!(t.w.state().rec("external_tasks", &question).unwrap().get("status"), Some(&s("expired")), "the appointment question expired at its deadline");
    assert_eq!(t.holder(&office), Value::Null);
    assert_eq!(answer(&mut t, &question, "k:late", m(vec![("individual", s("person:2"))])).status, Status::Failed, "an expired appointment answer fills nothing");
    assert_eq!(t.holder(&office), Value::Null);
    t.w.check_invariants().unwrap();

    // In time, the answer is the decision; the same result again is its receipt, another is a conflict.
    let mut t = T::new();
    guild(&mut t, vec![("appointment_procedure", s("external"))]);
    t.run("core:institution_decide", m(vec![("institution", s("inst:guild")), ("proposal", s("duel:feast")), ("procedure", s("external"))]));
    let (task, _) = t.task_of("institution_decision");
    assert_eq!(answer(&mut t, &task, "k:yes", m(vec![("outcome", s("accepted")), ("by", s("host"))])).status, Status::Completed);
    let decided = t.last("institution.decided");
    assert_eq!((decided.payload.get("proposal"), decided.payload.get("outcome")), (Some(&s("duel:feast")), Some(&s("accepted"))));
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("completed")));
    assert_eq!(answer(&mut t, &task, "k:yes", m(vec![("outcome", s("accepted")), ("by", s("host"))])).status, Status::Completed, "the same result again is answered by its receipt");
    let other = answer(&mut t, &task, "k:other", m(vec![("outcome", s("rejected"))]));
    assert_eq!((other.status, other.code), (Status::Failed, Some(ErrorCode::DuplicateConflict)), "a different result for a completed task is a conflict");
    // With late_results accept, an answer after the deadline is still the decision.
    let mut t = T::new();
    guild(&mut t, vec![("appointment_procedure", s("external"))]);
    let deadline = t.w.tick() + 2;
    t.run("core:institution_decide", m(vec![("institution", s("inst:guild")), ("proposal", s("duel:feast")), ("procedure", s("external")), ("expires_tick", deadline.into()), ("late_results", s("accept"))]));
    let (task, _) = t.task_of("institution_decision");
    t.w.step().unwrap();
    assert_eq!(t.w.tick(), deadline);
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("expired")));
    assert_eq!(answer(&mut t, &task, "k:late", m(vec![("outcome", s("rejected"))])).status, Status::Completed);
    assert_eq!(t.last("institution.decided").payload.get("outcome"), Some(&s("rejected")));
    // A task's permitted_result bounds what the host may answer.
    t.run("core:create_external_task", m(vec![("id", s("task:schema")), ("kind", s("duel:survey")), ("action_id", s("example:map")), ("participants", Value::List(vec![s("person:1")])), ("permitted_result", m(vec![("found", s("string"))])), ("expires_tick", (t.w.tick() + 5).into())]));
    let task_record = t.w.state().rec("external_tasks", "task:schema").unwrap();
    assert_eq!((task_record.get("action_id").cloned(), task_record.get("participants").cloned(), task_record.get("late_results").cloned()), (Some(s("example:map")), Some(Value::List(vec![s("person:1")])), Some(s("reject"))));
    assert_eq!(answer(&mut t, "task:schema", "k:s1", m(vec![("found", 3.into())])).status, Status::Failed, "a result of the wrong type");
    assert_eq!(answer(&mut t, "task:schema", "k:s2", m(vec![("found", s("well")), ("extra", s("x"))])).status, Status::Failed, "a result with a field that is not permitted");
    assert_eq!(t.w.state().rec("external_tasks", "task:schema").unwrap().get("status"), Some(&s("pending")));
    assert_eq!(answer(&mut t, "task:schema", "k:s3", m(vec![("found", s("well"))])).status, Status::Completed);
    t.w.check_invariants().unwrap();
}

/// ED-R02.T4: a checkpoint, a restore and a replay preserve a pending procedure, its participants, its deadline
/// and the outcome (spec 19.1: "The host may save and restore while a task is pending. The restored engine shall
/// expose the same task ID and state.").
#[test]
fn ed_r02_t4_checkpoint_restore_and_replay_preserve_a_pending_procedure_and_its_outcome() {
    let mut t = T::new();
    let office = guild(&mut t, vec![("appointment_procedure", s("external")), ("appointment_expires_ticks", 8.into())]);
    let asked = t.w.tick();
    t.run("core:institution_decide", m(vec![("institution", s("inst:guild")), ("proposal", s("duel:feast")), ("procedure", s("external")), ("expires_tick", (asked + 6).into())]));
    let (task, record) = t.task_of("institution_decision");
    let (question, question_record) = t.task_of("office_appointment");
    let checkpoint = t.w.export_checkpoint();
    let mut restored = World::restore(WorldConfig::new("institutions", 3), t.w.content().clone(), &checkpoint).unwrap();
    assert_eq!(restored.state_hash(), t.w.state_hash());
    let r = T { w: restored.clone(), n: 0 };
    let (rtask, rrecord) = r.task_of("institution_decision");
    assert_eq!((rtask, rrecord.get("participants").cloned(), rrecord.get("expires_tick").cloned(), rrecord.get("status").cloned()), (task.clone(), record.get("participants").cloned(), record.get("expires_tick").cloned(), Some(s("pending"))));
    let (_, rquestion) = r.task_of("office_appointment");
    assert_eq!(rquestion.get("expires_tick"), question_record.get("expires_tick"));
    let script = |w: &mut World| {
        for (n, (ty, p)) in [
            ("core:resolve_external_task", m(vec![("task", s(&task)), ("idempotency_key", s("k:1")), ("result", m(vec![("outcome", s("accepted"))]))])),
            ("core:resolve_external_task", m(vec![("task", s(&question)), ("idempotency_key", s("k:2")), ("result", m(vec![("individual", s("person:2"))]))])),
        ]
        .into_iter()
        .enumerate()
        {
            w.submit_command(&cmd(&format!("s{n}"), ty, p)).unwrap();
            w.step().unwrap();
        }
        for _ in 0..9 {
            w.step().unwrap();
        }
    };
    script(&mut t.w);
    script(&mut restored);
    assert_eq!((restored.state_hash(), restored.journal_hash()), (t.w.state_hash(), t.w.journal_hash()), "the restored world reaches the uninterrupted state");
    let log = t.w.command_log().to_vec();
    let replayed = World::replay(WorldConfig::new("institutions", 3), t.w.content().clone(), &log, t.w.tick()).unwrap();
    assert_eq!((replayed.state_hash(), replayed.journal_hash()), (t.w.state_hash(), t.w.journal_hash()), "the accepted commands reproduce the run");
    assert_eq!(t.holder(&office), s("person:2"));
    let decided = t.w.state().rec("external_tasks", &task).unwrap();
    assert_eq!((decided.get("status"), decided.get("result").and_then(|r| r.get("outcome"))), (Some(&s("completed")), Some(&s("accepted"))));
    t.w.check_invariants().unwrap();
}

/// Deactivation releases what the individual's open work held (spec 8.2 steps 2 and 4): a pending or an accepted
/// task and an open commitment give back their reservations.
#[test]
fn ed_r03_t2_t3_deactivation_and_terminal_commitments_release_reservations() {
    let mut t = T::new();
    t.run("core:create_individual", m(vec![("id", s("person:1")), ("display_name", s("One"))]));
    t.run("core:create_individual", m(vec![("id", s("person:2")), ("display_name", s("Two"))]));
    t.run("core:create_account", m(vec![("id", s("acct:1")), ("owner", s("person:1"))]));
    t.run("core:produce", m(vec![("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 8.into())]));
    let reserve = || Value::List(vec![m(vec![("account", s("acct:1")), ("resource", s("example:food")), ("quantity", 2.into())])]);
    t.run("core:create_external_task", m(vec![("id", s("task:pending")), ("kind", s("duel:errand")), ("subject", s("person:1")), ("reservations", reserve())]));
    t.run("core:create_external_task", m(vec![("id", s("task:accepted")), ("kind", s("duel:errand")), ("subject", s("person:1")), ("reservations", reserve())]));
    t.run("core:accept_external_task", m(vec![("task", s("task:accepted"))]));
    t.run("core:create_commitment", m(vec![("id", s("com:1")), ("debtor", s("person:1")), ("creditor", s("person:2")), ("resource", s("example:food")), ("quantity", 1.into()), ("reservations", reserve())]));
    let available = |t: &T| t.w.state().accounts["acct:1"].available("example:food");
    assert_eq!(available(&t), 2, "three holds of two");
    assert_eq!(t.run("core:deactivate_individual", m(vec![("individual", s("person:1"))])), Status::Completed);
    assert_eq!(available(&t), 8, "every hold is given back");
    for id in ["task:pending", "task:accepted"] {
        assert_eq!(t.w.state().rec("external_tasks", id).unwrap().get("status"), Some(&s("cancelled")), "{id}");
    }
    assert_eq!(t.w.state().rec("commitments", "com:1").unwrap().get("status"), Some(&s("cancelled")));
    assert_eq!(t.w.events().iter().filter(|e| e.event_type == "resource.released" && e.payload.get("quantity") == Some(&Value::Int(2))).count(), 3);
    t.w.check_invariants().unwrap();

    // A commitment's own reservations end with its terminal states.
    let mut t = T::new();
    for who in ["person:1", "person:2"] {
        t.run("core:create_individual", m(vec![("id", s(who)), ("display_name", s(who))]));
        t.run("core:create_account", m(vec![("id", s(&format!("acct:{who}"))), ("owner", s(who))]));
    }
    t.run("core:produce", m(vec![("account", s("acct:person:1")), ("resource", s("example:food")), ("quantity", 8.into())]));
    t.run("core:produce", m(vec![("account", s("acct:person:2")), ("resource", s("example:food")), ("quantity", 8.into())]));
    let held = m(vec![("account", s("acct:person:1")), ("resource", s("example:food")), ("quantity", 3.into())]);
    t.run("core:create_commitment", m(vec![("id", s("com:a")), ("debtor", s("person:1")), ("creditor", s("person:2")), ("resource", s("example:food")), ("quantity", 2.into()), ("reservations", Value::List(vec![held.clone()]))]));
    assert_eq!(t.w.state().accounts["acct:person:1"].available("example:food"), 5);
    t.run("core:transition_commitment", m(vec![("commitment", s("com:a")), ("to", s("accepted"))]));
    assert_eq!(t.w.state().accounts["acct:person:1"].available("example:food"), 5, "accepted keeps the hold");
    t.run("core:settle_commitment", m(vec![("commitment", s("com:a")), ("from_account", s("acct:person:1")), ("to_account", s("acct:person:2"))]));
    assert_eq!(t.w.state().accounts["acct:person:1"].available("example:food"), 6, "fulfilled: the hold is released after the transfer");
    t.run("core:create_commitment", m(vec![("id", s("com:b")), ("debtor", s("person:1")), ("creditor", s("person:2")), ("resource", s("example:food")), ("quantity", 1.into()), ("reservations", Value::List(vec![held.clone()]))]));
    t.run("core:transition_commitment", m(vec![("commitment", s("com:b")), ("to", s("cancelled"))]));
    assert_eq!(t.w.state().accounts["acct:person:1"].available("example:food"), 6, "cancelled: the hold is released");
    t.run("core:create_commitment", m(vec![("id", s("com:c")), ("debtor", s("person:1")), ("creditor", s("person:2")), ("resource", s("example:food")), ("quantity", 1.into()), ("due_tick", 1.into()), ("reservations", Value::List(vec![held]))]));
    t.w.step().unwrap();
    assert_eq!(t.w.state().rec("commitments", "com:c").unwrap().get("status"), Some(&s("expired")));
    assert_eq!(t.w.state().accounts["acct:person:1"].available("example:food"), 6, "expired: the hold is released");
    t.w.check_invariants().unwrap();
}

