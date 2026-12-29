use std::collections::HashMap;

use super::{ActivityEntry, ActivityLevel, activity_entry, coalesce_activity};
use crate::{EventKind, GraphEffect, GraphEvent, RunFinishedStatus};

#[derive(Default)]
pub struct ActivityLog {
    entries: Vec<ActivityEntry>,
    groups: Vec<Group>,
    owners: HashMap<(String, String), usize>,
    calls: HashMap<(String, String), usize>,
    progress: Option<Progress>,
}

struct Group {
    index: usize,
    children: Vec<usize>,
    step: Option<StepSummary>,
}

#[derive(Clone, Copy)]
pub struct StepSummary {
    pub running: bool,
    pub cancelled: bool,
    pub pending: usize,
    pub duration_ms: Option<u64>,
    pub count: usize,
}

pub struct ActivityRow {
    pub index: usize,
    pub nested: bool,
    pub step: Option<StepSummary>,
}

struct Progress {
    run: String,
    parent: String,
    prompt: String,
    kind: String,
}

impl ActivityLog {
    pub fn entries(&self) -> &[ActivityEntry] {
        &self.entries
    }

    pub fn entries_mut(&mut self) -> &mut [ActivityEntry] {
        &mut self.entries
    }

    pub fn parent(&self, index: usize) -> Option<usize> {
        self.groups
            .iter()
            .find(|group| group.children.contains(&index))
            .map(|group| group.index)
    }

    pub fn rows(&self, detailed: bool) -> Vec<ActivityRow> {
        if detailed {
            return (0..self.entries.len())
                .map(|index| ActivityRow {
                    index,
                    nested: false,
                    step: None,
                })
                .collect();
        }
        let mut rows = Vec::with_capacity(self.groups.len());
        for group in &self.groups {
            let entry = &self.entries[group.index];
            rows.push(ActivityRow {
                index: group.index,
                nested: false,
                step: group.step,
            });
            if !entry.collapsed {
                rows.extend(group.children.iter().map(|&index| ActivityRow {
                    index,
                    nested: true,
                    step: None,
                }));
            }
        }
        rows
    }

    pub fn push(&mut self, entry: ActivityEntry) {
        self.progress = None;
        self.insert(entry, None, true);
    }

    pub fn finish(&mut self, status: RunFinishedStatus) {
        self.progress = None;
        self.owners.clear();
        self.calls.clear();
        for group in &mut self.groups {
            if let Some(step) = &mut group.step
                && step.running
            {
                step.running = false;
                step.pending = 0;
                step.cancelled = status == RunFinishedStatus::Cancelled;
                let row = &mut self.entries[group.index];
                if matches!(
                    status,
                    RunFinishedStatus::Error | RunFinishedStatus::Interrupted
                ) {
                    row.kind = ActivityLevel::Error;
                }
                row.detail = Some(format!("Status: {}", status.as_str()));
            }
        }
    }

    fn insert(&mut self, mut entry: ActivityEntry, owner: Option<usize>, merge: bool) {
        let index = self.entries.len();
        if !matches!(entry.kind, ActivityLevel::Error | ActivityLevel::Warn) {
            entry.collapsed = true;
        }
        let last = match owner {
            Some(group) => self.groups[group].children.last().copied(),
            None => self.groups.last().map(|group| group.index),
        };
        let visible = entry.kind != ActivityLevel::Detail || entry.detail.is_some();
        if merge && last == index.checked_sub(1) {
            coalesce_activity(&mut self.entries, entry);
        } else {
            self.entries.push(entry);
        }
        if self.entries.len() == index || !visible {
            return;
        }
        if let Some(group) = owner {
            let group = &mut self.groups[group];
            group.children.push(index);
            if let Some(step) = &mut group.step {
                step.count = group.children.len();
            }
        } else {
            self.groups.push(Group {
                index,
                children: Vec::new(),
                step: None,
            });
        }
    }

