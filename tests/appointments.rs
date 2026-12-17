//! Filling an office by the institution's procedure (spec 10.3, 10.5; ARCHITECTURE.md, "specified and not built":
//! "Filling an office by the institution's procedure: a vote, or the host deciding").
//!
//! An office names its appointment procedure in `appointment_procedure` (its own, else its institution's
//! charter's, else `automatic` when `auto_appoint` is set). At the next decision phase (spec 10.3) the engine applies it. The choice of who fills
//! the office is a message with a fixed-order default and no formula (AGENTS.md rule 3, decision D5): the engine
//! computes the eligible candidates in identifier order; `automatic` takes the first (the default); any other
//! procedure puts the question to the host or a decision provider as an external task (spec 10.5 External, spec 19),
//! answered with the existing `core:resolve_external_task`. A vote is the host's way of answering: the vote
//! procedures are frozen (D4) and are not touched here.

use edict::*;
use nexus::{Intent, Observer, Provider, Status, Tick, Value};
use std::collections::BTreeMap;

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
    fn new(hook: Option<Box<dyn DecisionHook>>) -> T {
        let mut c = Content::new();
        c.add_resource("example:food").unwrap();
        let mut w = World::create(WorldConfig::new("appointments", 3), c).unwrap();
        if let Some(h) = hook {
            w.set_decision_hook(h);
        }
        T { w, n: 0 }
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

    fn last(&self, ty: &str) -> &nexus::Event {
        self.w.events().iter().rev().find(|e| e.event_type == ty).unwrap_or_else(|| panic!("no {ty} event"))
    }

    fn office(&self, id: &str) -> Value {
        self.w.state().rec("offices", id).unwrap().clone()
    }

    fn holder(&self, id: &str) -> Value {
        self.office(id).get("holder").unwrap().clone()
    }

    fn appointment_of(&self, office: &str, individual: &str) -> Value {
        self.w.state().recs("appointments").map(|(_, a)| a.clone()).find(|a| a.get("office") == Some(&s(office)) && a.get("individual") == Some(&s(individual))).expect("appointment record")
    }

    /// The one appointment question open for `office`, if any.
    fn question(&self, office: &str) -> Option<Value> {
        self.w.read_pending_tasks(None).into_iter().find(|t| t.get("kind") == Some(&s("office_appointment")) && t.get("subject") == Some(&s(office)))
    }

    fn questions(&self, office: &str) -> Vec<Value> {
        self.w.state().recs("external_tasks").filter(|(_, t)| t.get("kind") == Some(&s("office_appointment")) && t.get("subject") == Some(&s(office))).map(|(_, t)| t.clone()).collect()
    }
}

/// An institution of three members, one without the `lead` capability, and an office that requires it.
fn guild(t: &mut T, office_params: Vec<(&'static str, Value)>) -> String {
    for (who, caps) in [("person:1", true), ("person:2", true), ("person:3", false)] {
        let mut p = vec![("id", s(who)), ("display_name", s(who))];
        if caps {
            p.push(("capabilities", Value::List(vec![s("lead")])));
        }
        t.submit("core:create_individual", Value::map(p));
    }
    let charter = Value::map([("decision_procedure", s("majority")), ("delegate_office", s("office:master"))]);
    t.submit("core:create_institution", Value::map([("id", s("inst:guild")), ("name", s("Guild")), ("charter", charter)]));
    for who in ["person:1", "person:2", "person:3"] {
        t.submit("core:add_member", Value::map([("institution", s("inst:guild")), ("individual", s(who))]));
    }
    let mut p: Vec<(&str, Value)> = vec![("id", s("office:master")), ("institution", s("inst:guild")), ("title", s("Master")), ("required_capabilities", Value::List(vec![s("lead")]))];
    p.extend(office_params);
    t.submit("core:create_office", Value::map(p));
    t.w.step().unwrap();
    "office:master".into()
}

/// Spec 10.3: an office defines its appointment procedure. `automatic` is the fixed-order default (D5): the
/// first eligible candidate in identifier order, as before. The appointment records the procedure and the event
/// that authorised it.
#[test]
fn an_office_names_its_procedure_and_automatic_is_the_fixed_order_default() {
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("appointment_procedure", s("automatic"))]);
    assert_eq!(t.office(&office).get("appointment_procedure"), Some(&s("automatic")));
    assert_eq!(t.holder(&office), s("person:1"), "the first eligible member by identifier");
    let filled = t.last("office.filled");
    assert_eq!(filled.tick, 1, "applied at the decision phase of the tick the office was created in");
    assert_eq!((filled.payload.get("office"), filled.payload.get("individual"), filled.payload.get("appointment_procedure")), (Some(&s(&office)), Some(&s("person:1")), Some(&s("automatic"))));
    let created = t.w.events().iter().find(|e| e.event_type == "office.created").unwrap();
    assert_eq!(filled.cause_event_ids, vec![created.event_id.clone()], "the appointment is authorised by the event that made the office vacant");
    let a = t.appointment_of(&office, "person:1");
    assert_eq!((a.get("appointment_procedure"), a.get("authorised_by")), (Some(&s("automatic")), Some(&s(&created.event_id))));
    // The shorthand of earlier content still means the same procedure.
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("auto_appoint", true.into())]);
    assert_eq!((t.office(&office).get("appointment_procedure"), t.holder(&office)), (Some(&s("automatic")), s("person:1")));
    // An institution's charter gives its offices their procedure (spec 10.1: appointment rules).
    let mut t = T::new(None);
    let office = guild(&mut t, vec![]);
    assert_eq!(t.office(&office).get("appointment_procedure"), Some(&Value::Null), "no procedure: the host appoints by command, as before");
    assert_eq!(t.holder(&office), Value::Null);
    assert!(t.questions(&office).is_empty(), "and nothing is asked");
    let mut t = T::new(None);
    t.w.submit_command(&cmd("i", "core:create_institution", Value::map([("id", s("inst:council")), ("name", s("c")), ("charter", Value::map([("appointment_procedure", s("external"))]))]))).unwrap();
    t.w.submit_command(&cmd("o", "core:create_office", Value::map([("id", s("office:chair")), ("institution", s("inst:council")), ("title", s("chair"))]))).unwrap();
    t.w.step().unwrap();
    assert_eq!(t.office("office:chair").get("appointment_procedure"), Some(&s("external")), "from the charter");
    assert_eq!(t.office("office:chair").get("holder"), Some(&Value::Null), "external is not automatic: nobody is chosen by the engine");
    t.w.check_invariants().unwrap();
}

