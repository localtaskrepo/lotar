//! What happened, and the messages a device's choices make of it (DEV-2529).

use super::Message;
use crate::api_events::ApiEvent;
use crate::api_types::{PushLevel, PushOptions, StatusWaitingTicket};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// More notifications than this at once come as one message.
const MAX_SINGLE_MESSAGES: usize = 3;
const MAX_TEXT_CHARS: usize = 300;

/// A ticket as the notifications see it.
#[derive(Clone, Debug)]
pub(super) struct Ticket {
    pub title: String,
    /// Assigned to the server's user and not archived.
    pub mine: bool,
    pub seen: Seen,
}

/// What of a followed ticket counts as a change.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Seen {
    pub status: String,
    pub assignee: Option<String>,
    pub comments: u32,
}

/// A kind of event a device chooses Sound, Silent or Off for; the first in this order names the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Topic {
    /// What a rule says was written for the occasion, so it comes before lotar's own words.
    Automation,
    Waiting,
    Assigned,
    JobFailed,
    Followed,
    QueueStalled,
    Failure,
}

impl Topic {
    fn level(self, options: &PushOptions) -> PushLevel {
        match self {
            Self::Automation => options.automation,
            Self::Waiting => options.waiting,
            Self::Assigned => options.assigned,
            Self::JobFailed => options.job_failed,
            Self::Followed => options.followed,
            Self::QueueStalled => options.queue_stalled,
            Self::Failure => options.failure,
        }
    }
}

/// One thing that happened, of one or more kinds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Notice {
    topic: Topic,
    /// The ticket it is about; empty when it is about none.
    id: String,
    title: String,
    body: String,
}

impl Notice {
    fn new(topic: Topic, id: &str, title: String, body: &str) -> Self {
        Self { topic, id: id.to_string(), title, body: body.chars().take(MAX_TEXT_CHARS).collect() }
    }

    pub(super) fn waiting(ticket: &StatusWaitingTicket) -> Self {
        let id = &ticket.ticket_id;
        Self::new(Topic::Waiting, id, format!("{id} is waiting for you"), &ticket.title)
    }

    pub(super) fn assigned(id: &str, ticket: &Ticket) -> Self {
        Self::new(Topic::Assigned, id, format!("{id} is assigned to you"), &ticket.title)
    }

    /// A followed ticket whose comments, status or assignee changed since `before`.
    pub(super) fn changed(id: &str, before: &Seen, ticket: &Ticket) -> Option<Self> {
        let now = &ticket.seen;
        let mut what = Vec::new();
        if now.comments > before.comments {
            what.push("New comment".to_string());
        }
        if now.status != before.status {
            what.push(format!("Status {}", now.status));
        }
        if now.assignee != before.assignee {
            what.push(now.assignee.as_ref().map_or_else(|| "Unassigned".to_string(), |who| format!("Assigned to {who}")));
        }
        (!what.is_empty()).then(|| Self::new(Topic::Followed, id, format!("{id}: {}", what.join(", ")), &ticket.title))
    }

    /// What an event of the server says happened. A job's end is told to the ticket's followers too.
    pub(super) fn event(event: &ApiEvent) -> Vec<Self> {
        let id = event.data.get("ticket_id").and_then(|id| id.as_str()).unwrap_or_default();
        let job = |topic, what: &str| Self::new(topic, id, format!("{id}: agent job {what}"), "");
        match event.kind.as_str() {
            "agent_job_completed" if !id.is_empty() => vec![job(Topic::Followed, "finished")],
            "agent_job_failed" if !id.is_empty() => vec![job(Topic::JobFailed, "failed"), job(Topic::Followed, "failed")],
            "agent_queue_stalled" => {
                let count = |key| event.data.get(key).and_then(serde_json::Value::as_u64).unwrap_or(0);
                let body = format!("{} queued, {} running.", count("queued"), count("running"));
                vec![Self { topic: Topic::QueueStalled, id: String::new(), title: "The agent queue stalled".into(), body }]
            }
            _ => Vec::new(),
        }
    }

    /// A `sync_failed` or `automation_failed` event, or a `sync_completed` one with failed items; a dry run's failure is
    /// its caller's to read.
    pub(super) fn failure(event: &ApiEvent) -> Option<Self> {
        let text = |key| event.data.get(key).and_then(|value| value.as_str()).unwrap_or_default();
        match event.kind.as_str() {
            "sync_failed" if event.data.get("dry_run").and_then(serde_json::Value::as_bool) != Some(true) => {
                Some(Self::new(Topic::Failure, "", format!("Sync of {} failed", text("remote")), text("error")))
            }
            "sync_completed" => {
                let report = &event.data["report"];
                let count = |key| report["summary"][key].as_u64().unwrap_or(0);
                let failed = count("failed");
                if failed == 0 || report["dry_run"] == true {
                    return None;
                }
                let items = if failed == 1 { "item" } else { "items" };
                let title = format!("Sync of {}: {failed} {items} failed", report["remote"].as_str().unwrap_or_default());
                let direction = if report["direction"] == "pull" { "Pull" } else { "Push" };
                let body = format!("{direction}: {} created, {} updated, {} skipped.", count("created"), count("updated"), count("skipped"));
                Some(Self::new(Topic::Failure, "", title, &body))
            }
            "automation_failed" => {
                let title = format!("Automation rule '{}' failed on {}", text("rule"), text("id"));
                Some(Self::new(Topic::Failure, text("id"), title, text("message")))
            }
            _ => None,
        }
    }

