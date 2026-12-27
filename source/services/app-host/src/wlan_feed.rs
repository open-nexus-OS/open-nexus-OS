// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which driver an app hears the radio from, and what to ask it next (RFC-0136, "App-facing
//! wire"): the order of things without any I/O. The stack introduces the driver by a number that
//! moves with each of its starts; the app asks to be told, is told that something moved, and asks
//! for the record. `probe/net/wlan.rs` sends and receives.
//!
//! INVARIANTS:
//! - A driver is asked to be told ONCE per number; a new number closes the old capability first.
//! - One question for the record is out at a time; what moved meanwhile is one more question.
//! - Whatever ends the driver (its end of the pair, a refused send, the stack's word) leaves the
//!   app without a radio at once. Nothing is tried again: the stack's next edge brings the next one.
//! - An app that may not look (`net.survey`) asks once.
//! OWNERS: @runtime @ui
//! STATUS: Experimental (TASK-0378)
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below

extern crate alloc;

use alloc::vec::Vec;

/// The stack's answer about the radio's driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Introduced {
    /// The one the app holds.
    Same,
    /// Another one: its number and its request endpoint.
    New { generation: u32, driver: u32 },
    /// None now.
    None,
    /// The app may not know.
    Denied,
}

/// What to do next, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    /// Close the capability of a driver that is no longer the one.
    Close(u32),
    /// Ask the driver to be told.
    Watch(u32),
    /// Ask the driver for the record.
    Ask(u32),
    /// The app has no radio now.
    Absent,
    /// Say that this app may not look.
    SayDenied,
}

#[derive(Default)]
pub(crate) struct Feed {
    /// The driver's number and its request endpoint.
    driver: Option<(u32, u32)>,
    asked: bool,
    again: bool,
    denied: bool,
}

impl Feed {
    /// The number to ask the stack with; `None` = not to ask at all.
    pub(crate) fn wants(&self) -> Option<u32> {
        (!self.denied).then(|| self.driver.map_or(0, |(generation, _)| generation))
    }

    /// The driver's request endpoint.
    pub(crate) fn driver(&self) -> Option<u32> {
        self.driver.map(|(_, driver)| driver)
    }

    /// The stack answered.
    pub(crate) fn introduced(&mut self, answer: Introduced) -> Vec<Act> {
        match answer {
            Introduced::Same => Vec::new(),
            Introduced::New { generation, driver } => {
                let mut acts: Vec<Act> = self.close().into_iter().collect();
                self.driver = Some((generation, driver));
                acts.push(Act::Watch(driver));
                acts
            }
            Introduced::None => self.ended(),
            Introduced::Denied => {
                self.denied = true;
                let mut acts = self.ended();
                acts.push(Act::SayDenied);
                acts
            }
        }
    }

    /// The driver said that its record moved.
    pub(crate) fn moved(&mut self) -> Option<Act> {
        let driver = self.driver()?;
        self.again = self.asked;
        (!core::mem::replace(&mut self.asked, true)).then_some(Act::Ask(driver))
    }

    /// The record came (or a frame that was to be one).
    pub(crate) fn answered(&mut self) -> Option<Act> {
        self.asked = false;
        if core::mem::take(&mut self.again) {
            self.moved()
        } else {
            None
        }
    }

    /// The driver is gone: its end of the pair, or it takes no more.
    pub(crate) fn ended(&mut self) -> Vec<Act> {
        self.close().map_or_else(Vec::new, |close| alloc::vec![close, Act::Absent])
    }

    fn close(&mut self) -> Option<Act> {
        (self.asked, self.again) = (false, false);
        self.driver.take().map(|(_, driver)| Act::Close(driver))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: Introduced = Introduced::New { generation: 1, driver: 40 };
    const SECOND: Introduced = Introduced::New { generation: 2, driver: 41 };

    #[test]
    fn a_new_generation_watches_once() {
        let mut feed = Feed::default();
        assert_eq!(feed.wants(), Some(0));
        assert_eq!(feed.introduced(FIRST), [Act::Watch(40)]);
        assert_eq!((feed.wants(), feed.driver()), (Some(1), Some(40)));
        assert!(feed.introduced(Introduced::Same).is_empty());
        // A driver that came back: the old capability goes, the new one is asked once.
        assert_eq!(feed.introduced(SECOND), [Act::Close(40), Act::Watch(41)]);
        assert_eq!(feed.wants(), Some(2));
    }

    #[test]
    fn one_question_is_out_and_what_moved_meanwhile_is_one_more() {
        let mut feed = Feed::default();
        assert_eq!(feed.moved(), None, "nobody to ask");
        feed.introduced(FIRST);
        assert_eq!(feed.moved(), Some(Act::Ask(40)));
        assert_eq!((feed.moved(), feed.moved()), (None, None));
        assert_eq!(feed.answered(), Some(Act::Ask(40)));
        assert_eq!(feed.answered(), None);
        assert_eq!(feed.moved(), Some(Act::Ask(40)));
    }

    #[test]
    fn the_drivers_end_says_absent_once() {
        let mut feed = Feed::default();
        assert!(feed.introduced(Introduced::None).is_empty(), "no radio was ever shown");
        feed.introduced(FIRST);
        feed.moved();
        assert_eq!(feed.ended(), [Act::Close(40), Act::Absent]);
        assert!(feed.ended().is_empty());
        assert!(feed.introduced(Introduced::None).is_empty());
        // The next one is asked from the start: no question of the old one's is out.
        assert_eq!(feed.wants(), Some(0));
        assert_eq!(feed.introduced(SECOND), [Act::Watch(41)]);
        assert_eq!(feed.moved(), Some(Act::Ask(41)));
    }

    #[test]
    fn a_denied_app_never_asks_again() {
        let mut feed = Feed::default();
        assert_eq!(feed.introduced(Introduced::Denied), [Act::SayDenied]);
        assert_eq!((feed.wants(), feed.driver()), (None, None));
    }
}