/// Spec 10.3 and 10.5: a vacancy under a procedure the engine does not run itself is put as a question at the next
/// decision phase: the eligible candidates in fixed order, as an external task the host or a decision provider
/// answers. It is asked once per vacancy, and never when no candidate exists (AT-11).
#[test]
fn a_vacancy_is_put_to_the_institutions_procedure_as_a_question_with_candidates_in_order() {
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("appointment_procedure", s("majority"))]);
    assert_eq!(t.holder(&office), Value::Null, "a vote fills nothing until it is held");
    let q = t.question(&office).expect("the question is open");
    assert_eq!(q.get("status"), Some(&s("pending")));
    let request = q.get("request").unwrap();
    assert_eq!(request.get("office"), Some(&s(&office)));
    assert_eq!(request.get("institution"), Some(&s("inst:guild")));
    assert_eq!(request.get("appointment_procedure"), Some(&s("majority")));
    assert_eq!(request.get("candidates"), Some(&Value::List(vec![s("person:1"), s("person:2")])), "eligible members in identifier order; the one without the capability is not a candidate");
    let created = t.w.events().iter().find(|e| e.event_type == "office.created").unwrap();
    assert_eq!(t.last("task.created").cause_event_ids, vec![created.event_id.clone()], "the question is caused by the event that made the office vacant");
    let listed = t.w.query(&Value::map([("kind", s("pending_tasks"))]), &Observer::unrestricted("host")).unwrap().items;
    assert!(listed.iter().any(|x| x.get("id") == q.get("id")), "the host reads it with the other pending tasks");
    // Asked once per vacancy, across a checkpoint too: the question and the vacancy are committed state.
    let cfg = WorldConfig::new("appointments", 3);
    let restored = World::restore(cfg, t.w.content().clone(), &t.w.export_checkpoint()).unwrap();
    let mut w = restored;
    for _ in 0..3 {
        w.step().unwrap();
    }
    assert_eq!(w.state().recs("external_tasks").filter(|(_, x)| x.get("kind") == Some(&s("office_appointment"))).count(), 1);
    assert_eq!(w.state().rec("offices", &office).unwrap().get("holder"), Some(&Value::Null));
    w.check_invariants().unwrap();
    t.w.step().unwrap();
    t.w.step().unwrap();
    assert_eq!(t.questions(&office).len(), 1);
    assert_eq!(t.holder(&office), Value::Null);

    // An answer that is nobody: the office stays vacant and the question is closed (the host may also close it with
    // core:cancel_external_task).
    let task = t.questions(&office)[0].get("id").unwrap().as_str().unwrap().to_string();
    assert_eq!(t.run("core:resolve_external_task", Value::map([("task", s(&task)), ("idempotency_key", s("nobody")), ("result", Value::Null)])), Status::Completed);
    assert_eq!(t.holder(&office), Value::Null);

    // AT-11: no candidate when the vacancy reaches its decision phase: no question, office vacant, nobody created.
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("auto_appoint", true.into())]);
    assert_eq!(t.holder(&office), s("person:1"));
    let deactivate = |t: &mut T, who: &str| t.run("core:deactivate_individual", Value::map([("individual", s(who))]));
    assert_eq!(deactivate(&mut t, "person:1"), Status::Completed);
    assert_eq!(t.holder(&office), s("person:2"), "the next candidate fills it");
    assert_eq!(deactivate(&mut t, "person:2"), Status::Completed);
    assert_eq!(t.holder(&office), Value::Null, "no valid candidate: left vacant");
    assert_eq!(t.w.state().recs("individuals").count(), 3, "and no individual was created to fill it");
    t.w.step().unwrap();
    assert_eq!(t.holder(&office), Value::Null);
    t.w.check_invariants().unwrap();
}