    /// An `automation_notify` event: the rule's name and what it says.
    pub(super) fn from_rule(event: &ApiEvent) -> Option<(String, Self)> {
        let text = |key| event.data.get(key).and_then(|value| value.as_str()).unwrap_or_default();
        let title = text("title").chars().take(MAX_TEXT_CHARS).collect();
        (event.kind == "automation_notify").then(|| (text("rule").to_string(), Self::new(Topic::Automation, text("id"), title, text("body"))))
    }

    /// Adds what another rule says about the same ticket.
    fn append(&mut self, other: &Self) {
        let text = if other.title == self.title { other.body.clone() } else { format!("{}: {}", other.title, other.body) };
        self.body = format!("{}\n{text}", self.body).chars().take(MAX_TEXT_CHARS).collect();
    }

    /// Gives a job's notice the ticket's title.
    pub(super) fn describe(&mut self, tickets: Option<&BTreeMap<String, Ticket>>, followed: &BTreeMap<String, Seen>) {
        if self.body.is_empty()
            && let Some(ticket) = tickets.and_then(|tickets| tickets.get(&self.id))
        {
            self.body = ticket.title.chars().take(MAX_TEXT_CHARS).collect();
        }
        // A finished job concerns only those who follow its ticket.
        if self.topic == Topic::Followed && !followed.contains_key(&self.id) {
            self.id.clear();
            self.title.clear();
        }
    }

    fn url(&self) -> String {
        match (self.topic, self.id.as_str()) {
            (Topic::QueueStalled, _) => "/agents".into(),
            (_, "") => "/".into(),
            (_, id) => format!("/task/{id}"),
        }
    }
}

pub(super) fn mine(tickets: &BTreeMap<String, Ticket>) -> BTreeSet<String> {
    tickets.iter().filter(|(_, ticket)| ticket.mine).map(|(id, _)| id.clone()).collect()
}

