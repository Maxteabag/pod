//! An administrator looks at somebody's computers, and signs one of them out.

use super::*;

const BOBS: &str = "/members/usr-bob/hosts";

impl Scene {
    /// Alice is an administrator there, and Bob has two computers.
    async fn with_computers(name: &str) -> Self {
        let scene = Self::new(name).await;
        scene.org.person("alice", "admin");
        let computers = [("hst_desk", "Desk"), ("hst_laptop", "Laptop")];
        scene.org.has_computers("usr-bob", &computers);
        scene
    }

    async fn computers(&self, by: &str) -> (u16, Value) {
        self.reads(by, BOBS).await
    }

    async fn signs_out(&self, by: &str, host_id: &str) -> (u16, Value) {
        let path = format!("{BOBS}/{host_id}");
        self.asks(by, Method::DELETE, &path, Value::Null).await
    }

    /// By whom and on whose word the server was asked about computers.
    fn asked_by(&self) -> Vec<(String, String, String)> {
        let all = self.org.received().into_iter();
        let all = all.filter(|it| it.path.starts_with("/v1/users/"));
        let word = |said: Option<String>| said.unwrap_or_default();
        all.map(|it| (it.method, word(it.agent), word(it.turn)))
            .collect()
    }
}

fn names(listed: &Value) -> Vec<&str> {
    let hosts = listed["hosts"].as_array().unwrap().iter();
    hosts.map(|host| host["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn an_administrator_signs_out_one_computer_of_somebodys() {
    let scene = Scene::with_computers("computers").await;
    let listed = done(scene.computers("").await);
    assert_eq!(names(&listed), ["Desk", "Laptop"], "{listed}");
    done(scene.signs_out("", "hst_desk").await);
    let listed = done(scene.computers("").await);
    assert_eq!(names(&listed), ["Laptop"]);
    let again = scene.signs_out("", "hst_desk").await;
    assert_eq!(refused(&again), (404, "host_not_found"));
    // She did that herself.
    let by: Vec<_> = scene.asked_by().into_iter().map(|(_, by, _)| by).collect();
    assert_eq!(by, [""; 4]);
}

#[tokio::test]
async fn an_agent_does_it_on_its_owners_word_alone() {
    let scene = Scene::with_computers("computers-agent").await;
    let refusals = [
        scene.computers(OWN).await,
        scene.signs_out(OWN, "hst_desk").await,
    ];
    for answer in &refusals {
        assert_eq!(refused(answer), (403, "owner_only"), "{answer:?}");
    }
    assert_eq!(scene.asked_by(), []);

    scene.host.is_told_to(OWN).await;
    let listed = done(scene.computers(OWN).await);
    assert_eq!(names(&listed), ["Desk", "Laptop"], "{listed}");
    done(scene.signs_out(OWN, "hst_laptop").await);
    scene.host.turns_end().await;
    let by = |how: &str| (how.to_owned(), OWN.to_owned(), "owner".to_owned());
    assert_eq!(scene.asked_by(), [by("GET"), by("DELETE")]);
}

#[tokio::test]
async fn it_takes_an_administrator_and_a_server_that_has_it() {
    let scene = Scene::with_computers("computers-refused").await;
    scene.org.person("alice", "member");
    assert_eq!(refused(&scene.computers("").await), (403, "forbidden"));

    let scene = Scene::with_computers("computers-before").await;
    scene.org.before_computers();
    let answer = scene.computers("").await;
    assert_eq!(refused(&answer), (409, "org_server_outdated"));
    assert_eq!(scene.asked_by(), []);
}
