//! Stories observes finished turns through the feature registry. The Storyteller
//! janitor and the manual `pod-story` tool publish ordinary library artifacts.
//! Disabling the module removes the listener, tool and Story events together.

mod janitor;
mod tool;
mod visuals;

use std::sync::{Arc, OnceLock};

use futures_util::future::BoxFuture;

use super::{EventKinds, FeatureBuild, FeatureContext, HostEvent, PodHostFeature};
use crate::edge::App;
use crate::modules::Module;
use crate::tools::{ToolAnswer, ToolCall};

/// The `FEATURES` entries this feature owns. None: clients find Stories by the `stories` key
/// of the `modules` manifest.
pub const CAPABILITIES: &[&str] = &[];

/// The hub events that belong to Stories.
pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &[],
    prefixes: &["story-", "stories-", "story_"],
    roster_prefixes: &["story-", "stories-"],
    artifact_types: &["story"],
};

/// The agent tool this feature answers (primary `pod-story`; `clarp-story` is accepted as an alias).
pub const TOOL: &str = "pod-story";

/// Builds the feature; the registry calls it only when the `stories` module is enabled.
pub fn build(_: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    Ok(Arc::new(Stories(OnceLock::new())))
}

struct Stories(OnceLock<super::inbox::Inbox>);

impl PodHostFeature for Stories {
    fn id(&self) -> &'static str {
        Module::Stories.key()
    }

    fn capabilities(&self) -> &'static [&'static str] {
        CAPABILITIES
    }

    fn event_kinds(&self) -> &'static EventKinds {
        &EVENT_KINDS
    }

    fn start_workers(&self, ctx: &FeatureContext<'_>) {
        self.0.get_or_init(|| janitor::start(ctx.app));
    }

    fn listens(&self) -> bool {
        true
    }

    fn on_event(&self, event: &HostEvent) {
        if let Some(inbox) = self.0.get() {
            inbox.note(event);
        }
    }

    fn agent_tool(&self) -> Option<&'static str> {
        Some(TOOL)
    }

    fn run_agent_tool<'a>(
        &'a self,
        app: &'a App,
        call: &'a ToolCall,
        reader: &'a crate::bound_privacy::Reader,
    ) -> BoxFuture<'a, ToolAnswer> {
        let owner = *reader == crate::bound_privacy::Reader::Owner;
        Box::pin(tool::run(app, call, owner))
    }
}

#[cfg(test)]
mod tests;
