use super::*;
use clarp_core::{hosts, settings::normalized_base_url};
use clarp_engine::Engine;
use clarp_net::{pairing, probe};
use url::Url;

pub(super) fn list(e: &Engine) -> Vec<Value> {
    e.saved_hosts().iter().map(|h|json!({
        "id":if h.server_id.is_empty(){&h.url}else{&h.server_id},
        "name":h.label(),"url":h.url,"connected":e.host_connected(&h.url),"active":h.url==e.base_url()
    })).collect()
}

fn find(e: &Engine, p: &Value) -> Result<hosts::SavedHost, String> {
    let id = field(p, "host_id").or_else(|_| field(p, "name"))?;
    let mut matches = e
        .saved_hosts()
        .into_iter()
        .filter(|h| h.server_id == id || h.url == id || h.label() == id);
    let host = matches.next().ok_or("unknown host")?;
    if matches.next().is_some() {
        return Err("ambiguous host".into());
    }
    Ok(host)
}

fn parse(raw: &str) -> Result<Url, String> {
    let base = Url::parse(raw).map_err(|_| "invalid Host URL")?;
    if !matches!(base.scheme(), "http" | "https")
        || !base.has_host()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err("invalid Host URL".into());
    }
    Ok(base)
}

pub(super) async fn change(
    app: &App,
    action: &str,
    p: &Value,
    generation: u64,
) -> Result<(), String> {
    let old = if action == "host.add" {
        None
    } else {
        Some(find(&app.engine.borrow(), p)?)
    };
    let active = old
        .as_ref()
        .is_some_and(|h| h.url == app.engine.borrow().base_url());
    if let Some(h) = &old {
        match action {
            "host.switch" => {
                if !active {
                    app.engine.borrow_mut().switch_saved(&h.url)
                }
                return Ok(());
            }
            "host.remove" => {
                let mut e = app.engine.borrow_mut();
                e.forget_saved_host(&h.url);
                if active {
                    if let Some(next) = e.saved_hosts().first() {
                        e.switch_saved(&next.url)
                    } else {
                        e.forget_credential()
                    }
                }
                e.saved_hosts_changed();
                return Ok(());
            }
            _ => (),
        }
    }
    let raw = p["url"]
        .as_str()
        .or_else(|| old.as_ref().map(|h| h.url.as_str()))
        .ok_or("missing url")?;
    let base = parse(raw)?;
    let url = normalized_base_url(raw);
    let name = p["name"]
        .as_str()
        .or_else(|| old.as_ref().map(|h| h.name.as_str()))
        .unwrap_or_default();
    let moved = old.as_ref().is_some_and(|h| h.url != url);
    let install = old.is_none() || moved || p["token"].is_string() || p["pairing_code"].is_string();
    let (token, id) = if install {
        let direct = p["token"].as_str().unwrap_or_default().trim().to_string();
        let code = p["pairing_code"].as_str().unwrap_or_default().to_string();
        let expected = old
            .as_ref()
            .map(|h| h.server_id.clone())
            .unwrap_or_default();
        let target = url.clone();
        let rt = app.engine.borrow().runtime();
        let (token, id) = rt
            .spawn(async move {
                let token = if !direct.is_empty() {
                    direct
                } else if !code.is_empty() {
                    pairing::exchange(&base, &code, "Pod Desktop")
                        .await
                        .map_err(|_| "pairing failed")?
                } else if moved {
                    String::new()
                } else {
                    return Err("missing credential");
                };
                if token.is_empty() {
                    return Ok((token, expected));
                }
                match probe::probe(&target, &token, &expected, Duration::from_secs(8)).await {
                    probe::Probe::Answered { server_id, .. } => Ok((token, server_id)),
                    _ => Err("Host verification failed"),
                }
            })
            .await
            .map_err(|_| "Host verification interrupted")??;
        if !current(app, generation) {
            return Err("Host changed".into());
        }
        if !token.is_empty() {
            let stored = app.engine.borrow().save_control_token(&url, &token);
            if !stored.await.unwrap_or(false) {
                return Err("credential storage failed".into());
            }
        }
        (token, id)
    } else {
        (String::new(), String::new())
    };
    if !current(app, generation) {
        return Err("Host changed".into());
    }
    let mut e = app.engine.borrow_mut();
    if moved && let Some(h) = &old {
        e.forget_saved_host(&h.url);
    }
    if !name.is_empty() {
        e.settings_mut().set(&format!("control/label/{url}"), name)
    }
    hosts::remember(e.settings_mut(), &url, name);
    hosts::set_identity(e.settings_mut(), &url, name, &id);
    if !token.is_empty() {
        e.install_control_token(&url, &token)
    }
    if (old.is_none() && p["activate"] != false) || (active && install) {
        e.switch_saved(&url)
    }
    e.saved_hosts_changed();
    Ok(())
}
