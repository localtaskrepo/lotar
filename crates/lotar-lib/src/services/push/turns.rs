//! Which waiting tickets are announced: each once for a question, while it is the user's turn (DEV-2571).

use crate::api_types::StatusWaitingTicket;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Who has a ticket that is in a waiting status.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Holder {
    /// The server's user.
    Me,
    /// An agent, or nobody: the user's turn isn't over when it comes back.
    Nobody,
    /// Another person.
    Other,
}

/// What the `notifications.waiting_filter` in effect says of a ticket.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Verdict {
    /// There is no filter.
    Unfiltered,
    /// The filter can't be used.
    Unusable,
    Matches(String),
    Misses(String),
}

/// A ticket in a waiting status, as it is now.
#[derive(Clone, Debug)]
pub(super) struct Waiting {
    pub ticket: StatusWaitingTicket,
    pub holder: Holder,
    /// When its newest open question was asked, in microseconds since 1970; 0 without one.
    pub question: i64,
    /// `None` when the filter wasn't asked.
    pub verdict: Option<Verdict>,
}

/// What was announced of a ticket since it started waiting for the user.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Turn {
    /// The newest question while it last waited for the user.
    seen: i64,
    /// The question it was announced with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    announced: Option<i64>,
    /// The filter that kept it quiet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filter: Option<String>,
}

/// What a server remembers of the tickets in a waiting status.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Turns {
    /// The tickets waiting for the user at the last look.
    waiting: BTreeSet<String>,
    /// `None` in a state from before the filter: everything in `waiting` was announced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turns: Option<BTreeMap<String, Turn>>,
}

impl Turns {
    fn turn(&self, id: &str, question: i64) -> Option<Turn> {
        match &self.turns {
            Some(turns) => turns.get(id).cloned(),
            None => self.waiting.contains(id).then_some(Turn { seen: question, announced: Some(question), filter: None }),
        }
    }

    /// Whether a ticket waiting for the user has yet to be announced for its question.
    pub(super) fn is_pending(&self, id: &str, question: i64) -> bool {
        self.turn(id, question).and_then(|turn| turn.announced).is_none_or(|announced| question > announced)
    }

    /// What is remembered when the first device subscribes: what waits and matches already isn't announced.
    pub(super) fn from_now_on(now: &[Waiting]) -> Self {
        let mut turns = Self::default();
        turns.look(now);
        turns
    }

    /// Takes in how things are now and returns the tickets to announce.
    pub(super) fn look<'a>(&mut self, now: &'a [Waiting]) -> Vec<&'a StatusWaitingTicket> {
        let mut turns = BTreeMap::new();
        let mut announce = Vec::new();
        for Waiting { ticket, holder, question, verdict } in now {
            let id = &ticket.ticket_id;
            let before = self.turn(id, *question);
            let turn = match holder {
                Holder::Other => None,
                Holder::Nobody => before,
                Holder::Me => {
                    let pending = self.is_pending(id, *question);
                    let mut turn = before.unwrap_or_default();
                    let waited = self.waiting.contains(id) && *question <= turn.seen;
                    let kept_quiet_by = turn.filter.take();
                    match verdict.as_ref().filter(|_| pending) {
                        None => {}
                        Some(Verdict::Misses(filter)) => turn.filter = Some(filter.clone()),
                        // Until the filter is repaired, what it kept quiet stays so.
                        Some(Verdict::Unusable) if waited && kept_quiet_by.is_some() => turn.filter = kept_quiet_by,
                        Some(verdict) => {
                            let filter = if let Verdict::Matches(filter) = verdict { Some(filter) } else { None };
                            // A new setting announces nothing that waited before it.
                            if !waited || kept_quiet_by.as_ref() == filter {
                                announce.push(ticket);
                            }
                            turn.announced = Some(*question);
                        }
                    }
                    turn.seen = *question;
                    Some(turn)
                }
            };
            turns.extend(turn.map(|turn| (id.clone(), turn)));
        }
        self.waiting = now.iter().filter(|waiting| waiting.holder == Holder::Me).map(|waiting| waiting.ticket.ticket_id.clone()).collect();
        self.turns = Some(turns);
        announce
    }
}

#[cfg(test)]
mod tests {
    use super::Holder::{Me, Nobody, Other};
    use super::*;

    const FILTER: Option<&str> = Some("tag:ready");

    fn now(holder: Holder, question: i64, filter: Option<&str>, matches: bool) -> Vec<Waiting> {
        let [ticket_id, title, status, since, ticket_url] = ["DEMO-1", "Which?", "NeedsAnswer", "", "/task/DEMO-1"].map(str::to_string);
        let ticket = StatusWaitingTicket { ticket_id, title, status, assignee: None, since, ticket_url };
        let verdict =
            filter.map_or(Verdict::Unfiltered, |filter| if matches { Verdict::Matches(filter.to_string()) } else { Verdict::Misses(filter.to_string()) });
        vec![Waiting { ticket, holder, question, verdict: Some(verdict) }]
    }

    /// While the filter can't be used.
    fn unusable(holder: Holder, question: i64) -> Vec<Waiting> {
        now(holder, question, None, true).into_iter().map(|waiting| Waiting { verdict: Some(Verdict::Unusable), ..waiting }).collect()
    }