/// A vote is the host's way of answering: the vote procedures are untouched; the host records the vote with
/// `core:institution_decide` and answers the question with its outcome, naming the `institution.decided`
/// event as the cause. The office is filled, and the appointment records what authorised it.
#[test]
fn the_host_answers_with_a_vote_and_the_office_is_filled_with_the_authorising_event() {
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("appointment_procedure", s("majority"))]);
    let q = t.question(&office).unwrap();
    let task = q.get("id").unwrap().as_str().unwrap().to_string();
    let votes = Value::map([("person:1", s("no")), ("person:2", s("yes")), ("person:3", s("yes"))]);
    assert_eq!(t.run("core:institution_decide", Value::map([("institution", s("inst:guild")), ("proposal", s("appoint person:2")), ("votes", votes)])), Status::Completed);
    let decided = t.last("institution.decided").event_id.clone();
    assert_eq!(t.holder(&office), Value::Null, "the vote alone fills nothing (the procedures are frozen)");
    let answer = |individual: &str, cause: &str| Value::map([("task", s(&task)), ("idempotency_key", s("vote:1")), ("result", Value::map([("individual", s(individual))])), ("cause_event_id", s(cause))]);
    assert_eq!(t.run("core:resolve_external_task", answer("person:3", &decided)), Status::Failed, "an answer outside the candidates is refused");
    assert_eq!(t.question(&office).unwrap().get("status"), Some(&s("pending")), "and the question stays open");
    assert_eq!(t.run("core:resolve_external_task", answer("person:2", &decided)), Status::Completed);
    assert_eq!(t.holder(&office), s("person:2"));
    let filled = t.last("office.filled");
    assert_eq!((filled.payload.get("individual"), filled.payload.get("appointment_procedure")), (Some(&s("person:2")), Some(&s("majority"))));
    assert_eq!(filled.cause_event_ids, vec![decided.clone()], "the appointment is caused by the vote's outcome");
    let a = t.appointment_of(&office, "person:2");
    assert_eq!((a.get("appointment_procedure"), a.get("authorised_by")), (Some(&s("majority")), Some(&s(&decided))));
    assert_eq!(t.question(&office), None, "answered: no longer pending");
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("completed")));
    // A different answer for the resolved question is a conflict (spec 19.1).
    let other = Value::map([("task", s(&task)), ("idempotency_key", s("vote:2")), ("result", Value::map([("individual", s("person:1"))]))]);
    assert_eq!(t.run("core:resolve_external_task", other), Status::Failed);
    assert_eq!(t.holder(&office), s("person:2"));
    t.w.check_invariants().unwrap();
}

