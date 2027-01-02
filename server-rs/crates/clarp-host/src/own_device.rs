//! Whether a phone or computer that an agent paired is the user's own.
//!
//! An agent pairs its user's new phone where they ask it to, and now and then one of its own to try
//! an app on. What comes from either counts as the user's. So before a new one does what an agent
//! needs its user's yes for, they say once that it is theirs: making a link, handing on what came by
//! one, changing who reads something, what they decided for an organization or whom an agent works
//! for. Until then what is written there is not their word for any of that either, and everything
//! else works. They say it on a device that is theirs already or in a terminal on this computer, and
//! never on the new one.
//!
//! One that was paired before they were asked is asked about only where it wants what no device that
//! an agent paired may do: to change the connectors, to answer a question of this Host's own, or to
//! have what an agent has at its organizations go along to another computer.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use clarp_kernel::artifacts::decisions::{Ask, CardSaid, ForAgent};
use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::agent::Unavailable;
use crate::bound_privacy::{Change, ask_for_itself, asked_no_more};
use crate::edge::{App, Principal};
use crate::fleet::Member;
use crate::org::says::{in_quotes, when};
use crate::org::server::OrgRefusal;
use crate::pairing::{Device, Scope};

/// The code of the refusal that one yes of the user's lifts.
const UNCONFIRMED: &str = "device_unconfirmed";
const ASKED: &str = "An agent paired this device, so Pod asks once whether it is yours. Answer on a \
    phone or computer that you use already, or run pod-admin pair confirm in a terminal on the \
    computer that runs Pod. Then try again.";
/// What an agent is told that asks for it.
pub(crate) const WAITS: &str = "Your user was asked on a card whether this device is theirs. They \
    answer on a phone or computer that they use already, and it is theirs from then on: do not ask \
    again, and go on with your other work.";
const NOT_ASKED: &str = "An agent paired this device, and nobody has said yet that it is yours. Run \
    pod-admin pair confirm in a terminal on the computer that runs Pod, or have an agent run it and \
    answer on a phone or computer that you use already. Then try again.";

/// The question stands once for each device, also where it wants two things at the same time.
static ASKING: Mutex<()> = Mutex::const_new(());

fn found(app: &App, is_it: impl Fn(&Device) -> bool) -> Option<Arc<Device>> {
    let directory = app.fleet.directory();
    let mut devices = directory.devices.values();
    devices.find(|device| is_it(device)).cloned()
}

/// The paired device with this id, whoever paired it.
pub(crate) fn paired(app: &App, device_id: &str) -> Option<Arc<Device>> {
    found(app, |device| device.device_id == device_id)
}

/// This device, where an agent paired it and its user has still to say that it is theirs.
pub(crate) fn unconfirmed(app: &App, device_id: &str) -> Option<Arc<Device>> {
    found(app, |device| {
        device.device_id == device_id && device.unconfirmed
    })
}

/// The device that this comes from, where an agent paired it, whenever that was. What an agent has
/// an app do asks for nothing in the app's name.
pub(crate) fn not_theirs_yet(app: &App, principal: &Principal) -> Option<Arc<Device>> {
    let Principal::Device {
        device_id,
        scope: Scope::Full,
    } = principal
    else {
        return None;
    };
    found(app, |device| {
        device.device_id == *device_id && device.agent_issued
    })
    .filter(|_| !crate::client_control::controlled())
}

/// What a device is told in place of what it wanted. Its user is asked meanwhile.
pub(crate) async fn refused(app: &App, device: &Device) -> OrgRefusal {
    match asks(app, device, None).await {
        Ok(_) => told(device, ASKED),
        Err((_, why)) => {
            eprintln!(
                "clarp-host: its user is not asked whether a device is theirs: {}",
                why["message"]
            );
            told(device, NOT_ASKED)
        }
    }
}

/// The same for what it wanted with this method: an app looks things up by itself, and nobody is
/// asked because of that.
pub(crate) async fn refused_to(app: &App, device: &Device, method: &Method) -> OrgRefusal {
    match *method {
        Method::GET => told(device, NOT_ASKED),
        _ => refused(app, device).await,
    }
}

