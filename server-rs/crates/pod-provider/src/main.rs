use pod_provider::{
    Error, Member, Provider, Result,
    billing::{BillingAdapter, StoreKit, Stripe},
    config::load,
    docker::DockerRuntime,
    gateway::Gateway,
    ledger::CreditLedger,
    secret,
    vault::FileVaultStore,
};
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    user: String,
    pod: String,
    bearer_env: String,
    org: Option<String>,
    #[serde(default)]
    monthly_micros: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    image_sha256: String,
    #[serde(default)]
    command: Vec<String>,
    checkpoint: Vec<String>,
    members: Vec<Enrollment>,
    storekit: Option<StoreKit>,
    stripe_secret_env: Option<String>,
    #[serde(default)]
    stripe_live: bool,
}
fn configure(dir: PathBuf) -> Result<Provider> {
    let cfg: Settings = load(dir.join("runtime.toml"))?;
    let state = dir.join("state");
    let vault = Arc::new(FileVaultStore::open(state.join("vault")).map_err(|_| Error::Storage)?);
    let runtime = Arc::new(DockerRuntime::new(
        state.join("pods"),
        vault,
        cfg.command,
        cfg.checkpoint,
    )?);
    let mut members = Vec::new();
    for m in cfg.members {
        members.push(Member {
            user: m.user,
            pod: m.pod,
            bearer: secret(&m.bearer_env)?,
            org: m.org,
            monthly_micros: m.monthly_micros,
        });
    }
    let mut payments: HashMap<String, Box<dyn BillingAdapter>> = HashMap::new();
    if let Some(storekit) = cfg.storekit {
        payments.insert("storekit2/verify".into(), Box::new(storekit));
    }
    if let Some(name) = cfg.stripe_secret_env {
        payments.insert(
            "stripe/webhook".into(),
            Box::new(Stripe {
                secret: secret(&name)?.into_bytes(),
                live: cfg.stripe_live,
            }),
        );
    }
    let mut image_digest = [0; 32];
    if cfg.image_sha256.len() != 64 || !cfg.image_sha256.is_ascii() {
        return Err(Error::Invalid);
    }
    for (i, b) in image_digest.iter_mut().enumerate() {
        *b = u8::from_str_radix(&cfg.image_sha256[i * 2..i * 2 + 2], 16)
            .map_err(|_| Error::Invalid)?;
    }
    let catalog = dir.join("connectors.toml");
    Ok(Provider {
        manifest: load(dir.join("provider.toml"))?,
        catalog: load(if catalog.exists() {
            catalog
        } else {
            dir.join("connectors.json")
        })?,
        gateway: Gateway::new(load(dir.join("gateway.toml"))?)?,
        ledger: CreditLedger::open(state.join("ledger.sqlite"))?,
        runtime,
        image_digest,
        members,
        payments,
        signing_key: secret("POD_SIGNING_KEY")?.into_bytes(),
        admin: secret("POD_ADMIN_TOKEN")?,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let dir = std::env::args_os().nth(1).ok_or(Error::Invalid)?;
    let dir = PathBuf::from(dir);
    let lock = std::fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join("provider.lock"))
        .map_err(|_| Error::Storage)?;
    lock.try_lock().map_err(|_| Error::Conflict)?;
    let app = configure(dir)?.router()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8090")
        .await
        .map_err(|_| Error::Storage)?;
    axum::serve(listener, app).await.map_err(|_| Error::Storage)
}