/// A declined question leaves the office vacant and is not asked again for that vacancy. A host may fill the
/// office by command, which closes an open question; a later vacancy is a new question, caused by the vacation.
#[test]
fn a_declined_question_leaves_the_office_vacant_until_it_is_vacated_again() {
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("appointment_procedure", s("external"))]);
    let task = t.question(&office).unwrap().get("id").unwrap().as_str().unwrap().to_string();
    let decline = Value::map([("task", s(&task)), ("idempotency_key", s("host:1")), ("result", Value::Map(BTreeMap::new().into()))]);
    assert_eq!(t.run("core:resolve_external_task", decline), Status::Completed);
    assert_eq!(t.holder(&office), Value::Null, "declined: the office stays vacant");
    assert_eq!(t.last("task.resolved").payload.get("id"), Some(&s(&task)));
    for _ in 0..3 {
        t.w.step().unwrap();
    }
    assert_eq!(t.questions(&office).len(), 1, "not asked again for the same vacancy");

    // The host decides by hand instead: the open question of another office is closed by the appointment.
    let mut t = T::new(None);
    let office = guild(&mut t, vec![("appointment_procedure", s("external"))]);
    let task = t.question(&office).unwrap().get("id").unwrap().as_str().unwrap().to_string();
    let p = Value::map([("office", s(&office)), ("individual", s("person:2"))]);
    let mut m: BTreeMap<nexus::Text, Value> = p.as_map().unwrap().clone();
    let created = t.w.events().iter().find(|e| e.event_type == "office.created").unwrap().event_id.clone();
    m.insert("cause_event_id".into(), s(&created));
    assert_eq!(t.run("core:appoint", Value::Map(m.into())), Status::Completed);
    assert_eq!(t.holder(&office), s("person:2"));
    assert_eq!(t.w.state().rec("external_tasks", &task).unwrap().get("status"), Some(&s("cancelled")), "the open question is closed");
    assert_eq!(t.appointment_of(&office, "person:2").get("authorised_by"), Some(&s(&created)), "a command's cause authorises the appointment");
    assert!(t.w.events().iter().any(|e| e.event_type == "task.cancelled" && e.subject_ids.contains(&task)), "and said so");
    let resolve_now = Value::map([("task", s(&task)), ("idempotency_key", s("late")), ("result", Value::map([("individual", s("person:1"))]))]);
    assert_eq!(t.run("core:resolve_external_task", resolve_now), Status::Failed, "a closed question cannot be answered");

    // A vote to remove: the host vacates the office on the strength of a decision, naming it.
    let votes = Value::map([("person:1", s("yes")), ("person:2", s("no")), ("person:3", s("yes"))]);
    assert_eq!(t.run("core:institution_decide", Value::map([("institution", s("inst:guild")), ("proposal", s("remove the master")), ("votes", votes)])), Status::Completed);
    let decided = t.last("institution.decided").event_id.clone();
    assert_eq!(t.run("core:vacate_office", Value::map([("office", s(&office)), ("cause_event_id", s(&decided))])), Status::Completed);
    let vacated = t.last("office.vacated");
    assert_eq!(vacated.cause_event_ids, vec![decided.clone()]);
    assert_eq!(t.holder(&office), Value::Null);
    let q = t.question(&office).expect("a new vacancy is a new question");
    assert_ne!(q.get("id"), Some(&s(&task)));
    assert_eq!(t.last("task.created").cause_event_ids, vec![vacated.event_id.clone()], "caused by the vacation");
    t.w.check_invariants().unwrap();
}

/// Any decision provider can answer: one at phase 6 reads the open question through the contract and returns the
/// answer as an intent, resolved in the same tick.
#[derive(Clone)]
struct AnswerQuestions {
    pick: usize,
    seen: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
}

impl DecisionHook for AnswerQuestions {
    fn collect(&mut self, view: &dyn Provider, observer: &nexus::Observer, tick: Tick, _budget: usize) -> nexus::Result<Vec<AutonomousIntent>> {
        let tasks = view.query_at(None, &Value::map([("kind", s("pending_tasks"))]), observer)?;
        self.seen.borrow_mut().extend(tasks.items.iter().cloned());
        let mut out = Vec::new();
        for t in tasks.items.iter().filter(|t| t.get("kind") == Some(&s("office_appointment"))) {
            let candidates = t.get("request").and_then(|r| r.get("candidates")).and_then(Value::as_list).unwrap().to_vec();
            if let Some(chosen) = candidates.get(self.pick) {
                out.push(AutonomousIntent {
                    intent_id: format!("answer:{tick}:{}", t.get("id").unwrap().as_str().unwrap()),
                    actor_id: t.get("request").and_then(|r| r.get("institution")).and_then(Value::as_str).unwrap().to_string(),
                    action_id: "core:resolve_external_task".into(),
                    parameters: Value::map([("task", t.get("id").unwrap().clone()), ("idempotency_key", s("provider")), ("result", Value::map([("individual", chosen.clone())]))]),
                    priority: 0,
                    due_tick: tick,
                });
            }
        }
        Ok(out)
    }
    fn boxed_clone(&self) -> Box<dyn DecisionHook> {
        Box::new(self.clone())
    }
}

#[test]
fn a_decision_provider_answers_the_question_through_the_phase_6_hook_in_the_same_tick() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut t = T::new(Some(Box::new(AnswerQuestions { pick: 1, seen: seen.clone() })));
    let office = guild(&mut t, vec![("appointment_procedure", s("delegated"))]);
    assert_eq!(t.holder(&office), s("person:2"), "the provider chose the second candidate, in the tick the question was asked; receipt: {:?}", t.w.command_status(&format!("answer:1:{}", t.questions(&office)[0].get("id").unwrap().as_str().unwrap())));
    assert_eq!(t.last("office.filled").tick, 1);
    let answered = format!("answer:1:{}", t.questions(&office)[0].get("id").unwrap().as_str().unwrap());
    assert_eq!(t.w.command_status(&answered).unwrap().status, Status::Completed, "every intent leaves a receipt");
    assert!(seen.borrow().iter().any(|t| t.get("kind") == Some(&s("office_appointment"))), "read through the contract");
    assert_eq!(t.appointment_of(&office, "person:2").get("appointment_procedure"), Some(&s("delegated")));
    t.w.check_invariants().unwrap();
}
