//! Calls with teammates, as far as the organization has a say in them. Their
//! sound and pictures go another way.

use clarp_core::org_client::{self, Call, CallAnswer, CallId, CallPage, InCall, RoomId, Standing, StandingAnswer, Transcript};

use crate::org::OrgHttpClient;
use crate::org_people::{Answer, read};

impl OrgHttpClient {
    /// The same `nonce` again gives the call that it began before.
    pub async fn start_call(&self, room: &RoomId, video: bool, nonce: &str, agent: Option<&str>) -> Answer<CallAnswer> {
        read(org_client::parse_call_answer(&self.asked(self.api.start_call(room, video, nonce, agent)).await?))
    }

    pub async fn answer_call(&self, call: &CallId) -> Answer<CallAnswer> {
        read(org_client::parse_call_answer(&self.asked(self.api.answer_call(call)).await?))
    }

    /// Another way into the call this device is in.
    pub async fn join_call(&self, call: &CallId) -> Answer<CallAnswer> {
        read(org_client::parse_call_answer(&self.asked(self.api.join_call(call)).await?))
    }

    pub async fn decline_call(&self, call: &CallId) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.decline_call(call)).await?))
    }

    pub async fn cancel_call(&self, call: &CallId) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.cancel_call(call)).await?))
    }

    pub async fn end_call(&self, call: &CallId, replaced: bool) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.end_call(call, replaced)).await?))
    }

    pub async fn call(&self, call: &CallId) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.call(call)).await?))
    }

    pub async fn calls(&self, room: &RoomId, before: Option<i64>, limit: usize) -> Answer<CallPage> {
        Ok(org_client::parse_calls(&self.asked(self.api.calls(room, before, limit)).await?))
    }

    pub async fn consent(&self, call: &CallId, answer: InCall) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.consent(call, answer)).await?))
    }

    pub async fn show_sign(&self, call: &CallId, shown: bool) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.sign(call, shown)).await?))
    }

    pub async fn standing(&self) -> Answer<StandingAnswer> {
        read(org_client::parse_standing(&self.asked(self.api.standing()).await?))
    }

    pub async fn answer_standing(&self, answer: Standing, text: i64) -> Answer<StandingAnswer> {
        read(org_client::parse_standing(&self.asked(self.api.answer_standing(answer, text)).await?))
    }

    pub async fn transcript(&self, call: &CallId) -> Answer<Transcript> {
        read(org_client::parse_transcript(&self.asked(self.api.transcript(call)).await?))
    }

    pub async fn delete_transcript(&self, call: &CallId) -> Answer<Call> {
        read(org_client::parse_call(&self.asked(self.api.delete_transcript(call)).await?))
    }
}
