use super::*;
use crate::{verify_audit_chain, Db};

#[test]
fn names_that_differ_do_not_share_a_slug() {
    let names = [
        "C",
        "C++",
        "C#",
        "c.",
        ".C",
        "-c",
        "c-",
        "Sales & Marketing",
        "Sales Marketing",
        "Sales/Marketing",
        "\u{c6}rlig",
        "rlig",
        "\u{7ba1}\u{7406}",
        "\u{55b6}\u{696d}",
        "Group",
        "",
    ];
    let slugs: std::collections::BTreeSet<_> = names.iter().map(|n| group_slug(n)).collect();
    assert_eq!(slugs.len(), names.len(), "{slugs:?}");
}

#[test]
fn plain_names_keep_their_slug_and_one_name_has_one() {
    for (name, slug) in [
        ("Sales", "sales"),
        ("  Platform-Admins ", "platform-admins"),
        ("Sales Team", "sales-team"),
        ("sales_team", "sales-team"),
        ("Team 2", "team-2"),
    ] {
        assert_eq!(group_slug(name), slug);
    }
    assert_eq!(group_slug("C++ Team"), group_slug(" c++ team "));
    assert!(group_slug("C++").starts_with("c-"));
    // As it was for a name without any letter or digit.
    let name = "\u{7ba1}\u{7406}";
    let hash = &sha256_hex(name.as_bytes())[..12];
    assert_eq!(group_slug(name), format!("group-{hash}"));
}

#[test]
fn a_name_cannot_be_made_to_look_like_the_slug_of_another() {
    let slug = group_slug("C++");
    assert_ne!(group_slug(&slug), slug);
    assert_ne!(group_slug(&slug.to_uppercase()), slug);
}

#[test]
fn a_long_name_still_fits_in_a_shared_scope() {
    let slug = group_slug(&format!("{} & more", "long name ".repeat(20)));
    assert!(slug.len() <= 64 && !slug.contains("--"), "{slug}");
}

