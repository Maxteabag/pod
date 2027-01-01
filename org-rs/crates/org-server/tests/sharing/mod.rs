use super::*;
use org_core::{canonical_json_bytes, sha256_hex, OrgSigningKey};
use rusqlite::params;

mod cli;
mod front_desk;
mod promotion;
mod transfer;

const PROPOSALS: &str = "/v1/skills/proposals";
const SUBSCRIPTIONS: &str = "/v1/skills/subscriptions";
/// It holds a path, a key and two words that look like somebody's name.
const WITH_KEY: &str = "Open a Pull Request from /home/alice/notes with ghp_1234567890abcdef1234";

impl Server {
    fn person(&self, name: &str, group: &str, admin: bool) -> (String, String) {
        let groups = [group];
        create_test_user_and_token(
            &self.state,
            &format!("{name}@example.test"),
            name,
            if admin {
                Role::GroupAdmin
            } else {
                Role::Member
            },
            &groups,
            if admin { &groups } else { &[] },
        )
        .unwrap()
    }

    fn enrolled(&self, uid: &str) -> String {
        let token = format!("pod_ht_{}", uuid::Uuid::new_v4().simple());
        self.state
            .db
            .with_conn(|db| {
                db.execute(
                    "INSERT INTO tokens(token_hash,kind,user_id,host_id,expires_at,created_at)
                 VALUES(?1,'host',?2,?3,?4,0)",
                    params![
                        sha256_hex(token.as_bytes()),
                        uid,
                        format!("host_{uid}"),
                        i64::MAX
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        token
    }

    async fn post(&self, path: &str, user: &str, data: Value, expected: u16) -> Value {
        self.expect(Method::POST, path, user, data, expected).await
    }

    async fn get(&self, path: &str, user: &str) -> Value {
        self.expect(Method::GET, path, user, Value::Null, 200).await
    }

    async fn consent(&self, user: &str, scope: &str, enabled: bool) {
        self.expect(
            Method::PUT,
            SUBSCRIPTIONS,
            user,
            json!({"scope":scope,"enabled":enabled}),
            200,
        )
        .await;
    }

    /// Whether the member wants things taken out of what they share.
    async fn before_sharing(&self, user: &str, word: &str) {
        let settings = json!({"before_sharing":word});
        self.expect(Method::PATCH, "/v1/me/settings", user, settings, 200)
            .await;
    }

    async fn bundle(&self, user: &str) -> Value {
        let mut bundle = self.get("/v1/bundle", user).await;
        let sig = bundle.as_object_mut().unwrap().remove("signature").unwrap();
        assert!(OrgSigningKey::verify_b64(
            &self.state.signing_key.public_key_b64(),
            &canonical_json_bytes(&bundle),
            sig.as_str().unwrap()
        ));
        assert_eq!(
            bundle["skills"],
            self.get("/v1/effective-catalog", user).await["skills"]
        );
        bundle
    }
}

fn draft(scope: &str) -> Value {
    json!({"consent":true,"scope":scope,"name":"release-check","version":"1.0.0",
           "content":"Check the release log and verify the build."})
}

fn draft_of(content: &str) -> Value {
    let mut draft = draft("group:ops");
    draft["content"] = json!(content);
    draft
}

fn review(proposal: &Value, kind: &str) -> String {
    format!("{PROPOSALS}/{}/{kind}", proposal["id"].as_str().unwrap())
}