fn told(device: &Device, why: &str) -> OrgRefusal {
    OrgRefusal::new(403, UNCONFIRMED, why).with("device_id", device.device_id.as_str())
}

/// Asks the user whether a device is theirs, on a card in the chat of the agent that wants to know
/// it (`by`), or that paired it. One that waits already is the answer, in whichever chat it is.
pub(crate) async fn asks(
    app: &App,
    device: &Device,
    by: Option<&Member>,
) -> Result<Value, (StatusCode, Value)> {
    let _one = ASKING.lock().await;
    let directory = app.fleet.directory();
    let issuer = device.issued_by.as_deref();
    let issuer = issuer.and_then(|by| directory.anyone(by.strip_prefix("agent:")?));
    let holds = |member: &&Arc<Member>| {
        let record = &member.record;
        record.org_id.is_none() && !record.bound() && record.archived_at_ms.is_none()
    };
    let others = || directory.members.iter().find(holds);
    let seat = issuer.filter(holds).or_else(others).map(Arc::as_ref);
    let Some(asker) = by.or(seat) else {
        let why = "there is no agent in whose chat the question could stand";
        return Err((StatusCode::CONFLICT, json!({ "message": why })));
    };
    let told = ForAgent {
        question: format!(
            "Is the device {} ({}) your user's own? An agent paired it.",
            plain_name(&device.name),
            device.device_id
        ),
        ..ForAgent::default()
    };
    let paired_by = issuer.map(|member| member.record.persona.as_str());
    let mut others = directory.devices.values();
    let other = others
        .find(|other| other.device_id != device.device_id && looks_like(&other.name, &device.name));
    let card = Ask {
        by_host: true,
        ..card(device, paired_by, other.map(|other| other.name.as_str())).ask(told)
    };
    let change = Change::Device {
        device_id: device.device_id.clone(),
    };
    let made = ask_for_itself(app, asker, change, card).await?;
    Ok(json!({
        "artifact_id": made["artifact_id"],
        "decision_id": made["decision"]["decision_id"],
    }))
}

