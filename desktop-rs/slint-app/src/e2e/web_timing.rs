//! Native WebKit on the check's private X11 display. Measure the interval
//! from selection through actual document layout and two animation callbacks.
//! A prepared trial keeps one empty child while no page or URL is available.

use clarp_core::chat_key::Session;
use std::cell::RefCell;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{Stage, check, control, finish, run_stages};
use crate::{ArtifactPanelBridge, artifact_panel, panel_webview, updates_view};

struct Visit {
    id: &'static str,
    started: Instant,
    elapsed: Option<f64>,
    details: Value,
    opening: f64,
}

thread_local! {
    static CLOCK: RefCell<Option<Visit>> = const { RefCell::new(None) };
}

pub(crate) fn on_title(title: String) {
    let Some(payload) = title.strip_prefix("pod-timing ") else {
        return;
    };
    let Ok(report) = serde_json::from_str::<Value>(payload) else {
        return;
    };
    CLOCK.with(|slot| {
        let mut visit = slot.borrow_mut();
        if let Some(visit) = visit.as_mut()
            && report["id"] == visit.id
            && visit.elapsed.is_none()
        {
            visit.elapsed = Some(visit.started.elapsed().as_secs_f64() * 1000.0);
            visit.details = report;
        }
    });
}

const DOCS: [&str; 4] = ["report", "planner", "dashboard", "diagram"];
fn fixture(id: &str) -> Value {
    let elements=match id{
        "report"=>(0..800).map(|n|format!("<section><h2>Observation {n}</h2><p>Measure the whole route. Keep the first frame and the last draw separate.</p></section>")).collect(),
        "planner"=>String::from("<form><section><h2>Choose a destination</h2><input id=place name=place><p>The answer should survive a second visit.</p></section></form>"),
        "dashboard"=>String::from("<section><h2>Visible items</h2><button id=next>Next month</button><output id=total>12</output></section>"),
        "diagram"=>String::from(r#"<section><svg viewBox="0 0 380 130" xmlns="http://www.w3.org/2000/svg"><path d="M80 64H300" stroke="currentColor"/><rect x="8" y="35" width="124" height="58" rx="9" fill="teal"/><rect x="248" y="35" width="124" height="58" rx="9" fill="teal"/><text x="40" y="70" fill="white">Open</text><text x="274" y="70" fill="white">Ready</text></svg></section>"#),
        _=>unreachable!(),
    };
    let script = r#"<script>
    document.addEventListener("DOMContentLoaded",()=>{
        const id=document.querySelector('main').id;
        const node=document.querySelector("section");
        const place=document.querySelector('#place');
        const total=document.querySelector('#total');
        const saved=place?window.clarpForm?.getDraft()?.place:null;
        if(place && window.clarpForm){place.value="Bergen";window.clarpForm.setAnswers({place:"Bergen"});}
        if(total){document.querySelector("button").onclick=()=>total.value=Number(total.value)+1;document.querySelector("button").click();}
        const svg=document.querySelector("svg");
        let ready=node?.getBoundingClientRect().height>0;
        if(id==="planner")ready=ready && window.clarpForm?.getDraft()?.place==="Bergen";
        else ready=ready && typeof window.clarpForm==="undefined";
        if(id==="report")ready=ready && document.querySelectorAll("section").length===800;
        if(id==="dashboard")ready=ready && total.value==="13";
        if(id==="diagram")ready=ready && svg?.getBoundingClientRect().width>0;
        const dom=performance.now();
        requestAnimationFrame(()=>requestAnimationFrame(()=>{
            document.title='pod-timing '+JSON.stringify({id,dom,raf:performance.now(),saved,ready,width:innerWidth,height:innerHeight});
        }));
    });
    </script>"#;
    let body = format!(
        r#"<!doctype html><html><head><style>
        body{{background:#f5f6f2;color:#1a3432;font:16px sans-serif;margin:30px}}
        section{{padding:18px;border:1px solid #cedbd3;background:white;margin-bottom:12px}}
        h1,h2{{font-weight:500}}output{{font-size:44px;color:teal;display:block;padding-top:24px}}
        input,button{{font:inherit;padding:8px}}
        </style></head><body><main id="{id}"><h1>Field notes · {id}</h1>{elements}</main>{script}</body></html>"#
    );
    let mut row = json!({"type":"html_form","artifact_id":id,"title":format!("Field notes {id}"),"version":"v1","agent_id":"rachel","agent_name":"Rachel","session":"rachel",
        "summary":"Generated preview document","status":"ready","created_at":1728000000000_i64,"updated_at":1728000000000_i64,"content":body,"read_only":id!="planner"});
    if id == "planner" {
        row["answer_schema"] = json!({"properties":{"place":{"type":"string"}}});
    }
    row
}

fn visit(stages: &mut Vec<Stage>, id: &'static str, round: usize, prepared: bool, first: bool) {
    stages.push((
        "prepare an empty child",
        Box::new(move |_, window, _| {
            check(
                !panel_webview::is_alive(),
                "the previous child was released",
            );
            if prepared {
                let at = Instant::now();
                let warmed = panel_webview::prepare_test_child(window);
                check(warmed, "the empty web view was created");
                println!(
                    "perf web_prepare {}",
                    json!({"case":id,"round":round,"ms":at.elapsed().as_secs_f64()*1000.0})
                );
            }
            true
        }),
    ));
    stages.push((
        "open embedded page",
        Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            let started = Instant::now();
            CLOCK.with(|cell| {
                *cell.borrow_mut() = Some(Visit {
                    id,
                    started,
                    elapsed: None,
                    details: Value::Null,
                    opening: 0.0,
                })
            });
            updates_view::open_report(app, window, id, "rachel");
            CLOCK.with(|cell| {
                cell.borrow_mut().as_mut().unwrap().opening =
                    started.elapsed().as_secs_f64() * 1000.0
            });
            true
        }),
    ));
    stages.push(("wait for the rendered document",Box::new(move |app,window,elapsed|{
        let ready=CLOCK.with(|cell|cell.borrow().as_ref().is_some_and(|visit|visit.elapsed.is_some()));
        if !ready&&elapsed<Duration::from_secs(12){return false;}
        let b=window.global::<ArtifactPanelBridge>();
        let v=CLOCK.with(|cell|cell.borrow_mut().take()).expect("active visit");
        check(ready&&b.get_webview_active()&&b.get_open(),&format!("embedded {id} is ready, hint {:?}",b.get_webview_hint()));
        check(v.details["ready"]==true&&v.details["width"].as_i64().unwrap_or(0)>80&&v.details["height"].as_i64().unwrap_or(0)>80,
              &format!("{id} interactive content is visible {:?}",v.details));
        if id=="planner" {
            check(if first {v.details["saved"].is_null()} else {v.details["saved"]=="Bergen"},"form drafts belong to the same page");
        }
        println!("perf web_ready {}",json!({"case":id,"round":round,"prepared":prepared,"open_ms":v.opening,"render_ms":v.elapsed,"details":v.details}));
        if id == "planner" && first && ready {
            let initial = panel_webview::test_visit();
            b.invoke_reader_toggle();
            check(b.get_reader_active() && !b.get_webview_active() && panel_webview::is_alive(),
                "Find hides the form without discarding it");
            b.invoke_reader_search("destination".into());
            b.invoke_reader_toggle();
            let same = initial.zip(panel_webview::test_visit())
                .is_some_and(|(a, b)| std::sync::Arc::ptr_eq(&a, &b));
            check(same && b.get_webview_active() && !b.get_reader_active(),
                "closing Find restores the same form without navigating");
        }
        artifact_panel::close(app,window);
        true
    })));
}

pub(super) fn run() {
    if std::env::var("CLARP_TEST_PRIVATE_X11").as_deref() != Ok("1") {
        check(false, "web-timings requires the isolated display wrapper");
        finish();
        return;
    }
    let mut stages: Vec<Stage> = vec![
        (
            "seed embedded reports",
            Box::new(|app, window, _| {
                // A loopback Host can connect before winit attaches the
                // native parent. No timed visit begins until both are ready.
                if app.engine.borrow().connection_state() != "live" || !panel_webview::is_supported(window) {
                    return false;
                }
                check(
                    panel_webview::is_supported(window),
                    "this test uses an embeddable native parent",
                );
                app.engine
                    .borrow_mut()
                    .settings_mut()
                    .set(clarp_core::prefs::IN_PANEL_WEBVIEW_KEY, "on");
                app.engine.borrow_mut().select(&Session::new("rachel"));
                crate::pump();
                let samples = DOCS.iter().map(|id| fixture(id)).collect::<Vec<_>>();
                check(
                    control(
                        "/__control/artifacts",
                        &json!({"session":"rachel","artifacts":samples}),
                    )
                    .is_ok(),
                    "test Host accepted the pages",
                );
                app.engine.borrow_mut().load_artifacts_library();
                true
            }),
        ),
        (
            "wait for the library",
            Box::new(|app, _, _| {
                let engine = app.engine.borrow();
                DOCS.iter().all(|id| engine.artifact_by_id(id).is_some())
            }),
        ),
    ];
    for round in 0..6 {
        for (i, id) in DOCS.into_iter().enumerate() {
            let warm = (i + round) % 2 == 1;
            visit(&mut stages, id, round, warm, round == 0);
            visit(&mut stages, id, round, !warm, false);
        }
    }
    stages.push(("open the artifact library", Box::new(|app, window, _| {
        check(!panel_webview::is_alive(), "the last live document has closed");
        crate::artifacts_library_view::open(app, window);
        true
    })));
    stages.push(("verify library preparation", Box::new(|_, window, elapsed| {
        if !panel_webview::test_blank_ready() && elapsed < Duration::from_secs(12) {
            return false;
        }
        check(panel_webview::test_blank_ready() && !panel_webview::is_alive(),
              "library preparation left only a hidden, idle, unbound web view");
        artifact_panel::trim_caches(window);
        check(!panel_webview::test_blank_ready(), "trimming discards the prepared page");
        true
    })));
    run_stages(stages);
}