fn text(conn: &Connection, sql: &str) -> String {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// A database as it was left by a version that made "c" of both "C++" and "C#".
fn legacy() -> Db {
    let db = Db::open_in_memory().unwrap();
    db.with_conn(|c| {
        c.execute("DELETE FROM org_meta WHERE key = ?1", [DONE])?;
        c.execute_batch(
            r#"
            INSERT INTO users(id,email,display_name,role,created_at)
                VALUES ('u','u@example.test','U','member',1);
            INSERT INTO groups(id,slug,name,created_at) VALUES
                ('cpp','c','C++',1), ('sales','sales-team','Sales Team',2),
                ('rd','r-d','R&D',3), ('hr','group','人事',4), ('own','ops','R/D',5);
            INSERT INTO group_members(group_id,user_id) VALUES ('cpp','u'), ('sales','u');
            INSERT INTO raw_model_grants(group_id,user_id) VALUES ('cpp','u');
            INSERT INTO mcp_servers(id,name,transport,scope,policy,created_at) VALUES
                ('m','M','streamable_http','group:c','denied',1),
                ('other','O','streamable_http','group:sales-team','denied',1);
            INSERT INTO routing_policies(scope,policy_json,updated_at_ms)
                VALUES ('group:c','{}',1);
            INSERT INTO skills(id,name,version,scope,content,sha256,created_at)
                VALUES ('s','s','1','group:c','text','x',1);
            INSERT INTO skill_proposals(id,proposer_id,scope,name,version,description,content,
                    sha256,created_at,status,skill_id)
                VALUES ('p','u','group:c','s','1','','text','x',1,'approved','s');
            INSERT INTO skill_subscriptions(user_id,scope) VALUES ('u','group:c');
            INSERT INTO artifacts(id,title,summary,content_type,content,sha256,scope,
                    owner_user_id,created_at)
                VALUES ('a','A','','text/markdown','text','x','group:c','u',1);
            INSERT INTO front_desks(id,group_id,owner_user_id,accepted) VALUES ('d','cpp','u',1);
            INSERT INTO desk_publications(desk_id,artifact_id,title,content,sha256)
                VALUES ('d','a','A','text','x');
            INSERT INTO managed_hosts(id,org_id,group_slug,host_name,host_url,created_at_ms,
                    updated_at_ms)
                VALUES ('h','o','c','H','https://h.example.test',1,1);
            INSERT INTO tokens(token_hash,kind,user_id,host_id,expires_at,created_at)
                VALUES ('t','host','u','h',9999999999999,1);
            INSERT INTO rooms(id,name,kind,group_slug,created_at) VALUES ('r','R','group','c',1);
            INSERT INTO shared_agents(id,name,group_slug,mode,summary,created_by,created_at)
                VALUES ('g','G','c','copy','','u',1);
            INSERT INTO runners(id,name,groups_json,enrollment_token_hash,created_at)
                VALUES ('run','R','["sales-team","c"]','e',1), ('bad','B','not json','f',1);
            INSERT INTO invites(id,code_hash,email,display_name,role,groups_json,expires_at,
                    created_at)
                VALUES ('i','i','new@example.test','N','member','["c"]',9999999999999,1);
            INSERT INTO usage_ledger VALUES ('e','u','c','llm',1,1,0,1,1,1);
            "#,
        )?;
        // The administrator chose this slug; the others were made of the name.
        record_audit(c, None, "group.create", "rd", "success", &json!({}))?;
        Ok(())
    })
    .unwrap();
    db
}

#[test]
fn a_shared_slug_is_replaced_wherever_the_group_is_named() {
    let db = legacy();
    db.with_conn(|c| {
        let triggers = "SELECT group_concat(name || sql) FROM
            (SELECT name, sql FROM sqlite_master WHERE type = 'trigger' ORDER BY name)";
        let before = text(c, triggers);
        let revision = crate::current_policy_revision_conn(c)?;
        migrate(c)?;

        let slug = group_slug("C++");
        assert_ne!(slug, "c");
        for (id, want) in [
            ("cpp", slug.as_str()),
            ("sales", "sales-team"),
            ("rd", "r-d"),
            ("hr", &group_slug("人事")),
            ("own", "ops"),
        ] {
            let sql = format!("SELECT slug FROM groups WHERE id = '{id}'");
            assert_eq!(text(c, &sql), want, "{id}");
        }
        let scope = format!("group:{slug}");
        for table in [
            "routing_policies",
            "skills",
            "skill_proposals",
            "skill_subscriptions",
            "artifacts",
        ] {
            assert_eq!(text(c, &format!("SELECT scope FROM {table}")), scope);
        }
        let server = |id| {
            text(
                c,
                &format!("SELECT scope FROM mcp_servers WHERE id = '{id}'"),
            )
        };
        assert_eq!(server("m"), scope);
        assert_eq!(server("other"), "group:sales-team");
        for table in ["managed_hosts", "rooms", "shared_agents"] {
            assert_eq!(text(c, &format!("SELECT group_slug FROM {table}")), slug);
        }
        let groups = |id| {
            text(
                c,
                &format!("SELECT groups_json FROM runners WHERE id = '{id}'"),
            )
        };
        assert_eq!(groups("run"), json!(["sales-team", slug]).to_string());
        assert_eq!(groups("bad"), "not json");
        assert_eq!(
            text(c, "SELECT groups_json FROM invites"),
            json!([slug]).to_string()
        );

        // It is the same group: nothing that belongs to it is withdrawn.
        assert_eq!(count(c, "SELECT revoked FROM tokens"), 0);
        for table in ["raw_model_grants", "front_desks", "desk_publications"] {
            assert_eq!(count(c, &format!("SELECT COUNT(*) FROM {table}")), 1);
        }
        assert_eq!(text(c, "SELECT group_slug FROM usage_ledger"), "c");
        assert_eq!(text(c, triggers), before);
        assert!(crate::current_policy_revision_conn(c)? > revision);
        let evidence = text(
            c,
            "SELECT metadata_json FROM audit_log WHERE action = 'group.slug_change'
             AND resource = 'cpp'",
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&evidence)?,
            json!({"from": "c", "to": slug, "members": 1})
        );
        assert!(verify_audit_chain(c)?.0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn slugs_are_replaced_once_and_two_groups_of_one_name_stay_two() {
    let db = legacy();
    db.with_conn(|c| {
        c.execute_batch(&format!(
            "INSERT INTO groups(id,slug,name,created_at) VALUES ('twin','{}','c++',6)",
            group_slug("C++")
        ))?;
        migrate(c)?;
        let slug = "SELECT slug FROM groups WHERE id = 'cpp'";
        let first = text(c, slug);
        assert!(first != "c" && first != group_slug("C++"), "{first}");

        // From here on a slug is what somebody chose for it.
        c.execute_batch("UPDATE groups SET slug = 'c' WHERE id = 'cpp'")?;
        migrate(c)?;
        assert_eq!(text(c, slug), "c");
        Ok(())
    })
    .unwrap();
}
