//! Who the members are: the name, words and picture they choose, the devices they use, and what the
//! others are told of it.
use idp::Idp;
use org::*;
use serde_json::{json, Value};

#[path = "people/asks.rs"]
mod asks;
#[path = "people/by_agent.rs"]
mod by_agent;
#[path = "people/codes.rs"]
mod codes;
#[path = "people/devices.rs"]
mod devices;
#[path = "people/directory.rs"]
mod directory;
#[path = "people/idp.rs"]
mod idp;
#[path = "people/join_page.rs"]
mod join_page;
#[path = "people/org.rs"]
mod org;
#[path = "people/own_host.rs"]
mod own_host;
#[path = "people/pictures.rs"]
mod pictures;
#[path = "people/profile.rs"]
mod profile;
#[path = "people/renewal.rs"]
mod renewal;
#[path = "people/rules.rs"]
mod rules;
#[path = "people/settings.rs"]
mod settings;
#[path = "people/tap.rs"]
mod tap;
#[path = "people/told.rs"]
mod told;
