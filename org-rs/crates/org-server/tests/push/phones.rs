//! Phones that write down what they are told.
use super::org::Org;
use org_core::push::{Address, Notification, Outcome, Push, Sending};
use org_core::AppState;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// A way to phones that writes down what it is given, and answers what a test wants it to.
#[derive(Default)]
pub struct Phones {
    pub by_token: bool,
    pub given: Mutex<Vec<(String, Notification)>>,
    pub answers: Mutex<VecDeque<Outcome>>,
}

impl Push for Phones {
    fn by_token(&self) -> bool {
        self.by_token
    }

    fn send<'a>(&'a self, to: Address<'a>, push: &'a Notification) -> Sending<'a> {
        let given = (to.address.to_string(), push.clone());
        self.given.lock().unwrap().push(given);
        let answer = self.answers.lock().unwrap().pop_front();
        Box::pin(async move { answer.unwrap_or(Outcome::Sent) })
    }
}

/// An organization that tells these phones.
pub fn with_phones(mut state: AppState, phones: &Arc<Phones>) -> Org {
    state.push = Some(phones.clone());
    Org::over(state)
}