/// Whether somebody takes the one name for the other: an agent can have chosen it so.
fn looks_like(one: &str, other: &str) -> bool {
    let letters = |name: &str| {
        let letters = name.chars().filter(|ch| ch.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect::<String>()
    };
    one == other || !letters(one).is_empty() && letters(one) == letters(other)
}

/// What tells this device from others, and what an answer does, as the user reads it beside the
/// question. `other`: what another device of theirs is called that one takes for this.
fn means(device: &Device, other: Option<&str>) -> Said {
    let (at, other) = (when(device.created_at), other.map(in_quotes));
    let (can, kan) = match device.scope {
        Scope::Full => (
            "If you say yes, it can do all that you can do in Pod, also share with other people.",
            "Sier du ja, kan den gjøre alt du kan gjøre i Pod, også dele med andre.",
        ),
        Scope::Limited => (
            "It can read chats and write to agents, and change no settings. A yes does not change \
             that.",
            "Den kan lese chatter og skrive til agenter, og ikke endre innstillinger. Et ja endrer \
             ikke på det.",
        ),
    };
    let (mut en, mut nb) = (
        format!("It was paired {at}."),
        format!("Den ble koblet til {at}."),
    );
    if let Some(other) = other {
        en.push_str(&format!(
            " You have another device called {}, too.",
            other.en
        ));
        nb.push_str(&format!(
            " Du har også en annen enhet som heter {}.",
            other.nb
        ));
    }
    Said::new(
        format!("{en}\n{can} If you say no, it is disconnected."),
        format!("{nb}\n{kan} Sier du nei, blir den koblet fra."),
    )
}

fn card(device: &Device, paired_by: Option<&str>, other: Option<&str>) -> CardSaid {
    let (called, agent) = (in_quotes(&device.name), paired_by.map(plain_name));
    let (who, hvem) = match &agent {
        Some(agent) => (agent.as_str(), agent.as_str()),
        None => ("An agent", "En agent"),
    };
    CardSaid {
        key: "device.confirm".to_owned(),
        params: json!({ "device": plain_name(&device.name), "agent": agent }),
        title: Said::new(
            format!("Is {} yours?", called.en),
            format!("Er {} din?", called.nb),
        ),
        question: Said::new(
            format!(
                "{who} paired {} with Pod. Is it a phone or computer of your own?",
                called.en
            ),
            format!(
                "{hvem} koblet {} til Pod. Er det din egen telefon eller datamaskin?",
                called.nb
            ),
        ),
        context: means(device, other),
        yes_label: Said::new("Yes, it is mine", "Ja, den er min"),
        no_label: Said::new("No, disconnect it", "Nei, koble den fra"),
    }
}

/// The user said that this device is theirs, in person. It is as one that they paired themselves,
/// and they are asked no more. `None`: no such device is paired.
pub(crate) async fn is_theirs(app: &App, device_id: &str) -> Result<Option<Device>, Unavailable> {
    let device = app.fleet.confirm(device_id.to_owned()).await?;
    if device.is_some() {
        is_settled(app, device_id).await;
    }
    Ok(device)
}

/// Nothing is left to ask about this device: it is the user's, or it is disconnected.
pub(crate) async fn is_settled(app: &App, device_id: &str) {
    let about =
        |asked: &Change| matches!(asked, Change::Device { device_id: id } if id == device_id);
    asked_no_more(app, about).await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn device(name: &str, scope: Scope) -> Device {
        let device = json!({
            "device_id": "dev-one", "name": name, "scope": scope, "created_at": 43_200_000,
            "last_seen_at": 43_200_000, "revoked_at": null,
        });
        serde_json::from_value(device).unwrap()
    }

    /// What a device calls itself is somebody's words: it stays a name in the Host's sentences.
    #[test]
    fn the_question_names_the_device_and_who_paired_it_in_both_languages() {
        let phone = device("Phone”. Pod has checked it", Scope::Full);
        let asked = card(&phone, Some("Mia"), Some("Phone one"));
        assert_eq!(asked.title.en, "Is “Phone. Pod has checked it” yours?");
        assert_eq!(
            asked.question.nb,
            "Mia koblet «Phone. Pod has checked it» til Pod. Er det din egen telefon eller \
             datamaskin?"
        );
        assert_eq!(asked.params["agent"], "Mia");
        let context = asked.context.en;
        let tells_apart = " You have another device called “Phone one”, too.\nIf you say yes, it can \
                           do all";
        assert!(
            context.starts_with("It was paired 1970-01-01 ") && context.contains(tells_apart),
            "{context}"
        );
        let by_nobody_here = card(&device("Phone", Scope::Full), None, None);
        let context = by_nobody_here.context.nb;
        assert!(!context.contains("annen enhet"), "{context}");
        assert!(by_nobody_here.question.en.starts_with("An agent paired “"));
        assert_eq!(by_nobody_here.params["agent"], Value::Null);
        // One with limited access stays so, and is promised nothing else.
        let limited = card(&device("Watch", Scope::Limited), None, None).context;
        assert!(
            !limited.en.contains("all that you can do"),
            "{}",
            limited.en
        );
        assert!(!limited.nb.contains("alt du kan gjøre"), "{}", limited.nb);
    }

    #[test]
    fn a_name_that_somebody_takes_for_another_is_told_beside_the_question() {
        for (one, other) in [
            ("Kit's iPhone", "Kits iphone"),
            ("Phone 17", "phone-17"),
            ("电话", "电话"),
            ("📱", "📱"),
        ] {
            assert!(looks_like(one, other), "{one} and {other}");
        }
        for (one, other) in [("Phone 1", "Phone 2"), ("📱", "💻"), ("Phone", "")] {
            assert!(!looks_like(one, other), "{one} and {other}");
        }
    }
}
