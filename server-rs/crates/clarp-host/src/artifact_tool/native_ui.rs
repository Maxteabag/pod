//! Agent commands share validation, persistence and permissions with the HTTP handlers.
use super::*;
use crate::library::native_ui;

fn argument(call: &ToolCall, raw: &str) -> Result<Value, String> {
    let input = match raw.strip_prefix('@') {
        Some(file) => text_of(call, file, "native UI JSON")?,
        None => raw.to_owned(),
    };
    json_object(&input, "native UI input").map(Value::Object)
}

pub(super) async fn run(
    app: &App,
    call: &ToolCall,
    cmd: &str,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    let (options, flags, names): (&[&str], &[&str], &[&str]) = match cmd {
        "create-ui" => (
            &["--type", "--data", "--summary"],
            &["--org", "--json", "--validate-only"],
            &["session", "title", "[payload]"],
        ),
        "update-ui" => (
            &["--expected-revision"],
            &["--replace", "--json", "--validate-only"],
            &["artifact_id", "data"],
        ),
        "promote-type" => (
            &["--name"],
            &["--json", "--validate-only"],
            &["artifact_id", "type_id"],
        ),
        "share-type" => (
            &["--expected-digest"],
            &["--json", "--validate-only"],
            &["type_id"],
        ),
        "list-types" => (&[], &["--org", "--json"], &[]),
        _ => return Err("unknown native UI command".into()),
    };
    let args = parse(args, options, flags, names)?;
    let check = args.flags.contains("--validate-only");
    let org = args.flags.contains("--org");
    let error = |e: ApiError| refusal(&e);
    if cmd == "list-types" {
        return library::list_types(app, org.then_some("org"))
            .await
            .map_err(error);
    }
    let first = &args.positional[0];
    if cmd == "share-type" {
        native_ui::require_publisher(app, turn(call), !owner)
            .await
            .map_err(error)?;
        return native_ui::catalog::share(app, first, check, args.option("--expected-digest"))
            .await
            .map_err(error);
    }
    let token = turn(call);
    if cmd == "create-ui" {
        let mut payload = match (args.option("--type"), args.positional.get(2)) {
            (Some(id), None) => json!({"type_id":id}),
            (None, Some(input)) => argument(call, input)?,
            _ => return Err("supply either the layout JSON or --type TYPE_ID".into()),
        };
        if org {
            if payload.get("type_id").is_none() {
                return Err("--org requires a type_id".into());
            }
            payload["source"] = json!("org");
        }
        if let Some(input) = args.option("--data") {
            if payload.get("data").is_some() {
                return Err("data supplied twice".into());
            }
            payload["data"] = argument(call, input)?;
        }
        let request = json!({"type":"native_ui","session":first,"title":args.positional[1],
            "summary":args.option("--summary").unwrap_or(""),"payload":payload});
        return library::posted(
            app,
            request.to_string().as_bytes(),
            check,
            crate::render_spec::Access::default(),
            token,
            !owner,
        )
        .await
        .map(|(_, body)| body)
        .map_err(error);
    }
    let member = native_ui::holder(app, first).map_err(error)?;
    let session = &member.record.session;
    native_ui::check_maker(app, session, token, !owner)
        .await
        .map_err(error)?;
    if cmd == "promote-type" {
        let mut fields = Map::new();
        fields.insert("type_id".into(), json!(args.positional[1]));
        if let Some(name) = args.option("--name") {
            fields.insert("name".into(), json!(name));
        }
        let artifact = native_ui::snapshot(&member, first).map_err(error)?;
        return native_ui::promote(app, &artifact, &fields, check)
            .await
            .map_err(error);
    }
    let mut change = json!({});
    let key = if args.flags.contains("--replace") {
        "data"
    } else {
        "data_patch"
    };
    change[key] = argument(call, &args.positional[1])?;
    if let Some(revision) = args.whole("--expected-revision")? {
        change["expected_revision"] = json!(revision);
    }
    native_ui::update(app, &member, first, change, check)
        .await
        .map_err(error)
}
