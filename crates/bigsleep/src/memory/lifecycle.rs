//! Components can change shape. An old (component, field) always resolves directly
//! to its current owner. None of the structural operations can create new options.
use super::*;

pub(super) const ARCHIVE_DAYS: u64 = 90;
const DAY: u64 = 86_400;
type Routes = Map<String, Map<String, String>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Action {
    Split {
        component: String,
        fields: Set<String>,
        into: String,
    },
    Merge {
        component: String,
        other: String,
    },
    Archive {
        component: String,
    },
    Restore {
        component: String,
    },
}
impl Action {
    pub(super) fn ids(&self) -> Vec<String> {
        match self {
            Self::Split {
                component, into, ..
            } => vec![component.clone(), into.clone()],
            Self::Merge { component, other } => vec![component.clone(), other.clone()],
            Self::Archive { component } | Self::Restore { component } => vec![component.clone()],
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Lifecycle {
    pub(super) since: Map<String, u64>,
    pub(super) archived: Set<String>,
    pub(super) pinned: Set<String>,
    // Explicit projections for accessor IDs affected by a structural change.
    routes: Routes,
    events: Vec<Event>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Event {
    id: u64,
    at: u64,
    operation: Action,
    automatic: bool,
    evidence: Vec<String>,
    undo_of: Option<u64>,
    before: Vec<(Component, Map<String, String>)>,
    routes: Routes,
}
impl Event {
    fn public(&self) -> Value {
        json!({"revision":self.id,"at":self.at,"operation":self.operation,"automatic":self.automatic,
               "evidence":self.evidence,"undo_of":self.undo_of})
    }
}

impl Memory {
    pub(super) fn active(&self, id: &str) -> bool {
        self.components.contains_key(id) && !self.lifecycle.archived.contains(id)
    }
    pub(super) fn enabled(&self, id: &str) -> bool {
        self.active(id) && !self.paused.contains(id)
    }
    pub(super) fn visible_settings(&self) -> Settings {
        self.settings
            .iter()
            .filter(|(id, _)| self.active(id))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
    pub(super) fn last_structure(&self) -> Option<Value> {
        self.lifecycle.events.last().map(Event::public)
    }
    pub(super) fn events(&self) -> Vec<Value> {
        self.lifecycle.events.iter().map(Event::public).collect()
    }
    pub(super) fn projected(&self, id: &str) -> Result<(Map<String, String>, Set<String>)> {
        ensure!(
            !self.lifecycle.archived.contains(id),
            "Component archived. Use bigsleep restore {id}"
        );
        let mut options = self.settings.get(id).cloned().unwrap_or_default();
        let mut owners = Set::new();
        if self.active(id) {
            owners.insert(id.to_owned());
        }
        if let Some(routes) = self.lifecycle.routes.get(id) {
            for (field, owner) in routes {
                if !self.active(owner) {
                    continue;
                }
                let option = self
                    .settings
                    .get(owner)
                    .and_then(|s| s.get(field))
                    .context("Broken component reference")?;
                options.insert(field.clone(), option.clone());
                owners.insert(owner.clone());
            }
        }
        ensure!(!owners.is_empty(), "Unknown or archived component");
        Ok((options, owners))
    }
    pub(super) fn is_reserved(&self, id: &str) -> bool {
        self.components.contains_key(id) || self.lifecycle.routes.contains_key(id)
    }
    pub(super) fn forget(&mut self, id: &str) -> Result<()> {
        ensure!(
            !self
                .lifecycle
                .routes
                .values()
                .any(|map| map.values().any(|owner| owner == id))
                && !self.lifecycle.routes.contains_key(id),
            "Undo the structural changes referencing this component first"
        );
        self.lifecycle.archived.remove(id);
        self.lifecycle.pinned.remove(id);
        self.lifecycle.since.remove(id);
        // A later registration with the same name must not inherit a historical undo.
        self.lifecycle
            .events
            .retain(|e| !e.operation.ids().iter().any(|other| other == id));
        Ok(())
    }
    fn move_keys(&mut self, from: &str, to: &str, fields: &Set<String>) {
        for routes in self.lifecycle.routes.values_mut() {
            for (field, owner) in routes.iter_mut() {
                if owner == from && fields.contains(field) {
                    *owner = to.into();
                }
            }
        }
        let routes = self.lifecycle.routes.entry(from.into()).or_default();
        for field in fields {
            routes.insert(field.clone(), to.into());
        }
        self.lifecycle.routes.retain(|id, route| {
            route.retain(|_, owner| owner != id);
            !route.is_empty()
        });
    }
    fn split_fields(&mut self, id: &str, fields: &Set<String>, into: &str) -> Result<()> {
        // Reuse a prior split's ID only if its current projection is exactly the
        // requested partition. This permits a later split after a reversible merge.
        let same_projection = self.lifecycle.routes.get(into).is_some_and(|projection| {
            projection.len() == fields.len()
                && fields
                    .iter()
                    .all(|key| projection.get(key).is_some_and(|owner| owner == id))
        });
        ensure!(
            self.enabled(id)
                && token(into)
                && !self.components.contains_key(into)
                && (!self.is_reserved(into) || same_projection),
            "Unavailable component or destination"
        );
        ensure!(self.components.len() < 32, "Component limit reached");
        let parent = self.components.get_mut(id).unwrap();
        ensure!(
            !fields.is_empty()
                && fields.len() < parent.fields.len()
                && fields.iter().all(|k| parent.fields.contains_key(k)),
            "Select a nonempty proper subset of fields"
        );
        let mut child = parent.clone();
        child.id = into.into();
        child.fields.retain(|k, _| fields.contains(k));
        parent.fields.retain(|k, _| !fields.contains(k));
        let source = self.settings.get_mut(id).unwrap();
        let mut dest = Map::new();
        for k in fields {
            dest.insert(k.clone(), source.remove(k).context("Missing field")?);
        }
        self.settings.insert(into.into(), dest);
        self.components.insert(into.into(), child);
        self.move_keys(id, into, fields);
        Ok(())
    }
    fn merge_fields(&mut self, id: &str, other: &str) -> Result<()> {
        ensure!(
            id != other && self.enabled(id) && self.enabled(other),
            "Need two distinct active components"
        );
        let a = &self.components[id];
        let b = &self.components[other];
        let keys = |c: &Component| {
            c.keywords
                .iter()
                .map(|s| s.to_lowercase())
                .collect::<Set<_>>()
        };
        ensure!(
            a.project == b.project && a.hook == b.hook && keys(a) == keys(b),
            "Components must have identical project and trigger scope"
        );
        let fields = b.fields.keys().cloned().collect::<Set<_>>();
        for name in &fields {
            if let Some(existing) = a.fields.get(name) {
                ensure!(
                    existing == &b.fields[name]
                        && self.settings[id][name] == self.settings[other][name],
                    "Conflicting field {name}"
                );
            }
            if let Some(owner) = self.lifecycle.routes.get(id).and_then(|r| r.get(name)) {
                ensure!(
                    owner == other,
                    "Field name already belongs to a split component"
                );
            }
        }
        let b = self.components.remove(other).unwrap();
        let a = self.components.get_mut(id).unwrap();
        if a.description != b.description {
            a.description = format!("{} {}", a.description, b.description);
        }
        a.fields.extend(b.fields);
        a.validate()?;
        let incoming = self.settings.remove(other).unwrap();
        self.settings.get_mut(id).unwrap().extend(incoming);
        self.move_keys(other, id, &fields);
        self.lifecycle.since.remove(other);
        Ok(())
    }
    // Caller owns the registry transaction. All validation failures abort it.
    pub(super) fn restructure(
        &mut self,
        action: Action,
        automatic: bool,
        evidence: Vec<String>,
    ) -> Result<Value> {
        let ids = action.ids();
        ensure!(
            !ids.iter().any(|id| self.lifecycle.pinned.contains(id)),
            "Unpin the component first"
        );
        let moves_fields = matches!(action, Action::Split { .. } | Action::Merge { .. });
        let before = ids
            .iter()
            .filter(|_| moves_fields)
            .filter_map(|id| {
                self.components
                    .get(id)
                    .map(|c| (c.clone(), self.settings[id].clone()))
            })
            .collect();
        let routes = if moves_fields {
            self.lifecycle.routes.clone()
        } else {
            Map::new()
        };
        match &action {
            Action::Split {
                component,
                fields,
                into,
            } => self.split_fields(component, fields, into)?,
            Action::Merge { component, other } => self.merge_fields(component, other)?,
            Action::Archive { component } => {
                ensure!(
                    self.enabled(component),
                    "Only active, unpaused components can be archived"
                );
                self.lifecycle.archived.insert(component.clone());
            }
            Action::Restore { component } => {
                ensure!(
                    self.lifecycle.archived.remove(component),
                    "Component is not archived"
                );
            }
        }
        let at = now();
        for id in ids {
            if self.active(&id) {
                self.lifecycle.since.insert(id, at);
            }
        }
        let event = Event {
            id: self.version + 1,
            at,
            operation: action,
            automatic,
            evidence,
            undo_of: None,
            before,
            routes,
        };
        let summary = event.public();
        self.lifecycle.events.push(event);
        Ok(summary)
    }

    pub(super) fn undo_structure(&mut self, rev: u64) -> Result<Option<Value>> {
        let Some(event) = self.lifecycle.events.iter().find(|e| e.id == rev).cloned() else {
            return Ok(None);
        };
        let undone: Set<_> = self
            .lifecycle
            .events
            .iter()
            .filter_map(|e| e.undo_of)
            .collect();
        ensure!(
            event.undo_of.is_none() && !undone.contains(&rev),
            "Already undone"
        );
        let ids = event.operation.ids();
        let changes_routes = matches!(event.operation, Action::Split { .. } | Action::Merge { .. });
        for next in self
            .lifecycle
            .events
            .iter()
            .filter(|e| e.id > rev && e.undo_of.is_none() && !undone.contains(&e.id))
        {
            ensure!(
                !(next.operation.ids().iter().any(|id| ids.contains(id))
                    || (changes_routes
                        && matches!(next.operation, Action::Split { .. } | Action::Merge { .. }))),
                "Undo newer structural changes first"
            );
        }
        let reverted: Set<_> = self.revisions.iter().filter_map(|r| r.undo_of).collect();
        ensure!(
            !self.revisions.iter().any(|r| r.id > rev
                && r.undo_of.is_none()
                && !reverted.contains(&r.id)
                && r.changes.iter().any(|c| ids.contains(&c.component))),
            "Undo newer settings first"
        );
        ensure!(
            self.components.len() + event.before.len()
                <= 32
                    + ids
                        .iter()
                        .filter(|id| self.components.contains_key(*id))
                        .count(),
            "Component limit reached"
        );
        let at = now();
        if changes_routes {
            self.lifecycle.routes = event.routes;
            for id in &ids {
                self.components.remove(id);
                self.settings.remove(id);
                self.lifecycle.since.remove(id);
                self.lifecycle.pinned.remove(id);
                self.paused.remove(id);
            }
            for (c, values) in event.before {
                self.settings.insert(c.id.clone(), values);
                self.components.insert(c.id.clone(), c);
            }
        }
        for id in &ids {
            if self.components.contains_key(id) {
                if matches!(event.operation, Action::Restore { .. }) {
                    self.lifecycle.archived.insert(id.clone());
                } else {
                    self.lifecycle.archived.remove(id);
                    if event.automatic {
                        self.lifecycle.pinned.insert(id.clone());
                    }
                }
                self.lifecycle.since.insert(id.clone(), at);
            }
        }
        let undo = Event {
            id: self.version + 1,
            at,
            operation: event.operation,
            automatic: false,
            evidence: vec![],
            undo_of: Some(rev),
            before: vec![],
            routes: Map::new(),
        };
        let result = undo.public();
        self.lifecycle.events.push(undo);
        Ok(Some(result))
    }

    pub(super) fn newer_structure(&self, id: &str, revision: u64) -> bool {
        let undone: Set<_> = self
            .lifecycle
            .events
            .iter()
            .filter_map(|e| e.undo_of)
            .collect();
        self.lifecycle.events.iter().any(|e| {
            e.id > revision
                && e.undo_of.is_none()
                && !undone.contains(&e.id)
                && matches!(e.operation, Action::Split { .. } | Action::Merge { .. })
                && e.operation.ids().iter().any(|item| item == id)
        })
    }

    fn last_activity(&self, id: &str, seen: &Map<String, u64>, at: u64) -> u64 {
        let recent = self
            .revisions
            .iter()
            .rev()
            .find(|r| r.changes.iter().any(|c| c.component == id))
            .map_or(0, |r| r.at);
        self.lifecycle
            .since
            .get(id)
            .copied()
            .unwrap_or(at)
            .max(seen.get(id).copied().unwrap_or_default())
            .max(recent)
    }
    fn idle(&self, seen: &Map<String, u64>, at: u64) -> Vec<String> {
        self.components
            .keys()
            .filter(|id| {
                self.enabled(id)
                    && !self.lifecycle.pinned.contains(*id)
                    && at.saturating_sub(self.last_activity(id, seen, at)) >= ARCHIVE_DAYS * DAY
            })
            .cloned()
            .collect()
    }
    pub(super) fn activity(&self, seen: &Map<String, u64>) -> Value {
        let at = now();
        let entries: Map<_, _> = self
            .components
            .keys()
            .map(|id| {
                (
                    id,
                    json!({
                        "tracking_since":self.lifecycle.since.get(id),"last_used":seen.get(id),
                        "idle_days":at.saturating_sub(self.last_activity(id,seen,at))/DAY
                    }),
                )
            })
            .collect();
        json!({"archive_after_days":ARCHIVE_DAYS,"components":entries,"eligible":self.idle(seen,at)})
    }
}

// Runs even when the sampling window contains no new messages. Do not hold a
// registry lock while the model is running. Recheck activity under its writer lock.
pub(super) fn maintenance(root: &Path, dry: bool, scheduled: bool) -> Result<Value> {
    let m = load(root)?;
    if scheduled && m.sources.is_empty() {
        return Ok(json!({"status":"inactive"}));
    }
    let seen = usage::read(root)?;
    let at = now();
    let eligible = m.idle(&seen, at);
    if dry
        || (eligible.is_empty()
            && m.components
                .keys()
                .all(|id| m.lifecycle.since.contains_key(id)))
    {
        return Ok(json!({"eligible":eligible,"archived":[]}));
    }
    let _activity = service::lock(&root.join("usage.lock"))?;
    update(root, |state| {
        ensure!(
            state.version == m.version,
            "Registry changed. Retry maintenance."
        );
        for id in state.components.keys() {
            state.lifecycle.since.entry(id.clone()).or_insert(at);
        }
        let recent = usage::read(root)?;
        let mut archived = vec![];
        for id in state.idle(&recent, at) {
            if !archived.is_empty() {
                state.version += 1;
            }
            archived.push(state.restructure(Action::Archive { component: id }, true, vec![])?);
        }
        Ok(json!({"eligible":eligible,"archived":archived}))
    })
}

// The analyst describes a partition or a pair of IDs, never a new manifest.
// The runtime derives every destination and tests the operation against a clone.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    action: String,
    component: String,
    other: String,
    fields: Vec<String>,
    evidence: Vec<String>,
}
#[derive(Debug, Serialize)]
pub(super) struct Suggestion {
    pub(super) operation: Action,
    pub(super) evidence: Vec<String>,
}

pub(super) fn candidate(m: &Memory, rows: &[Value], answer: &Value) -> Option<Suggestion> {
    let [item] = answer["structure"].as_array()?.as_slice() else {
        return None;
    };
    let p: Proposal = serde_json::from_value(item.clone()).ok()?;
    let component = m.components.get(&p.component)?;
    let action = match p.action.as_str() {
        "split" if p.other.is_empty() && !p.fields.is_empty() => {
            let fields: Set<_> = p.fields.iter().cloned().collect();
            if fields.len() != p.fields.len()
                || fields.len() >= component.fields.len()
                || !fields.iter().all(|k| component.fields.contains_key(k))
            {
                return None;
            }
            // Both passes must agree on which fields leave the original ID.
            let mut into = format!("{}-{}", component.id, fields.first()?);
            if into.len() > 48 {
                into = format!(
                    "{}-{}",
                    &component.id[..component.id.len().min(32)],
                    &crate::store::sha(&into)[..12]
                );
            }
            Action::Split {
                component: p.component,
                fields,
                into,
            }
        }
        "merge" if p.fields.is_empty() && !p.other.is_empty() => {
            let mut pair = [p.component, p.other];
            pair.sort();
            let [component, other] = pair;
            Action::Merge { component, other }
        }
        _ => return None,
    };
    let ids = action.ids();
    let last = m
        .lifecycle
        .events
        .iter()
        .rev()
        .find(|e| e.operation.ids().iter().any(|k| ids.contains(k)))
        .map_or(0, |e| e.at);
    if now().saturating_sub(last) < 30 * DAY || !(3..=8).contains(&p.evidence.len()) {
        return None;
    }
    let evidence: Vec<_> = rows
        .iter()
        .filter(|r| p.evidence.iter().any(|id| r["id"] == *id))
        .collect();
    if evidence.len() != p.evidence.len() {
        return None;
    }
    let mut texts = Set::new();
    let mut threads = Set::new();
    let mut times = Set::new();
    for row in evidence {
        let time = row["time"].as_u64()?;
        if time <= last {
            return None;
        }
        times.insert(time);
        texts.insert(row["text"].as_str()?.trim().to_lowercase());
        threads.insert(row["thread"].as_str()?);
        if let Some(project) = &component.project {
            if !rows.iter().any(|r| {
                r["thread"] == row["thread"]
                    && r["text"]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase().contains(project))
            }) {
                return None;
            }
        }
    }
    if texts.len() < 3
        || *times.last()? <= m.watermark
        || (threads.len() < 2 && times.last()?.abs_diff(*times.first()?) < 1800)
    {
        return None;
    }
    let mut probe = m.clone();
    probe.restructure(action.clone(), true, vec![]).ok()?;
    Some(Suggestion {
        operation: action,
        evidence: p.evidence,
    })
}
