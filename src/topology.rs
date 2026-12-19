use crate::state::State;
use nexus::provider::ProjectionPage;
use nexus::{
    topology, Observer, Result, TopologyConditions, TopologyLink, TopologyLocation, TopologyOpportunity,
    TopologyProximity, TopologyQuery, TopologyRoute, Value,
};
use std::collections::{BTreeMap, BTreeSet};

fn text(record: &Value, key: &str) -> String {
    record.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}
fn strings(record: &Value, key: &str) -> Vec<String> {
    record.get(key).and_then(Value::as_list).map(|l| l.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}
fn map(record: &Value, key: &str) -> BTreeMap<nexus::Text, Value> {
    record.get(key).and_then(Value::as_map).cloned().unwrap_or_default()
}
fn visible(record: &Value, observer: &Observer) -> bool {
    crate::domain::fact_readable(record, observer)
}
fn place<'a>(state: &'a State, id: &str, observer: &Observer) -> Option<&'a Value> {
    state.rec("places", id).filter(|p| visible(p, observer))
}
fn list_has(values: &[String], who: &str) -> bool {
    values.iter().any(|v| v == who || v == "*")
}
fn access_map(record: &Value, link: bool) -> BTreeMap<nexus::Text, Value> {
    if link {
        map(record, "access")
    } else {
        let policies = map(record, "policies");
        if policies.contains_key("access") { map(&Value::Map(policies.into()), "access") } else { policies }
    }
}
fn permits(state: &State, record: &Value, link: bool, who: Option<&str>) -> Option<bool> {
    let access = access_map(record, link);
    if access.is_empty() {
        return Some(true);
    }
    let get = |key: &str| access.get(key).and_then(Value::as_list).map(|l| l.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>()).unwrap_or_default();
    let allow = get("allow");
    let deny = get("deny");
    let required = get("required_capabilities");
    if list_has(&deny, "*") {
        return Some(false);
    }
    // Without a named actor, any restriction that depends on who asks leaves permission unknown.
    let Some(actor) = who else { return None };
    if list_has(&deny, actor) || (!allow.is_empty() && !list_has(&allow, actor)) {
        return Some(false);
    }
    if !required.is_empty() {
        let capabilities = state.rec("individuals", actor).map(|i| strings(i, "capabilities")).unwrap_or_default();
        if !required.iter().all(|c| capabilities.contains(c)) {
            return Some(false);
        }
    }
    Some(true)
}
fn link_permitted(state: &State, link: &Value, observer: &Observer, who: Option<&str>) -> bool {
    visible(link, observer)
        && place(state, &text(link, "from"), observer).is_some()
        && place(state, &text(link, "to"), observer).is_some()
        && permits(state, link, true, who) == Some(true)
        && permits(state, place(state, &text(link, "to"), observer).unwrap(), false, who) == Some(true)
}
fn location(state: &State, wanted: Option<String>, within: Option<String>, observer: &Observer) -> Vec<Value> {
    state.recs("places")
        .filter(|(id, p)| visible(p, observer) && wanted.as_deref().map_or(true, |x| x == *id) && within.as_deref().map_or(true, |w| p.get("parent").and_then(Value::as_str) == Some(w)))
        .map(|(id, p)| {
            let policies = map(p, "policies");
            let access = policies.get("access").and_then(Value::as_map).and_then(|a| a.get("allow")).and_then(Value::as_list).map(|l| l.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            let hazards = if p.get("hazards").is_some() { strings(p, "hazards") } else { strings(&Value::Map(policies.clone().into()), "hazards") };
            let affordances = if p.get("affordances").is_some() { strings(p, "affordances") } else { strings(&Value::Map(policies.clone().into()), "affordances") };
            TopologyLocation {
                id: id.to_string(),
                name: p.get("name").and_then(Value::as_str).map(str::to_string),
                place_type: p.get("place_type").and_then(Value::as_str).map(str::to_string),
                within: p.get("parent").and_then(Value::as_str).map(str::to_string),
                capacity: p.get("capacity").and_then(Value::as_int),
                affordances,
                access,
                hazards,
                tags: strings(p, "tags"),
                policies,
            }.to_value()
        })
        .collect()
}
fn connectivity(state: &State, from: Option<String>, to: Option<String>, who: Option<String>, observer: &Observer) -> Vec<Value> {
    state.recs("place_links")
        .filter(|(_, l)| {
            visible(l, observer)
                && from.as_deref().map_or(true, |f| text(l, "from") == f)
                && to.as_deref().map_or(true, |t| text(l, "to") == t)
                && permits(state, l, true, who.as_deref()) != Some(false)
                && place(state, &text(l, "from"), observer).is_some()
                && place(state, &text(l, "to"), observer).is_some()
        })
        .map(|(_, l)| {
            let available = l.get("available").and_then(Value::as_bool).unwrap_or(true);
            TopologyLink {
                from: text(l, "from"),
                to: text(l, "to"),
                cost: l.get("cost").and_then(Value::as_int).unwrap_or(1),
                available,
                distance: l.get("distance").and_then(Value::as_int),
                duration: l.get("duration").and_then(Value::as_int),
                risk: l.get("risk").and_then(Value::as_int),
                restriction: if available { None } else { Some("unavailable".into()) },
            }.to_value()
        })
        .collect()
}
fn route(state: &State, from: &str, to: &str, who: Option<&str>, observer: &Observer) -> Option<(i64, Vec<String>)> {
    let origin = place(state, from, observer)?;
    let destination = place(state, to, observer)?;
    if permits(state, origin, false, who) != Some(true) || permits(state, destination, false, who) != Some(true) {
        return None;
    }
    let mut best: BTreeMap<String, (i64, Vec<String>)> = BTreeMap::from([(from.to_string(), (0, vec![from.to_string()]))]);
    let mut open = BTreeSet::from([(0, vec![from.to_string()])]);
    while let Some((cost, path)) = open.pop_first() {
        let node = path.last().unwrap().clone();
        if best.get(&node) != Some(&(cost, path.clone())) { continue; }
        if node == to { return Some((cost, path)); }
        for (_, link) in state.recs_saying("place_links", "from", &node) {
            if !link.get("available").and_then(Value::as_bool).unwrap_or(true) || !link_permitted(state, link, observer, who) {
                continue;
            }
            let next = text(link, "to");
            if path.contains(&next) { continue; }
            // A route may not pass through a place whose policy refuses the traveller.
            if permits(state, place(state, &next, observer)?, false, who) != Some(true) { continue; }
            let mut next_path = path.clone();
            next_path.push(next.clone());
            let candidate = (cost + link.get("cost").and_then(Value::as_int).unwrap_or(1), next_path);
            if best.get(&next).map_or(true, |b| candidate < *b) {
                best.insert(next.clone(), candidate.clone());
                open.insert(candidate);
            }
        }
    }
    None
}
fn proximity(state: &State, origin: String, max_distance: Option<i64>, limit: Option<usize>, who: Option<String>, observer: &Observer) -> Vec<Value> {
    let mut items: Vec<_> = state.recs("places")
        .filter(|(id, _)| place(state, id, observer).is_some())
        .filter_map(|(id, _)| route(state, &origin, id, who.as_deref(), observer).map(|(distance, _)| TopologyProximity {
            location: id.to_string(), distance, unit: Some("link_cost".into()), duration: None, risk: None,
        }))
        .filter(|p| max_distance.map_or(true, |m| p.distance <= m))
        .collect();
    items.sort_by(|a, b| (a.distance, &a.location).cmp(&(b.distance, &b.location)));
    items.truncate(limit.unwrap_or(100_000));
    items.into_iter().map(|p| p.to_value()).collect()
}
fn conditions(state: &State, location: String, activity: Option<String>, who: Option<String>, observer: &Observer) -> Vec<Value> {
    let Some(p) = place(state, &location, observer) else { return vec![] };
    let policies = map(p, "policies");
    let conditions = if p.get("conditions").is_some() { map(p, "conditions") } else { map(&Value::Map(policies.clone().into()), "conditions") };
    let hazards = if p.get("hazards").is_some() { strings(p, "hazards") } else { strings(&Value::Map(policies.clone().into()), "hazards") };
    let policies = match activity {
        Some(activity) => policies.into_iter().filter(|(k, _)| *k == activity || *k == "access").collect(),
        None => policies,
    };
    vec![TopologyConditions { location, hazards, policies, conditions, permitted: permits(state, p, false, who.as_deref()) }.to_value()]
}
fn opportunities(state: &State, location: Option<String>, action: Option<String>, resource: Option<String>, who: Option<String>, observer: &Observer) -> Vec<Value> {
    let mut out = Vec::new();
    for (id, offer) in state.recs("offers") {
        let place_id = text(offer, "place");
        if !visible(offer, observer)
            || place(state, &place_id, observer).is_none()
            || permits(state, offer, true, who.as_deref()) != Some(true)
            || location.as_deref().map_or(false, |l| l != place_id)
            || action.as_deref().map_or(false, |a| Some(a) != offer.get("action").and_then(Value::as_str))
            || resource.as_deref().map_or(false, |r| Some(r) != offer.get("resource").and_then(Value::as_str))
        {
            continue;
        }
        let capacity = offer.get("capacity").and_then(Value::as_int);
        let taken = state.recs_saying("offer_slots", "offer", id).len() as i64;
        out.push(TopologyOpportunity {
            id: id.to_string(),
            location: place_id,
            available: offer.get("open").and_then(Value::as_bool).unwrap_or(true) && capacity.map_or(true, |c| taken < c),
            action: offer.get("action").and_then(Value::as_str).map(str::to_string),
            resource: offer.get("resource").and_then(Value::as_str).map(str::to_string),
            capacity,
            remaining: capacity.map(|c| (c - taken).max(0)),
            quantity: None,
            tags: strings(offer, "tags"),
        }.to_value());
    }
    let space = state.labels.read();
    for account in state.accounts.iter() {
        let owner = space.name(account.owner).to_string();
        if !observer.unrestricted && observer.id != owner { continue; }
        let Some(individual) = state.rec("individuals", &owner) else { continue };
        let place_id = text(individual, "place_id");
        if place_id.is_empty() || place(state, &place_id, observer).is_none() || location.as_deref().map_or(false, |l| l != place_id) {
            continue;
        }
        let mut held: Vec<nexus::Label> = account.lines.iter().filter(|l| l.balance.is_some()).map(|l| l.resource).collect();
        held.sort_by(|a, b| space.cmp_text(*a, *b));
        for held in held {
            let resource_id = &space.name(held).to_string();
            if resource.as_deref().map_or(false, |r| r != resource_id) { continue; }
            let available = account.available(held);
            out.push(TopologyOpportunity {
                id: format!("account:{}:{resource_id}", space.name(account.id)),
                location: place_id.clone(),
                available: available > 0,
                action: action.clone(),
                resource: Some(resource_id.clone()),
                capacity: None,
                remaining: None,
                quantity: Some(available),
                tags: vec!["resource".into()],
            }.to_value());
        }
    }
    out
}

pub fn query(state: &State, frontier: nexus::Frontier, q: TopologyQuery, observer: &Observer) -> Result<ProjectionPage> {
    let items = match q {
        TopologyQuery::Location { location: wanted, within } => location(state, wanted, within, observer),
        TopologyQuery::Connectivity { from, to, who } => connectivity(state, from, to, who, observer),
        TopologyQuery::Route { from, to, who } => route(state, &from, &to, who.as_deref(), observer)
            .map(|(cost, path)| vec![TopologyRoute { cost, path, distance: None, duration: None, risk: None, restriction: None }.to_value()])
            .unwrap_or_default(),
        TopologyQuery::Proximity { origin, max_distance, limit, who } => proximity(state, origin, max_distance, limit, who, observer),
        TopologyQuery::Conditions { location, activity, who } => conditions(state, location, activity, who, observer),
        TopologyQuery::Opportunities { location, action, resource, who } => opportunities(state, location, action, resource, who, observer),
    };
    Ok(ProjectionPage { frontier, items })
}

pub fn capabilities(society: bool) -> BTreeSet<String> {
    if society { topology::ALL.into_iter().map(str::to_string).collect() } else { BTreeSet::new() }
}