    /// Whether each look in turn announces the ticket, stored and read again in between.
    fn announced(mut turns: Turns, looks: &[Vec<Waiting>]) -> Vec<bool> {
        let look = |now: &Vec<Waiting>| {
            let announced = !turns.look(now).is_empty();
            turns = serde_json::from_str(&serde_json::to_string(&turns).unwrap()).unwrap();
            announced
        };
        looks.iter().map(look).collect()
    }

    #[test]
    fn a_ticket_is_announced_once_for_a_question() {
        let all = |holder, question| now(holder, question, None, true);
        // Back from an agent, unassigned for a while, a question answered.
        let looks = [all(Me, 5), all(Me, 5), all(Nobody, 5), all(Me, 5), all(Me, 0), all(Nobody, 0), all(Me, 0)];
        assert_eq!(announced(Turns::default(), &looks), [true, false, false, false, false, false, false]);
        // A newer question, also while an agent had it; then an older one is open again.
        assert_eq!(announced(Turns::default(), &[all(Me, 0), all(Me, 5), all(Nobody, 7), all(Me, 7), all(Me, 5)]), [true, true, false, true, false]);
    }

    #[test]
    fn a_ticket_that_left_the_user_is_announced_again() {
        let mine = || now(Me, 5, None, true);
        assert_eq!(announced(Turns::default(), &[mine(), vec![], mine()]), [true, false, true]);
        assert_eq!(announced(Turns::default(), &[mine(), now(Other, 5, None, true), mine()]), [true, false, true]);
    }

    #[test]
    fn a_filtered_ticket_is_announced_when_it_starts_to_match() {
        let looks = [now(Me, 5, FILTER, false), now(Nobody, 5, FILTER, false), now(Me, 5, FILTER, true), now(Me, 5, FILTER, true)];
        assert_eq!(announced(Turns::default(), &looks), [false, false, true, false]);
        // It matched before, lost the tag and has it again: one question, one message.
        let looks = [now(Me, 5, FILTER, true), now(Me, 5, FILTER, false), now(Me, 5, FILTER, true)];
        assert_eq!(announced(Turns::default(), &looks), [true, false, false]);
    }

    #[test]
    fn a_new_filter_announces_nothing_that_waits_already() {
        let quiet = || now(Me, 5, FILTER, false);
        for filter in [None, Some("tag:other")] {
            assert_eq!(announced(Turns::default(), &[quiet(), now(Me, 5, filter, true), now(Me, 6, filter, true)]), [false, false, true], "{filter:?}");
            // Waiting, or with a new question, only since the change.
            assert_eq!(announced(Turns::default(), &[vec![], now(Me, 5, filter, true)]), [false, true], "{filter:?}");
            assert_eq!(announced(Turns::default(), &[quiet(), now(Me, 6, filter, true)]), [false, true], "{filter:?}");
        }
        // One that doesn't match the new filter yet is announced when it does.
        let other = Some("tag:other");
        assert_eq!(announced(Turns::default(), &[quiet(), now(Me, 5, other, false), now(Me, 5, other, true)]), [false, false, true]);
    }

    #[test]
    fn a_quiet_ticket_stays_so_while_the_filter_cannot_be_used() {
        let quiet = || now(Me, 5, FILTER, false);
        let matching = || now(Me, 5, FILTER, true);
        // It matches some time after the repair, or already then; either way once.
        let looks = [quiet(), unusable(Me, 5), unusable(Me, 5), quiet(), matching(), matching()];
        assert_eq!(announced(Turns::default(), &looks), [false, false, false, false, true, false]);
        assert_eq!(announced(Turns::default(), &[quiet(), unusable(Me, 5), matching(), matching()]), [false, false, true, false]);
        // Repaired to another filter, or removed: a new setting.
        for filter in [None, Some("tag:other")] {
            assert_eq!(announced(Turns::default(), &[quiet(), unusable(Me, 5), now(Me, 5, filter, true)]), [false, false, false], "{filter:?}");
        }
    }

    #[test]
    fn what_starts_waiting_while_the_filter_cannot_be_used_is_announced_once() {
        let looks = [vec![], unusable(Me, 5), unusable(Me, 5), now(Me, 5, FILTER, false), now(Me, 5, FILTER, true)];
        assert_eq!(announced(Turns::default(), &looks), [false, true, false, false, false]);
        // A newer question on a quiet ticket.
        let looks = [now(Me, 5, FILTER, false), unusable(Me, 6), now(Me, 6, FILTER, false), now(Me, 6, FILTER, true)];
        assert_eq!(announced(Turns::default(), &looks), [false, true, false, false]);
    }

    #[test]
    fn a_state_from_before_the_filter_announces_nothing_again() {
        let old: Turns = serde_json::from_str(r#"{"waiting":["DEMO-1"]}"#).unwrap();
        assert_eq!(announced(old.clone(), &[now(Me, 5, FILTER, true), now(Me, 6, FILTER, true)]), [false, true]);
        assert_eq!(announced(old, &[now(Me, 5, FILTER, false), now(Me, 5, FILTER, true)]), [false, false]);
    }

    #[test]
    fn the_first_device_gets_nothing_that_waits_already() {
        assert_eq!(announced(Turns::from_now_on(&now(Me, 5, None, true)), &[now(Me, 5, None, true), now(Me, 6, None, true)]), [false, true]);
        assert_eq!(announced(Turns::from_now_on(&now(Me, 5, FILTER, false)), &[now(Me, 5, FILTER, true)]), [true]);
    }
}