/// The messages a device gets: one per ticket, named by the first kind it has on, with sound when any of them has it.
/// What several rules say about a ticket is all in it.
pub(super) fn messages(notices: &[Notice], options: &PushOptions) -> Vec<Message> {
    let mut wanted: Vec<(&Notice, PushLevel)> = notices
        .iter()
        .filter(|notice| !notice.title.is_empty())
        .map(|notice| (notice, notice.topic.level(options)))
        .filter(|(_, level)| *level != PushLevel::Off)
        .collect();
    wanted.sort_by_key(|(notice, _)| notice.topic);
    let mut merged: Vec<(Notice, PushLevel)> = Vec::new();
    for (notice, level) in wanted {
        match merged.iter_mut().find(|(first, _)| !notice.id.is_empty() && first.id == notice.id) {
            Some((first, loudest)) => {
                *loudest = (*loudest).max(level);
                if notice.topic == Topic::Automation && first != notice {
                    first.append(notice);
                }
            }
            None => merged.push((notice.clone(), level)),
        }
    }
    let message = |title: String, body: String, url: String, level: PushLevel| Message {
        title,
        body,
        url,
        silent: level == PushLevel::Silent,
        keep: options.keep_on_screen,
    };
    if merged.len() > MAX_SINGLE_MESSAGES {
        let level = merged.iter().map(|(_, level)| *level).max().unwrap_or_default();
        let all_waiting = merged.iter().all(|(notice, _)| notice.topic == Topic::Waiting);
        let count = merged.len();
        let body = merged.iter().map(|(notice, _)| if notice.id.is_empty() { notice.title.as_str() } else { notice.id.as_str() }).collect::<Vec<_>>();
        let (title, url) = if all_waiting {
            (format!("{count} tickets are waiting for you"), "/boards?assignee=%40me&has=waiting".to_string())
        } else {
            (format!("{count} notifications from LoTaR"), "/".to_string())
        };
        return vec![message(title, body.join(", ").chars().take(MAX_TEXT_CHARS).collect(), url, level)];
    }
    merged.into_iter().map(|(notice, level)| message(notice.title.clone(), notice.body.clone(), notice.url(), level)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(id: &str) -> Notice {
        Notice::waiting(&StatusWaitingTicket {
            ticket_id: id.into(),
            title: format!("Title of {id}"),
            status: "Waiting".into(),
            assignee: Some("ada".into()),
            since: "2026-01-01T00:00:00Z".into(),
            ticket_url: String::new(),
        })
    }

    #[test]
    fn a_few_tickets_come_one_by_one_and_many_as_one_message() {
        let notices: Vec<_> = (1..=4).map(|n| waiting(&format!("DEMO-{n}"))).collect();
        let few = messages(&notices[..3], &PushOptions::default());
        assert_eq!(few.len(), 3);
        assert_eq!(
            few[0],
            Message { title: "DEMO-1 is waiting for you".into(), body: "Title of DEMO-1".into(), url: "/task/DEMO-1".into(), ..Message::default() }
        );
        let many = messages(&notices, &PushOptions::default());
        assert_eq!(many.len(), 1);
        assert_eq!((many[0].title.as_str(), many[0].body.as_str()), ("4 tickets are waiting for you", "DEMO-1, DEMO-2, DEMO-3, DEMO-4"));
    }

    /// The fields `queue_stall::check` emits; the ticket is the first that waits, not what the message is about.
    fn stall() -> Vec<Notice> {
        let data = serde_json::json!({ "ticket_id": "DEMO-9", "queued": 4, "running": 1 });
        Notice::event(&ApiEvent { kind: "agent_queue_stalled".into(), data })
    }

    #[test]
    fn a_queue_stall_says_how_many_jobs_wait_and_run_and_opens_the_agents_page() {
        assert!(messages(&stall(), &PushOptions::default()).is_empty());
        let options = PushOptions { queue_stalled: PushLevel::Sound, ..PushOptions::default() };
        assert_eq!(
            messages(&stall(), &options),
            [Message { title: "The agent queue stalled".into(), body: "4 queued, 1 running.".into(), url: "/agents".into(), ..Message::default() }]
        );
    }

    #[test]
    fn more_than_three_notifications_of_different_kinds_come_as_one() {
        let event = |kind: &str, data| ApiEvent { kind: kind.into(), data };
        let mut notices = stall();
        notices.extend(Notice::failure(&event("sync_failed", serde_json::json!({ "remote": "origin", "dry_run": false, "error": "Offline" }))));
        notices.extend(Notice::event(&event("agent_job_failed", serde_json::json!({ "ticket_id": "DEMO-2" }))));
        notices.push(waiting("DEMO-1"));
        let silent = PushLevel::Silent;
        let mut options = PushOptions { job_failed: silent, queue_stalled: silent, failure: silent, ..PushOptions::default() };
        // As loud as the loudest of them, the waiting ticket.
        assert_eq!(
            messages(&notices, &options),
            [Message {
                title: "4 notifications from LoTaR".into(),
                body: "DEMO-1, DEMO-2, The agent queue stalled, Sync of origin failed".into(),
                url: "/".into(),
                ..Message::default()
            }]
        );
        // What a device has off doesn't count.
        options.waiting = PushLevel::Off;
        let titles: Vec<_> = messages(&notices, &options).into_iter().map(|message| message.title).collect();
        assert_eq!(titles, ["DEMO-2: agent job failed", "The agent queue stalled", "Sync of origin failed"]);
    }

    #[test]
    fn what_rules_say_names_the_message_and_is_all_in_it() {
        let rule = |title: &str, body: &str| Notice::new(Topic::Automation, "DEMO-1", title.into(), body);
        let notices = [waiting("DEMO-1"), rule("Deploy", "Failed"), rule("Deploy", "Twice"), rule("Cost", "Too high")];
        let mut options = PushOptions { automation: PushLevel::Silent, ..PushOptions::default() };
        let all = messages(&notices, &options);
        assert_eq!((all.len(), all[0].title.as_str(), all[0].body.as_str(), all[0].silent), (1, "Deploy", "Failed\nTwice\nCost: Too high", false));
        options.waiting = PushLevel::Off;
        assert!(messages(&notices, &options)[0].silent);
        options.automation = PushLevel::Off;
        assert!(messages(&notices, &options).is_empty());
    }

    #[test]
    fn a_device_gets_one_message_per_ticket_as_loud_as_its_loudest_kind() {
        let followed = Notice::new(Topic::Followed, "DEMO-1", "DEMO-1: New comment".into(), "Title");
        let notices = [followed, waiting("DEMO-1")];
        let mut options = PushOptions::default();
        let both = messages(&notices, &options);
        assert_eq!((both.len(), both[0].title.as_str(), both[0].silent), (1, "DEMO-1 is waiting for you", false));
        options.waiting = PushLevel::Off;
        options.keep_on_screen = true;
        let following = messages(&notices, &options);
        assert_eq!((following[0].title.as_str(), following[0].silent, following[0].keep), ("DEMO-1: New comment", true, true));
        options.followed = PushLevel::Off;
        assert!(messages(&notices, &options).is_empty());
    }

    #[test]
    fn a_sync_with_failed_items_is_a_failure_unless_it_is_a_dry_run() {
        let notice = |failed: u64, dry_run: bool| {
            let report = serde_json::json!({
                "remote": "origin", "direction": "pull", "dry_run": dry_run,
                "summary": { "created": 1, "updated": 2, "skipped": 3, "failed": failed },
            });
            Notice::failure(&ApiEvent { kind: "sync_completed".into(), data: serde_json::json!({ "report": report }) })
        };
        let said = notice(5, false).unwrap();
        assert_eq!((said.title.as_str(), said.body.as_str()), ("Sync of origin: 5 items failed", "Pull: 1 created, 2 updated, 3 skipped."));
        assert_eq!(notice(5, true), None);
        assert_eq!(notice(0, false), None);
    }
}