    pub fn event(&mut self, event: &GraphEvent) -> Option<ActivityLevel> {
        use EventKind::*;
        if let Some(status) = event.root_finished_status() {
            self.finish(status);
        }
        if event.event == AgentProgress && self.append_fragment(event) {
            return Some(ActivityLevel::Message);
        }
        self.progress = None;
        let key = |span: &str| (event.run_id.clone(), span.to_owned());
        if event.event == AgentProgress && event.data["kind"] == "generation" {
            let index = *self.calls.get(&key(event.parent_span_id.as_deref()?))?;
            let bytes = event.data["bytes"].as_u64()?;
            let prompt = event.data["prompt"].as_str()?;
            self.entries[index].summary = format!("Agent · {prompt} · receiving {bytes} bytes");
            return Some(ActivityLevel::Message);
        }
        let parent = event
            .parent_span_id
            .as_deref()
            .and_then(|id| self.owners.get(&key(id)))
            .copied();
        if matches!(event.event, StepStarted | StepFinished) {
            let id = key(&event.span_id);
            let existing = self.owners.remove(&id);
            let mut entry = activity_entry(event)?;
            let level = entry.kind;
            let running = event.event == StepStarted;
            let group = if let Some(group) = existing {
                let index = self.groups[group].index;
                entry.collapsed = self.entries[index].collapsed;
                self.entries[index] = entry;
                group
            } else {
                entry.collapsed = true;
                self.insert(entry, None, false);
                self.groups.len() - 1
            };
            self.groups[group].step = Some(StepSummary {
                running,
                pending: 0,
                cancelled: event.data["status"] == "cancelled",
                duration_ms: event.data["duration_ms"].as_u64(),
                count: self.groups[group].children.len(),
            });
            if running {
                self.owners.insert(id, group);
            }
            return Some(level);
        }
        let owner = match event.graph_effect() {
            GraphEffect::SpanStart(_) | GraphEffect::SpanWait(_) => {
                if let Some(group) = parent {
                    if self.owners.insert(key(&event.span_id), group).is_none()
                        && matches!(event.event, ApprovalRequested | InteractionRequested)
                        && let Some(step) = &mut self.groups[group].step
                    {
                        step.pending += 1;
                    }
                }
                parent
            }
            GraphEffect::SpanEnd(_) => self.owners.remove(&key(&event.span_id)).or(parent),
            GraphEffect::SpanProgress(_)
                if matches!(event.event, InteractionResolved | ApprovalResolved) =>
            {
                let owner = self.owners.remove(&key(&event.span_id));
                if let Some(group) = owner
                    && let Some(step) = &mut self.groups[group].step
                {
                    step.pending = step.pending.saturating_sub(1);
                }
                owner.or(parent)
            }
            _ => parent,
        };
        if matches!(
            event.event,
            CapabilityFinished | JudgeFinished | AgentEnd | McpFinished
        ) && let Some(index) = self.calls.remove(&key(&event.span_id))
        {
            return Some(self.finish_call(index, owner, event));
        }
        let entry = activity_entry(event)?;
        let level = entry.kind;
        if matches!(
            event.event,
            CapabilityStarted | JudgeStarted | AgentStart | McpCall | McpList | McpSearch
        ) {
            self.calls.insert(key(&event.span_id), self.entries.len());
            self.insert(entry, owner, false);
            return Some(level);
        }
        let pinned = matches!(
            entry.kind,
            ActivityLevel::Warn | ActivityLevel::Error | ActivityLevel::Result
        ) || matches!(event.event, ApprovalResolved | GrantPersisted)
            || (event.event == InteractionResolved && event.data["kind"] == "plan_review");
        if event.event == AgentProgress
            && let Some(kind @ ("thinking" | "text")) = event.data["kind"].as_str()
        {
            self.progress = Some(Progress {
                run: event.run_id.clone(),
                parent: event
                    .parent_span_id
                    .as_ref()
                    .unwrap_or(&event.span_id)
                    .clone(),
                prompt: event.data["prompt"].as_str().unwrap_or_default().to_owned(),
                kind: kind.to_owned(),
            });
        }
        self.insert(
            entry,
            if pinned { None } else { owner },
            self.progress.is_none(),
        );
        Some(level)
    }

    fn finish_call(
        &mut self,
        index: usize,
        owner: Option<usize>,
        event: &GraphEvent,
    ) -> ActivityLevel {
        let entry = &mut self.entries[index];
        let data = &event.data;
        if event.event == EventKind::AgentEnd
            && let Some((label, _)) = entry.summary.rsplit_once(" · receiving ")
        {
            entry.summary = label.to_owned();
        }
        let (mut level, label) = match data["status"].as_str() {
            Some("error" | "failed") => (ActivityLevel::Error, "Failed"),
            Some("cancelled") => (ActivityLevel::Warn, "Cancelled"),
            Some("ok" | "succeeded") => (ActivityLevel::Pass, "Done"),
            _ => (ActivityLevel::Message, "Finished"),
        };
        let outcome = match data["stop_reason"].as_str() {
            Some("max_steps") => "Step limit reached",
            Some("max_tokens") => "Token limit reached",
            Some("timeout") => "Timed out",
            Some("invalid_output") => "Invalid output",
            _ => label,
        };
        if outcome != label && level == ActivityLevel::Pass {
            level = ActivityLevel::Warn;
        }
        let mut info = Vec::new();
        if let Some(ms) = data["duration_ms"].as_u64() {
            info.push(format!("Duration: {ms}ms"));
        }
        if let Some(code) = data["exit_code"].as_i64() {
            info.push(format!("Exit code: {code}"));
        }
        if let Some(model) = data["model"].as_str() {
            info.push(format!("Model: {model}"));
        }
        if let Some(full) = entry.detail.take() {
            info.push(full);
        }
        if let Some(code) = data["exit_code"].as_i64().filter(|&code| code != 0) {
            entry.summary = format!("Exit {code} · {}", entry.summary);
            if level == ActivityLevel::Pass {
                level = ActivityLevel::Warn;
            }
        } else {
            entry.summary = format!("{outcome} · {}", entry.summary);
        }
        entry.kind = level;
        entry.detail = (!info.is_empty()).then(|| info.join("\n"));
        if matches!(level, ActivityLevel::Error | ActivityLevel::Warn)
            && let Some(group) = owner
        {
            let group = &mut self.groups[group];
            group.children.retain(|&child| child != index);
            if let Some(step) = &mut group.step {
                step.count = group.children.len();
            }
            self.groups.push(Group {
                index,
                children: Vec::new(),
                step: None,
            });
        }
        level
    }

    fn append_fragment(&mut self, event: &GraphEvent) -> bool {
        let Some(stream) = &self.progress else {
            return false;
        };
        let data = &event.data;
        if stream.run == event.run_id
            && &stream.parent == event.parent_span_id.as_ref().unwrap_or(&event.span_id)
            && stream.prompt == data["prompt"].as_str().unwrap_or_default()
            && stream.kind == data["kind"].as_str().unwrap_or_default()
            && let Some(text) = data["text"].as_str()
            && let Some(detail) = self.entries.last_mut().and_then(|row| row.detail.as_mut())
        {
            detail.push_str(text);
            return true;
        }
        false
    }
}
