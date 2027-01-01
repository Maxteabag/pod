//! Package controls on a sealed, authenticated Host.
use super::*;
use base64::{Engine,engine::general_purpose::STANDARD};

const OWNER:&str="test-plugin-owner";
const ROOT:&str="/plugins/pod.follow-up";
fn folder(version:&str, prompt:&str)->Value{
 let toml=include_str!("../../../../../plugins/follow-up/pod-plugin.toml").replace("1.0.0",version);
 json!({"files":{"pod-plugin.toml": STANDARD.encode(toml),"review.md":STANDARD.encode(prompt)}})
}
fn approve(host:&Host, url:&str, preview:&Value)->Value{
 host.post(url,json!({"digest":preview["digest"],"revision":preview["revision"]}))
}
#[test]
fn owner_reviews_exact_files_and_versions_leave_data_and_overrides_alone(){
 let place=Place::new("plugins-owner");
 let host=place.start_with_token(OWNER);
 let v1=host.post("/plugins/preview",folder("1.0.0","Stay quiet."));
 let digest=v1["digest"].as_str().unwrap();
 assert_eq!(digest.len(),64);
 let request=json!({"digest":digest,"revision":v1["revision"]});
 let agent=clarp_host::tool_token(OWNER);
 assert_eq!(host.ask_as(&agent,"POST","/plugins/install",Some(&request)).0,403);
 assert_eq!(host.get(&format!("/plugins/source/{digest}"))["files"],folder("1.0.0","Stay quiet.")["files"]);
 let on_disk=approve(&host,"/plugins/install",&v1);
 assert_eq!(on_disk["enabled"],false);
 assert_eq!(on_disk["janitors"][0]["options"][0]["type"],"chat_exclusions");
 let rows=host.get("/functions");
 let rows=rows["functions"].as_array().unwrap();
 assert!(rows.iter().any(|r| r["id"]=="goals"&&r["origin"]=="builtin"));
 assert!(rows.iter().any(|r| r["id"]=="pod.follow-up"&&r["origin"]=="plugin"));
 assert_eq!(host.ask("POST","/plugins/install",Some(&request)).0,409);
 let patch=format!("{ROOT}/janitors/review");
 let edit=json!({"revision":on_disk["revision"],"prompt":"My instructions","interval_seconds":1234});
 assert_eq!(host.ask("PATCH",&patch,Some(&edit)).0,200);
 assert_eq!(host.ask("PATCH",&patch,Some(&edit)).0,409);
 let preview=host.post("/plugins/preview",folder("1.1.0","New instructions"));
 assert!(preview["changes"].as_array().unwrap().iter().any(|c|c["path"]=="review.md"));
 let current=approve(&host,&format!("{ROOT}/update"),&preview);
 let j=&current["janitors"][0];
 assert_eq!(j["current_config"]["prompt"],"My instructions");
 assert_eq!(j["new_default_available"],true);
 drop(host);
 let host=place.start_with_token(OWNER);
 let reset=json!({"revision":current["revision"],"prompt":null});
 let (status, restored)=host.ask("PATCH",&patch,Some(&reset));
 assert_eq!(status,200);
 assert_eq!(restored["janitors"][0]["current_config"]["prompt"],"New instructions");
 let previous=host.post(&format!("{ROOT}/rollback"),json!({"revision":restored["revision"],"digest":digest}));
 assert_eq!(previous["version"],"1.0.0");
 assert_eq!(previous["janitors"][0]["current_config"]["interval_seconds"],1234);
 let enabled=host.post(&format!("{ROOT}/enable"),json!({"revision":previous["revision"]}));
 assert_eq!(enabled["enabled"],true);
 let off=host.post(&format!("{ROOT}/disable"),json!({"revision":enabled["revision"]}));
 assert_eq!(off["enabled"],false);
 let delete=|v:&Value,keep:bool|host.ask("DELETE",&format!("{ROOT}?keep_data={keep}&revision={}",v["revision"]),None).0;
 assert_eq!(delete(&off,true),200);
 assert_eq!(host.ask("GET","/functions/pod.follow-up",None).0,404);
 let preview=host.post("/plugins/preview",folder("1.0.0","Stay quiet."));
 assert_eq!(preview["retained_data"],true);
 let again=host.post("/plugins/install",json!({"revision":preview["revision"],"digest":digest,"reuse_data":true}));
 assert_eq!(again["janitors"][0]["current_config"]["interval_seconds"],1234);
 assert_eq!(delete(&again,false),200);
 assert_eq!(host.post("/plugins/preview",folder("1.0.0","Stay quiet."))["retained_data"],false);
}

#[test]
fn invalid_packages_do_not_reach_install(){
 let place=Place::new("plugins-invalid");
 let host=place.start_with_token(OWNER);
 let mut package=folder("1.0.0","Quiet");
 for name in ["../review.md","worker.sh","other.py","/etc/file","asset.png"]{
    package["files"][name]=json!(STANDARD.encode([0,1,2]));
    assert_eq!(host.ask("POST","/plugins/preview",Some(&package)).0,400);
    package["files"].as_object_mut().unwrap().remove(name);
 }
 let text=String::from_utf8(STANDARD.decode(package["files"]["pod-plugin.toml"].as_str().unwrap()).unwrap()).unwrap();
 for change in [text.replace("source_agent","any_agent"),text.replace("pod.follow-up","goals"),text.replace("review.md","../outside"),format!("{}\nrun = 'echo unsafe'",text)]{
    package["files"]["pod-plugin.toml"]=json!(STANDARD.encode(change));
    assert_eq!(host.ask("POST","/plugins/preview",Some(&package)).0,400);
 }
}
