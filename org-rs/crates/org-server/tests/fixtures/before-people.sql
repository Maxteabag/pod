BEGIN TRANSACTION;
CREATE TABLE agent_turns (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES shared_agents(id) ON DELETE CASCADE,
    from_user_id TEXT NOT NULL,
    from_display_name TEXT NOT NULL,
    body TEXT NOT NULL,
    attributed_prompt TEXT NOT NULL,
    ts_ms INTEGER NOT NULL
);
CREATE TABLE artifact_grants (
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (artifact_id, user_id)
);
INSERT INTO "artifact_grants" VALUES('art_0d0ae63d9d3a47b09cb06edb3a7d768b','usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb');
CREATE TABLE artifact_media (
    media_id TEXT NOT NULL REFERENCES media_blobs(id) ON DELETE CASCADE,
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY (media_id, artifact_id)
);
INSERT INTO "artifact_media" VALUES('med_b72f50e2a72042d3a16c6426809196df','art_0d0ae63d9d3a47b09cb06edb3a7d768b');
CREATE TABLE artifact_revisions (
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    content_type TEXT NOT NULL,
    content TEXT NOT NULL,
    media_id TEXT,
    sha256 TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    PRIMARY KEY (artifact_id, revision)
);
INSERT INTO "artifact_revisions" VALUES('art_a45f1af7cfab42e3ac3a2f57adc9839f',1,'Launch plan','About Launch plan','text/markdown','Friday, at noon',NULL,'ce95b2440d6ad1c11d8f903d854d93ae96d36fa15d39f4fcebfbdc2d3f11cc08',1798707637001,'usr_608f045d5a564a598b570ce745cb34f0');
INSERT INTO "artifact_revisions" VALUES('art_a45f1af7cfab42e3ac3a2f57adc9839f',2,'Launch plan','About Launch plan','text/markdown','Friday, at one',NULL,'e1474dfd6b91269d902f52cef27456ed5575aab22298d2831f5273309792c2ef',1798707637118,'usr_608f045d5a564a598b570ce745cb34f0');
INSERT INTO "artifact_revisions" VALUES('art_0d0ae63d9d3a47b09cb06edb3a7d768b',1,'Marigold notes','About Marigold notes','text/plain','','med_b72f50e2a72042d3a16c6426809196df','0c1f06bc000b0450710b648d942c7dcf49d0d6da5a700b5a970605b3202df71e',1798707637121,'usr_608f045d5a564a598b570ce745cb34f0');
INSERT INTO "artifact_revisions" VALUES('art_3a9cafa821ee41ebb099edbf562f13ff',1,'Private draft','About Private draft','text/markdown','Not for others',NULL,'598690c2170aff765b3156741bee6d7346315c4c6b2efb2212edb8d90f45fb99',1798707637124,'usr_78c684e8004e433ca2aa457cff8ab677');
CREATE TABLE artifact_types (
    type_id TEXT PRIMARY KEY NOT NULL,
    definition_json TEXT NOT NULL
);
CREATE TABLE artifacts (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    content_type TEXT NOT NULL,
    content TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    scope TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    source_room_id TEXT,
    source_agent TEXT,
    created_at INTEGER NOT NULL
, revision INTEGER NOT NULL DEFAULT 1, updated_at INTEGER NOT NULL DEFAULT 0, updated_by TEXT NOT NULL DEFAULT '', media_id TEXT);
INSERT INTO "artifacts" VALUES('art_a45f1af7cfab42e3ac3a2f57adc9839f','Launch plan','About Launch plan','text/markdown','Friday, at one','e1474dfd6b91269d902f52cef27456ed5575aab22298d2831f5273309792c2ef','org','usr_608f045d5a564a598b570ce745cb34f0',NULL,NULL,1798707637001,2,1798707637118,'usr_608f045d5a564a598b570ce745cb34f0',NULL);
INSERT INTO "artifacts" VALUES('art_0d0ae63d9d3a47b09cb06edb3a7d768b','Marigold notes','About Marigold notes','text/plain','','0c1f06bc000b0450710b648d942c7dcf49d0d6da5a700b5a970605b3202df71e','org','usr_608f045d5a564a598b570ce745cb34f0','room_4e394bb5966a4a0a9f592d52cf0b0865',NULL,1798707637121,1,1798707637121,'usr_608f045d5a564a598b570ce745cb34f0','med_b72f50e2a72042d3a16c6426809196df');
INSERT INTO "artifacts" VALUES('art_3a9cafa821ee41ebb099edbf562f13ff','Private draft','About Private draft','text/markdown','Not for others','598690c2170aff765b3156741bee6d7346315c4c6b2efb2212edb8d90f45fb99','private','usr_78c684e8004e433ca2aa457cff8ab677','room_4e394bb5966a4a0a9f592d52cf0b0865',NULL,1798707637124,1,1798707637124,'usr_78c684e8004e433ca2aa457cff8ab677',NULL);
CREATE TABLE audit_log (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ms INTEGER NOT NULL,
    actor_user_id TEXT,
    action TEXT NOT NULL,
    resource TEXT NOT NULL,
    outcome TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    prev_hash TEXT NOT NULL,
    entry_hash TEXT NOT NULL
);
INSERT INTO "audit_log" VALUES(1,1798707636791,'usr_608f045d5a564a598b570ce745cb34f0','auth.bootstrap','usr_608f045d5a564a598b570ce745cb34f0','success','{"device_id":"dev_832d0f77ade74232bd1c376b6214ec05"}','0000000000000000000000000000000000000000000000000000000000000000','10855f3f31a72d97291aff480aaea7e93f7c4027e30dd1c3378552a309857027');
INSERT INTO "audit_log" VALUES(2,1798707636794,'usr_608f045d5a564a598b570ce745cb34f0','auth.invite_create','inv_b58858d4a7d242758583287cd7515c9e','success','{"role":"member","groups":[],"superseded":0}','10855f3f31a72d97291aff480aaea7e93f7c4027e30dd1c3378552a309857027','bed5a8228e817b03d65f9cb7bb9fa549a818095503b36aec77b968d0b400f98e');
INSERT INTO "audit_log" VALUES(3,1798707636797,'usr_78c684e8004e433ca2aa457cff8ab677','auth.join','inv_b58858d4a7d242758583287cd7515c9e','success','{"device_id":"dev_afd1207c460a4aa281eb7854ccf5303f","role":"member"}','bed5a8228e817b03d65f9cb7bb9fa549a818095503b36aec77b968d0b400f98e','0d61a39a443fc3d522d3c9cec0ed8cea10eb0275c0110d78c99df9dd97bef53b');
INSERT INTO "audit_log" VALUES(4,1798707636799,'usr_608f045d5a564a598b570ce745cb34f0','auth.invite_create','inv_0c74a8146a304032bbbcdd9ac52ad0c7','success','{"role":"org_admin","groups":[],"superseded":0}','0d61a39a443fc3d522d3c9cec0ed8cea10eb0275c0110d78c99df9dd97bef53b','881f9ffdf30da4212cec424edfe34ce5f1a0cbfab5a3f71da45c144ee2701646');
INSERT INTO "audit_log" VALUES(5,1798707636802,'usr_c9410138c7c8491880525cd6ac991314','auth.join','inv_0c74a8146a304032bbbcdd9ac52ad0c7','success','{"device_id":"dev_9eaf03abd45649e5a1952fa6c29aed3f","role":"org_admin"}','881f9ffdf30da4212cec424edfe34ce5f1a0cbfab5a3f71da45c144ee2701646','486a2f3a1676a7cad12592bba93e6d7475b10bd80dade86a220857bbbe69ad10');
INSERT INTO "audit_log" VALUES(6,1798707636805,'usr_608f045d5a564a598b570ce745cb34f0','auth.invite_create','inv_8b4040656d6340368444c909614ac18c','success','{"role":"external_guest","groups":[],"superseded":0}','486a2f3a1676a7cad12592bba93e6d7475b10bd80dade86a220857bbbe69ad10','a07767cf17208284f9c82713ff94f070acfcbae508ed78be127b85a7550b3b34');
INSERT INTO "audit_log" VALUES(7,1798707636808,'usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb','auth.join','inv_8b4040656d6340368444c909614ac18c','success','{"device_id":"dev_dd89c99d282147608b2982acd524d789","role":"external_guest"}','a07767cf17208284f9c82713ff94f070acfcbae508ed78be127b85a7550b3b34','f88a0114ecbcea116f524e4b342eaf2c1cd02c7bad7b35828d33ebf7db4f64fd');
INSERT INTO "audit_log" VALUES(8,1798707636810,'usr_608f045d5a564a598b570ce745cb34f0','auth.invite_create','inv_8592a578625d4361a551a82b7464eed2','success','{"role":"member","groups":[],"superseded":0}','f88a0114ecbcea116f524e4b342eaf2c1cd02c7bad7b35828d33ebf7db4f64fd','859501637e596b632aa5590588c3e9a76881f5a650d642134658a63732558077');
INSERT INTO "audit_log" VALUES(9,1798707636813,'usr_953562f4417a47529dff64d7e7328f54','auth.join','inv_8592a578625d4361a551a82b7464eed2','success','{"device_id":"dev_a94a006ded3b4ded9ce0753efe7a8f85","role":"member"}','859501637e596b632aa5590588c3e9a76881f5a650d642134658a63732558077','d12a1e3e86c8816e492bfbedf48ac240975d7bc0706d611bc1820d8c38d64d8e');
INSERT INTO "audit_log" VALUES(10,1798707636815,'usr_608f045d5a564a598b570ce745cb34f0','auth.invite_create','inv_407027e8701c4a4b904708a968f291cf','success','{"role":"member","groups":[],"superseded":0}','d12a1e3e86c8816e492bfbedf48ac240975d7bc0706d611bc1820d8c38d64d8e','0e72920ae4288b6a05cbf075b30c93699aa887837bdc66e3f43461ea0a59ef95');
INSERT INTO "audit_log" VALUES(11,1798707636818,'usr_43fba8e403b54b64b6e2b6fbd57a4f26','auth.join','inv_407027e8701c4a4b904708a968f291cf','success','{"device_id":"dev_9b29dc1c78304220a5fd990787f1e822","role":"member"}','0e72920ae4288b6a05cbf075b30c93699aa887837bdc66e3f43461ea0a59ef95','f3fc6f84ad1936eaff7229fad44e4431f14459d8837ad107ea8ed061bf52869f');
INSERT INTO "audit_log" VALUES(12,1798707636821,'usr_608f045d5a564a598b570ce745cb34f0','group.create','grp_dfd19065e2e84a37b5a020a9da721592','success','{"slug":"engineering","data_classification":"internal"}','f3fc6f84ad1936eaff7229fad44e4431f14459d8837ad107ea8ed061bf52869f','4ea2e350c3014e6ee3f1521a530fe7d53e32e69454ea5faf694b67fa06d42cad');
INSERT INTO "audit_log" VALUES(13,1798707636823,'usr_608f045d5a564a598b570ce745cb34f0','group.member_add','grp_dfd19065e2e84a37b5a020a9da721592','success','{"slug":"engineering","user_id":"usr_608f045d5a564a598b570ce745cb34f0","is_group_admin":false}','4ea2e350c3014e6ee3f1521a530fe7d53e32e69454ea5faf694b67fa06d42cad','d911bf745d061dfae8b1438187da1ecda34e068d9cef5d815fe5d19adfee52eb');
INSERT INTO "audit_log" VALUES(14,1798707636825,'usr_608f045d5a564a598b570ce745cb34f0','group.member_add','grp_dfd19065e2e84a37b5a020a9da721592','success','{"slug":"engineering","user_id":"usr_78c684e8004e433ca2aa457cff8ab677","is_group_admin":false}','d911bf745d061dfae8b1438187da1ecda34e068d9cef5d815fe5d19adfee52eb','d53eb2fb0cc610eff9a9fbb5a9148d9a8cbc941a5111b947e13c164c46073735');
INSERT INTO "audit_log" VALUES(15,1798707636828,'usr_608f045d5a564a598b570ce745cb34f0','group.member_add','grp_dfd19065e2e84a37b5a020a9da721592','success','{"slug":"engineering","user_id":"usr_c9410138c7c8491880525cd6ac991314","is_group_admin":false}','d53eb2fb0cc610eff9a9fbb5a9148d9a8cbc941a5111b947e13c164c46073735','06d6a2c5cf6a885f1b7c653f52f2531f6652486fca47615963b17ea3cf425309');
INSERT INTO "audit_log" VALUES(16,1798707636830,'usr_c9410138c7c8491880525cd6ac991314','auth.invite_create','inv_bee2be9c691541ef93484b9e66fb0cb0','success','{"role":"member","groups":[],"superseded":0}','06d6a2c5cf6a885f1b7c653f52f2531f6652486fca47615963b17ea3cf425309','e2545ab91f8a35ac79859c9e25176a6a8027689636d26fa8972527f42e213443');
INSERT INTO "audit_log" VALUES(17,1798707636833,'usr_43fba8e403b54b64b6e2b6fbd57a4f26','auth.join','inv_bee2be9c691541ef93484b9e66fb0cb0','success','{"device_id":"dev_45ca471c07d04efe82c3fab1512da725","role":"member"}','e2545ab91f8a35ac79859c9e25176a6a8027689636d26fa8972527f42e213443','f1f9c15f3ea5cc313a8f04c09fb2e48d5465569268323b4a29b39ecf3bc759ad');
INSERT INTO "audit_log" VALUES(18,1798707636837,'usr_78c684e8004e433ca2aa457cff8ab677','auth.device_approve','hst_c3d3e229cec74bca971e9a951d36e367','success','{"user_code":"GEHZ-LX6D"}','f1f9c15f3ea5cc313a8f04c09fb2e48d5465569268323b4a29b39ecf3bc759ad','181019e97218b6551ba513273d242ca6c1a767118dda851111b3da0f92660b0c');
INSERT INTO "audit_log" VALUES(19,1798707636846,'usr_608f045d5a564a598b570ce745cb34f0','room.create','room:room_77897a5da49a4cada5396e379f536ccb','allowed','{"room_id":"room_77897a5da49a4cada5396e379f536ccb","name":"Launch","kind":"group","group_slug":"engineering","max_hops":2}','181019e97218b6551ba513273d242ca6c1a767118dda851111b3da0f92660b0c','362f105520fdda5113fe96aa0883f6f64c9ff1756143368ddcfa6071cb5d49ab');
INSERT INTO "audit_log" VALUES(20,1798707636931,'usr_78c684e8004e433ca2aa457cff8ab677','room.create','room:room_36661368cc9747199c3c56423552fbd9','allowed','{"room_id":"room_36661368cc9747199c3c56423552fbd9","name":"First pair","kind":"dm","group_slug":null,"max_hops":2}','362f105520fdda5113fe96aa0883f6f64c9ff1756143368ddcfa6071cb5d49ab','e38c30b7052bdc54f252e775d789cf90c48c5e5cb5553f50a064ae682b6fd72f');
INSERT INTO "audit_log" VALUES(21,1798707636941,'usr_608f045d5a564a598b570ce745cb34f0','room.create','room:room_995b05217d704d66b0027195948a73d4','allowed','{"room_id":"room_995b05217d704d66b0027195948a73d4","name":"Three of them","kind":"dm","group_slug":null,"max_hops":2}','e38c30b7052bdc54f252e775d789cf90c48c5e5cb5553f50a064ae682b6fd72f','d74ca87e97af96f22429b5a066a492330671e74b5c8ac35e3c9b56d3d61e761f');
INSERT INTO "audit_log" VALUES(22,1798707636952,'usr_608f045d5a564a598b570ce745cb34f0','room.create','room:room_4e394bb5966a4a0a9f592d52cf0b0865','allowed','{"room_id":"room_4e394bb5966a4a0a9f592d52cf0b0865","name":"Pair in a group","kind":"dm","group_slug":"engineering","max_hops":2}','d74ca87e97af96f22429b5a066a492330671e74b5c8ac35e3c9b56d3d61e761f','10f457912a2507cb54717eeb7f844a7405e92626dd38e6e2d1aace2b39705d22');
INSERT INTO "audit_log" VALUES(23,1798707636962,'usr_608f045d5a564a598b570ce745cb34f0','room.create','room:room_85c01eea81fb4b4d844e0920780b13f1','allowed','{"room_id":"room_85c01eea81fb4b4d844e0920780b13f1","name":"With a guest","kind":"dm","group_slug":null,"max_hops":2}','10f457912a2507cb54717eeb7f844a7405e92626dd38e6e2d1aace2b39705d22','26fc186d1b51d4cbaeead7f74450f5ab2a4ca7fbf63e5833a03f2b50921c5de3');
INSERT INTO "audit_log" VALUES(24,1798707636973,'usr_78c684e8004e433ca2aa457cff8ab677','room.create','room:room_b6708acbdd5f4db2ac2ade7d5c2c6589','allowed','{"room_id":"room_b6708acbdd5f4db2ac2ade7d5c2c6589","name":"With somebody who left","kind":"dm","group_slug":null,"max_hops":2}','26fc186d1b51d4cbaeead7f74450f5ab2a4ca7fbf63e5833a03f2b50921c5de3','7bcec1bed9f8c806990fa390e6519e643ee0a2a3a59f056c54570e97990cb87e');
INSERT INTO "audit_log" VALUES(25,1798707636983,'usr_608f045d5a564a598b570ce745cb34f0','room.create','room:room_52380f9c07584ad29cca3c584d246b01','allowed','{"room_id":"room_52380f9c07584ad29cca3c584d246b01","name":"Alone","kind":"dm","group_slug":null,"max_hops":2}','7bcec1bed9f8c806990fa390e6519e643ee0a2a3a59f056c54570e97990cb87e','f293cfdf89b6fd0b50c54b35e1437515897b3c8051598693075f1bb7314c0ed2');
INSERT INTO "audit_log" VALUES(26,1798707636990,'usr_c9410138c7c8491880525cd6ac991314','room.create','room:room_6d58bf9ebab94bd8b054e639c4e20c9e','allowed','{"room_id":"room_6d58bf9ebab94bd8b054e639c4e20c9e","name":"With an administrator","kind":"dm","group_slug":null,"max_hops":2}','f293cfdf89b6fd0b50c54b35e1437515897b3c8051598693075f1bb7314c0ed2','9be68cdc01e38967941496dc8bd191606320b860725158ad85ef9e931d495eb6');
INSERT INTO "audit_log" VALUES(27,1798707636997,'usr_608f045d5a564a598b570ce745cb34f0','media.upload','med_b72f50e2a72042d3a16c6426809196df','success','{"sha256":"0c1f06bc000b0450710b648d942c7dcf49d0d6da5a700b5a970605b3202df71e","size_bytes":18,"content_type":"text/plain"}','9be68cdc01e38967941496dc8bd191606320b860725158ad85ef9e931d495eb6','c4e3daad7caf65120174f2892f61ee50d52db27c4a32296c4343b265e0b518f6');
INSERT INTO "audit_log" VALUES(28,1798707637001,'usr_608f045d5a564a598b570ce745cb34f0','artifact.create','art_a45f1af7cfab42e3ac3a2f57adc9839f','success','{"scope":"org","sha256":"ce95b2440d6ad1c11d8f903d854d93ae96d36fa15d39f4fcebfbdc2d3f11cc08"}','c4e3daad7caf65120174f2892f61ee50d52db27c4a32296c4343b265e0b518f6','dd9cc4414808f2b1849fe87f0725607d84c89f54b216cceda55f39f0a5b7cc3b');
INSERT INTO "audit_log" VALUES(29,1798707637118,'usr_608f045d5a564a598b570ce745cb34f0','artifact.update','art_a45f1af7cfab42e3ac3a2f57adc9839f','success','{"revision":2,"sha256":"e1474dfd6b91269d902f52cef27456ed5575aab22298d2831f5273309792c2ef"}','dd9cc4414808f2b1849fe87f0725607d84c89f54b216cceda55f39f0a5b7cc3b','44af38fd64434f8c9b758e3c7c8811abe8086312ba54854eecf6f061c53540f8');
INSERT INTO "audit_log" VALUES(30,1798707637121,'usr_608f045d5a564a598b570ce745cb34f0','artifact.create','art_0d0ae63d9d3a47b09cb06edb3a7d768b','success','{"scope":"org","sha256":"0c1f06bc000b0450710b648d942c7dcf49d0d6da5a700b5a970605b3202df71e"}','44af38fd64434f8c9b758e3c7c8811abe8086312ba54854eecf6f061c53540f8','5570721e3f9cd64cf232241ff0204ac9ac94b6d1693905cf9693e3e868ca9731');
INSERT INTO "audit_log" VALUES(31,1798707637124,'usr_78c684e8004e433ca2aa457cff8ab677','artifact.create','art_3a9cafa821ee41ebb099edbf562f13ff','success','{"scope":"private","sha256":"598690c2170aff765b3156741bee6d7346315c4c6b2efb2212edb8d90f45fb99"}','5570721e3f9cd64cf232241ff0204ac9ac94b6d1693905cf9693e3e868ca9731','6884cb57c84059b759827739e289fc33aa980733601571b337ca34d7328497e6');
INSERT INTO "audit_log" VALUES(32,1798707637132,'usr_608f045d5a564a598b570ce745cb34f0','user_offboarded','usr_953562f4417a47529dff64d7e7328f54','success','{"actor":"usr_608f045d5a564a598b570ce745cb34f0","target":"usr_953562f4417a47529dff64d7e7328f54","counts":{"devices":1,"sessions":1,"tokens":2,"host_tokens":0,"device_approvals":0,"connectors":0,"invites":0,"raw_grants":0,"hosts":0,"pending_hosts":0,"groups":0,"rooms":1,"artifact_grants":0,"mcp_approvals":0,"scim_tokens":0},"was_active":true}','6884cb57c84059b759827739e289fc33aa980733601571b337ca34d7328497e6','064d74abac259470100c79458baab59d19d3c246032566dcb100a93b90af5cb4');
INSERT INTO "audit_log" VALUES(33,1798707637132,'usr_608f045d5a564a598b570ce745cb34f0','user.patch','usr_953562f4417a47529dff64d7e7328f54','success','{"previous_role":"member","previous_active":true,"role":"member","active":false}','064d74abac259470100c79458baab59d19d3c246032566dcb100a93b90af5cb4','be2ced45ffc40ee7f2c7d7c2a7db7d39e85e43cf9a941b6a25cd4fbe4f8d7411');
INSERT INTO "audit_log" VALUES(34,1798707637135,'usr_608f045d5a564a598b570ce745cb34f0','auth.invite_create','inv_dd6815fc8b074fc5933e7e1dfffe870f','success','{"role":"member","groups":[],"superseded":0}','be2ced45ffc40ee7f2c7d7c2a7db7d39e85e43cf9a941b6a25cd4fbe4f8d7411','e93d658e48e04d178b8cdbec385f3ace9d69688d3326e2c0ccf3e77cd994e8f0');
CREATE TABLE compliance_attestations (
            setting_key TEXT PRIMARY KEY, clause TEXT NOT NULL, owner TEXT NOT NULL,
            reviewed_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL,
            recorded_by TEXT NOT NULL, recorded_at_ms INTEGER NOT NULL);
CREATE TABLE compliance_profile (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), profile_json TEXT NOT NULL);
CREATE TABLE connector_approvals(
 id TEXT PRIMARY KEY,server_id TEXT NOT NULL,tool_name TEXT NOT NULL,arguments_json TEXT NOT NULL,
 requested_by_user_id TEXT NOT NULL,agent_id TEXT NOT NULL,status TEXT NOT NULL,
 resolved_by_user_id TEXT,resolved_at INTEGER,expires_at INTEGER NOT NULL,created_at INTEGER NOT NULL,
 binding TEXT NOT NULL
);
CREATE TABLE connector_audit(
 seq INTEGER PRIMARY KEY AUTOINCREMENT,at INTEGER NOT NULL,who TEXT NOT NULL,id TEXT NOT NULL,event TEXT NOT NULL,detail TEXT
);
CREATE TABLE connector_catalog(
 id TEXT PRIMARY KEY, config TEXT NOT NULL, revision TEXT NOT NULL
);
CREATE TABLE connector_client_issuers(
 resource TEXT NOT NULL,client_id TEXT NOT NULL,issuer TEXT NOT NULL,
 PRIMARY KEY(resource,client_id)
);
CREATE TABLE connector_grants(
 who TEXT NOT NULL,id TEXT NOT NULL,secret BLOB NOT NULL,login TEXT NOT NULL,
 tools TEXT NOT NULL DEFAULT '[]',PRIMARY KEY(who,id)
);
CREATE TABLE connector_key_check(
 singleton INTEGER PRIMARY KEY CHECK(singleton=1),probe BLOB NOT NULL
);
CREATE TABLE connector_pending(
 who TEXT NOT NULL,id TEXT NOT NULL,state TEXT NOT NULL,secret BLOB NOT NULL,
 expires INTEGER NOT NULL,
 PRIMARY KEY(who,id)
);
CREATE TABLE connector_revocations(
 seq INTEGER PRIMARY KEY AUTOINCREMENT,who TEXT NOT NULL,id TEXT NOT NULL,secret BLOB NOT NULL
);
CREATE TABLE control_generation (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), revision INTEGER NOT NULL);
INSERT INTO "control_generation" VALUES(1,26);
CREATE TABLE desk_approvals (
    id TEXT PRIMARY KEY,
    desk_id TEXT NOT NULL,
    group_id TEXT NOT NULL,
    requester_id TEXT NOT NULL,
    question TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','approved','rejected')),
    resolved_at INTEGER,
    FOREIGN KEY(desk_id,group_id) REFERENCES front_desks(id,group_id) ON DELETE CASCADE,
    FOREIGN KEY(group_id,requester_id) REFERENCES group_members(group_id,user_id) ON DELETE CASCADE
);
CREATE TABLE desk_publications (
    desk_id TEXT NOT NULL REFERENCES front_desks(id) ON DELETE CASCADE,
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    PRIMARY KEY(desk_id,artifact_id)
);
CREATE TABLE device_auth_sessions (
    device_code TEXT PRIMARY KEY,
    user_code TEXT NOT NULL UNIQUE,
    host_name TEXT NOT NULL,
    host_public_key TEXT,
    mode TEXT NOT NULL,
    status TEXT NOT NULL,
    approved_by_user_id TEXT,
    host_id TEXT,
    host_token TEXT,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    public_key TEXT,
    revoked INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
INSERT INTO "devices" VALUES('dev_832d0f77ade74232bd1c376b6214ec05','usr_608f045d5a564a598b570ce745cb34f0','alice phone',NULL,0,1798707636791);
INSERT INTO "devices" VALUES('dev_afd1207c460a4aa281eb7854ccf5303f','usr_78c684e8004e433ca2aa457cff8ab677','bob phone',NULL,0,1798707636796);
INSERT INTO "devices" VALUES('dev_9eaf03abd45649e5a1952fa6c29aed3f','usr_c9410138c7c8491880525cd6ac991314','carol phone',NULL,0,1798707636802);
INSERT INTO "devices" VALUES('dev_dd89c99d282147608b2982acd524d789','usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb','dave phone',NULL,0,1798707636807);
INSERT INTO "devices" VALUES('dev_a94a006ded3b4ded9ce0753efe7a8f85','usr_953562f4417a47529dff64d7e7328f54','erin phone',NULL,1,1798707636812);
INSERT INTO "devices" VALUES('dev_9b29dc1c78304220a5fd990787f1e822','usr_43fba8e403b54b64b6e2b6fbd57a4f26','frank phone',NULL,0,1798707636818);
INSERT INTO "devices" VALUES('dev_45ca471c07d04efe82c3fab1512da725','usr_43fba8e403b54b64b6e2b6fbd57a4f26','frank desktop',NULL,0,1798707636833);
CREATE TABLE edge_sends (
    id TEXT PRIMARY KEY,
    member TEXT NOT NULL,
    host TEXT NOT NULL,
    binding TEXT NOT NULL,
    actor TEXT NOT NULL,
    session TEXT NOT NULL,
    client_msg_id TEXT NOT NULL,
    digest TEXT NOT NULL,
    payload TEXT,
    created INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN
        ('buffered_at_edge','dispatched','delivered','failed','revoked')),
    receipt TEXT,
    error TEXT,
    UNIQUE(member,host,session,client_msg_id)
);
CREATE TABLE edge_wakes (
    host TEXT PRIMARY KEY,
    member TEXT NOT NULL,
    binding TEXT NOT NULL,
    actor TEXT NOT NULL,
    started INTEGER NOT NULL,
    ready INTEGER,
    hooked INTEGER NOT NULL DEFAULT 0,
    due INTEGER,
    lease TEXT,
    window_start INTEGER NOT NULL DEFAULT 0,
    intents INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE front_desks (
    id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    accepted INTEGER NOT NULL CHECK(accepted IN (0,1)),
    UNIQUE(id,group_id),
    FOREIGN KEY(group_id,owner_user_id) REFERENCES group_members(group_id,user_id) ON DELETE CASCADE
);
CREATE TABLE group_members (
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    is_group_admin INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (group_id, user_id)
);
INSERT INTO "group_members" VALUES('grp_dfd19065e2e84a37b5a020a9da721592','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "group_members" VALUES('grp_dfd19065e2e84a37b5a020a9da721592','usr_78c684e8004e433ca2aa457cff8ab677',0);
INSERT INTO "group_members" VALUES('grp_dfd19065e2e84a37b5a020a9da721592','usr_c9410138c7c8491880525cd6ac991314',0);
CREATE TABLE groups (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    data_classification TEXT NOT NULL DEFAULT 'internal',
    policy_json TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL
);
INSERT INTO "groups" VALUES('grp_dfd19065e2e84a37b5a020a9da721592','engineering','Engineering','internal','{}',1798707636820);
CREATE TABLE host_activity (
    host_id TEXT PRIMARY KEY REFERENCES managed_hosts(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL REFERENCES tokens(token_hash) ON DELETE CASCADE,
    revision TEXT NOT NULL,
    due_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE host_jobs (
    host_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    phase TEXT NOT NULL CHECK (phase IN ('pending','ready','stopping','stopped')),
    developer INTEGER NOT NULL DEFAULT 0,
    org_hash TEXT,
    authority TEXT,
    pending_secret TEXT,
    owner_hash TEXT UNIQUE,
    lease TEXT,
    lease_until INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE host_reservations (
    org_id TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    host_id TEXT NOT NULL UNIQUE,
    PRIMARY KEY (org_id,user_id)
);
CREATE TABLE invites (
    id TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL,
    groups_json TEXT NOT NULL DEFAULT '[]',
    room_ids_json TEXT NOT NULL DEFAULT '[]',
    expires_at INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0,
    created_by TEXT,
    created_at INTEGER NOT NULL
, revoked INTEGER NOT NULL DEFAULT 0, target_user_id TEXT);
INSERT INTO "invites" VALUES('inv_b58858d4a7d242758583287cd7515c9e','6bdf7e60bfd1fd146f5a7165950b40cbff81cba327f860a9e79c5af0800a98b4','bob@example.test','bob','member','[]','[]',3375507636794,1,'usr_608f045d5a564a598b570ce745cb34f0',1798707636794,0,NULL);
INSERT INTO "invites" VALUES('inv_0c74a8146a304032bbbcdd9ac52ad0c7','0e65ad50c4a01d333e5810519487072950eca4a6162e21817b16fadb56d15374','carol@example.test','carol','org_admin','[]','[]',3375507636799,1,'usr_608f045d5a564a598b570ce745cb34f0',1798707636799,0,NULL);
INSERT INTO "invites" VALUES('inv_8b4040656d6340368444c909614ac18c','a30a73f1eb6c00e47d423016ad2d9ce111adb04ee26999741b9955ffd4706697','dave@example.test','dave','external_guest','[]','[]',3375507636805,1,'usr_608f045d5a564a598b570ce745cb34f0',1798707636805,0,NULL);
INSERT INTO "invites" VALUES('inv_8592a578625d4361a551a82b7464eed2','032e1fca1a6f10b50efb1f019b148b08c033e79abc35e8cb98d6d2c98c0d399e','erin@example.test','erin','member','[]','[]',3375507636810,1,'usr_608f045d5a564a598b570ce745cb34f0',1798707636810,0,NULL);
INSERT INTO "invites" VALUES('inv_407027e8701c4a4b904708a968f291cf','462c225e18d77d028417609e1e25d9a5e3a8916ca959bf73582dc471b1502af1','frank@example.test','frank','member','[]','[]',3375507636815,1,'usr_608f045d5a564a598b570ce745cb34f0',1798707636815,0,NULL);
INSERT INTO "invites" VALUES('inv_bee2be9c691541ef93484b9e66fb0cb0','8341b28c1934e7aa2fad7609b250fdfe16f3729c534d882946219e8528d799df','frank@example.test','frank','member','[]','[]',3375507636830,1,'usr_c9410138c7c8491880525cd6ac991314',1798707636830,0,'usr_43fba8e403b54b64b6e2b6fbd57a4f26');
INSERT INTO "invites" VALUES('inv_dd6815fc8b074fc5933e7e1dfffe870f','9358caeeb23ebb2f00e8a336fbb12f8be26366e78f753152b3771b6bcd0335d3','grace@example.test','grace','member','[]','["room_4e394bb5966a4a0a9f592d52cf0b0865","room_77897a5da49a4cada5396e379f536ccb"]',4102444800000,0,'usr_608f045d5a564a598b570ce745cb34f0',1798707637135,0,NULL);
CREATE TABLE login_boundaries (
    generation INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL UNIQUE
);
INSERT INTO "login_boundaries" VALUES(1,'usr_953562f4417a47529dff64d7e7328f54');
CREATE TABLE login_issuers (
    user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    issuer TEXT NOT NULL
);
CREATE TABLE login_starts (
    state TEXT PRIMARY KEY REFERENCES oidc_states(state) ON DELETE CASCADE,
    generation INTEGER NOT NULL
);
CREATE TABLE managed_hosts (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    user_id TEXT,
    group_slug TEXT,
    host_name TEXT NOT NULL,
    host_url TEXT NOT NULL,
    host_token_enc TEXT NOT NULL DEFAULT '',
    host_mode TEXT NOT NULL DEFAULT 'managed',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
, disabled INTEGER NOT NULL DEFAULT 0);
CREATE TABLE mcp_approvals (
    id TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL,
    requested_by_user_id TEXT NOT NULL,
    agent_id TEXT,
    status TEXT NOT NULL,
    resolved_by_user_id TEXT,
    resolved_at INTEGER,
    expires_at INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE mcp_servers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    transport TEXT NOT NULL,
    url TEXT,
    command TEXT,
    args_json TEXT NOT NULL DEFAULT '[]',
    scope TEXT NOT NULL,
    policy TEXT NOT NULL,
    auth_mode TEXT NOT NULL DEFAULT 'none',
    enabled INTEGER NOT NULL DEFAULT 1,
    allowed_tools_json TEXT NOT NULL DEFAULT '[]',
    requires_approval_tools_json TEXT NOT NULL DEFAULT '[]',
    upstream_headers_json TEXT NOT NULL DEFAULT '{}',
    created_by TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE media_blobs (
    id TEXT PRIMARY KEY,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    content_type TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (sha256, content_type)
);
INSERT INTO "media_blobs" VALUES('med_b72f50e2a72042d3a16c6426809196df','0c1f06bc000b0450710b648d942c7dcf49d0d6da5a700b5a970605b3202df71e',18,'text/plain',1798707636997);
CREATE TABLE media_uploads (
    media_id TEXT NOT NULL REFERENCES media_blobs(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    PRIMARY KEY (media_id, user_id)
);
INSERT INTO "media_uploads" VALUES('med_b72f50e2a72042d3a16c6426809196df','usr_608f045d5a564a598b570ce745cb34f0');
CREATE TABLE oidc_states (
    state TEXT PRIMARY KEY,
    redirect_uri TEXT NOT NULL,
    code_challenge TEXT NOT NULL,
    code_challenge_method TEXT NOT NULL,
    device_name TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE org_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    artifact_id TEXT REFERENCES artifacts(id) ON DELETE CASCADE,
    room_id TEXT REFERENCES rooms(id) ON DELETE CASCADE,
    message_seq INTEGER UNIQUE,
    data_json TEXT NOT NULL
);
INSERT INTO "org_events" VALUES(1,'room_notice',NULL,'room_77897a5da49a4cada5396e379f536ccb',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_77897a5da49a4cada5396e379f536ccb","notice":"created","seq":null,"ts_ms":1798707636846}');
INSERT INTO "org_events" VALUES(2,'room_notice',NULL,'room_77897a5da49a4cada5396e379f536ccb',1,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_77897a5da49a4cada5396e379f536ccb","notice":"message","seq":1,"ts_ms":1798707636849}');
INSERT INTO "org_events" VALUES(3,'room_notice',NULL,'room_77897a5da49a4cada5396e379f536ccb',2,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_77897a5da49a4cada5396e379f536ccb","notice":"message","seq":2,"ts_ms":1798707636922}');
INSERT INTO "org_events" VALUES(4,'room_notice',NULL,'room_36661368cc9747199c3c56423552fbd9',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_36661368cc9747199c3c56423552fbd9","notice":"created","seq":null,"ts_ms":1798707636930}');
INSERT INTO "org_events" VALUES(5,'room_notice',NULL,'room_36661368cc9747199c3c56423552fbd9',3,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_36661368cc9747199c3c56423552fbd9","notice":"message","seq":3,"ts_ms":1798707636933}');
INSERT INTO "org_events" VALUES(6,'room_notice',NULL,'room_995b05217d704d66b0027195948a73d4',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_995b05217d704d66b0027195948a73d4","notice":"created","seq":null,"ts_ms":1798707636941}');
INSERT INTO "org_events" VALUES(7,'room_notice',NULL,'room_995b05217d704d66b0027195948a73d4',4,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_995b05217d704d66b0027195948a73d4","notice":"message","seq":4,"ts_ms":1798707636944}');
INSERT INTO "org_events" VALUES(8,'room_notice',NULL,'room_4e394bb5966a4a0a9f592d52cf0b0865',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_4e394bb5966a4a0a9f592d52cf0b0865","notice":"created","seq":null,"ts_ms":1798707636951}');
INSERT INTO "org_events" VALUES(9,'room_notice',NULL,'room_4e394bb5966a4a0a9f592d52cf0b0865',5,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_4e394bb5966a4a0a9f592d52cf0b0865","notice":"message","seq":5,"ts_ms":1798707636955}');
INSERT INTO "org_events" VALUES(10,'room_notice',NULL,'room_85c01eea81fb4b4d844e0920780b13f1',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_85c01eea81fb4b4d844e0920780b13f1","notice":"created","seq":null,"ts_ms":1798707636962}');
INSERT INTO "org_events" VALUES(11,'room_notice',NULL,'room_85c01eea81fb4b4d844e0920780b13f1',6,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_85c01eea81fb4b4d844e0920780b13f1","notice":"message","seq":6,"ts_ms":1798707636965}');
INSERT INTO "org_events" VALUES(12,'room_notice',NULL,'room_b6708acbdd5f4db2ac2ade7d5c2c6589',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_b6708acbdd5f4db2ac2ade7d5c2c6589","notice":"created","seq":null,"ts_ms":1798707636972}');
INSERT INTO "org_events" VALUES(13,'room_notice',NULL,'room_b6708acbdd5f4db2ac2ade7d5c2c6589',7,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_b6708acbdd5f4db2ac2ade7d5c2c6589","notice":"message","seq":7,"ts_ms":1798707636975}');
INSERT INTO "org_events" VALUES(14,'room_notice',NULL,'room_52380f9c07584ad29cca3c584d246b01',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_52380f9c07584ad29cca3c584d246b01","notice":"created","seq":null,"ts_ms":1798707636983}');
INSERT INTO "org_events" VALUES(15,'room_notice',NULL,'room_6d58bf9ebab94bd8b054e639c4e20c9e',NULL,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_6d58bf9ebab94bd8b054e639c4e20c9e","notice":"created","seq":null,"ts_ms":1798707636990}');
INSERT INTO "org_events" VALUES(16,'room_notice',NULL,'room_6d58bf9ebab94bd8b054e639c4e20c9e',8,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_6d58bf9ebab94bd8b054e639c4e20c9e","notice":"message","seq":8,"ts_ms":1798707636993}');
INSERT INTO "org_events" VALUES(17,'artifact_created','art_a45f1af7cfab42e3ac3a2f57adc9839f',NULL,NULL,'{"artifact_id":"art_a45f1af7cfab42e3ac3a2f57adc9839f","org_id":"org_dbd338a1c7994c32aad8b8232839cae9","revision":1,"updated_at":1798707637001,"updated_by":"usr_608f045d5a564a598b570ce745cb34f0","title":"Launch plan","content_type":"text/markdown","media_id":null,"sha256":"ce95b2440d6ad1c11d8f903d854d93ae96d36fa15d39f4fcebfbdc2d3f11cc08","source_room_id":null}');
INSERT INTO "org_events" VALUES(18,'artifact_updated','art_a45f1af7cfab42e3ac3a2f57adc9839f',NULL,NULL,'{"artifact_id":"art_a45f1af7cfab42e3ac3a2f57adc9839f","org_id":"org_dbd338a1c7994c32aad8b8232839cae9","revision":2,"updated_at":1798707637118,"updated_by":"usr_608f045d5a564a598b570ce745cb34f0","title":"Launch plan","content_type":"text/markdown","media_id":null,"sha256":"e1474dfd6b91269d902f52cef27456ed5575aab22298d2831f5273309792c2ef","source_room_id":null}');
INSERT INTO "org_events" VALUES(19,'artifact_created','art_0d0ae63d9d3a47b09cb06edb3a7d768b','room_4e394bb5966a4a0a9f592d52cf0b0865',NULL,'{"artifact_id":"art_0d0ae63d9d3a47b09cb06edb3a7d768b","org_id":"org_dbd338a1c7994c32aad8b8232839cae9","revision":1,"updated_at":1798707637121,"updated_by":"usr_608f045d5a564a598b570ce745cb34f0","title":"Marigold notes","content_type":"text/plain","media_id":"med_b72f50e2a72042d3a16c6426809196df","sha256":"0c1f06bc000b0450710b648d942c7dcf49d0d6da5a700b5a970605b3202df71e","source_room_id":"room_4e394bb5966a4a0a9f592d52cf0b0865"}');
INSERT INTO "org_events" VALUES(20,'artifact_created','art_3a9cafa821ee41ebb099edbf562f13ff','room_4e394bb5966a4a0a9f592d52cf0b0865',NULL,'{"artifact_id":"art_3a9cafa821ee41ebb099edbf562f13ff","org_id":"org_dbd338a1c7994c32aad8b8232839cae9","revision":1,"updated_at":1798707637124,"updated_by":"usr_78c684e8004e433ca2aa457cff8ab677","title":"Private draft","content_type":"text/markdown","media_id":null,"sha256":"598690c2170aff765b3156741bee6d7346315c4c6b2efb2212edb8d90f45fb99","source_room_id":"room_4e394bb5966a4a0a9f592d52cf0b0865"}');
INSERT INTO "org_events" VALUES(21,'room_notice',NULL,'room_4e394bb5966a4a0a9f592d52cf0b0865',9,'{"org_id":"org_dbd338a1c7994c32aad8b8232839cae9","room_id":"room_4e394bb5966a4a0a9f592d52cf0b0865","notice":"message","seq":9,"ts_ms":1798707637127}');
CREATE TABLE org_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT INTO "org_meta" VALUES('group_slugs_unique','1');
INSERT INTO "org_meta" VALUES('org_id','org_dbd338a1c7994c32aad8b8232839cae9');
INSERT INTO "org_meta" VALUES('org_name','org-alpha');
INSERT INTO "org_meta" VALUES('policy_revision','5');
INSERT INTO "org_meta" VALUES('bootstrapped','1');
CREATE TABLE raw_model_grants (
    group_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    PRIMARY KEY (group_id, user_id),
    FOREIGN KEY (group_id, user_id) REFERENCES group_members(group_id, user_id) ON DELETE CASCADE
);
CREATE TABLE room_members (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    is_guest INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (room_id, user_id)
);
INSERT INTO "room_members" VALUES('room_77897a5da49a4cada5396e379f536ccb','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "room_members" VALUES('room_77897a5da49a4cada5396e379f536ccb','usr_78c684e8004e433ca2aa457cff8ab677',0);
INSERT INTO "room_members" VALUES('room_36661368cc9747199c3c56423552fbd9','usr_78c684e8004e433ca2aa457cff8ab677',0);
INSERT INTO "room_members" VALUES('room_36661368cc9747199c3c56423552fbd9','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "room_members" VALUES('room_995b05217d704d66b0027195948a73d4','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "room_members" VALUES('room_995b05217d704d66b0027195948a73d4','usr_78c684e8004e433ca2aa457cff8ab677',0);
INSERT INTO "room_members" VALUES('room_995b05217d704d66b0027195948a73d4','usr_c9410138c7c8491880525cd6ac991314',0);
INSERT INTO "room_members" VALUES('room_4e394bb5966a4a0a9f592d52cf0b0865','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "room_members" VALUES('room_4e394bb5966a4a0a9f592d52cf0b0865','usr_78c684e8004e433ca2aa457cff8ab677',0);
INSERT INTO "room_members" VALUES('room_85c01eea81fb4b4d844e0920780b13f1','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "room_members" VALUES('room_85c01eea81fb4b4d844e0920780b13f1','usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb',1);
INSERT INTO "room_members" VALUES('room_b6708acbdd5f4db2ac2ade7d5c2c6589','usr_78c684e8004e433ca2aa457cff8ab677',0);
INSERT INTO "room_members" VALUES('room_52380f9c07584ad29cca3c584d246b01','usr_608f045d5a564a598b570ce745cb34f0',0);
INSERT INTO "room_members" VALUES('room_6d58bf9ebab94bd8b054e639c4e20c9e','usr_c9410138c7c8491880525cd6ac991314',0);
INSERT INTO "room_members" VALUES('room_6d58bf9ebab94bd8b054e639c4e20c9e','usr_43fba8e403b54b64b6e2b6fbd57a4f26',0);
CREATE TABLE room_messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    from_user_id TEXT NOT NULL,
    from_display_name TEXT NOT NULL,
    from_agent TEXT,
    trust_tier TEXT NOT NULL,
    body TEXT NOT NULL,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    reply_to TEXT,
    hop_count INTEGER NOT NULL DEFAULT 0,
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    ts_ms INTEGER NOT NULL,
    org_signature TEXT NOT NULL
);
INSERT INTO "room_messages" VALUES(1,'msg_e627433848e24696bfc4e63bc022008d','room_77897a5da49a4cada5396e379f536ccb','usr_608f045d5a564a598b570ce745cb34f0','alice',NULL,'internal','Who tests the build?','[]',NULL,0,'[]',1798707636849,'QuWxlOjS0Rty3cCKlblYe9fZuTeG1fmBJZnkLVzhSF5kjGoRhkObamQpRgojRPT/3wlij8JPHXimXLaEJgGWBA==');
INSERT INTO "room_messages" VALUES(2,'msg_ffc00b941ed74b198cc409d7861a0d4e','room_77897a5da49a4cada5396e379f536ccb','usr_78c684e8004e433ca2aa457cff8ab677','bob',NULL,'internal','I do.','[]',NULL,0,'[]',1798707636922,'DwUnUkdmoCkT1o9WurA3vpERmibPzHPNxAbeF89mASWmZGdyJbp7TMSDQbibaUkwebZdMP7McYby1co1B3R1Cw==');
INSERT INTO "room_messages" VALUES(3,'msg_f8ce95b44f07482f82ff1ca66421928d','room_36661368cc9747199c3c56423552fbd9','usr_78c684e8004e433ca2aa457cff8ab677','bob',NULL,'internal','An earlier word between two','[]',NULL,0,'[]',1798707636933,'BhZ5gLiIRZQegbhCfelfQa6UwxVFETBEmTk1DrCxnVhWsYQlRnoot2s9h4TkQ/fcF4mybNILIWuWBo1S/NO5Cg==');
INSERT INTO "room_messages" VALUES(4,'msg_6c9a57c71a614f3f9db1b058c05a4fed','room_995b05217d704d66b0027195948a73d4','usr_c9410138c7c8491880525cd6ac991314','carol',NULL,'internal','The three of us','[]',NULL,0,'[]',1798707636944,'czzPzAhQwPcGI5tNkMxEMi8VWSLX1DPU8Zj1F6dbbgWR6OroLqp7vF8fKHrpg8hd2n360T1x07/6EXbUFjy5Dg==');
INSERT INTO "room_messages" VALUES(5,'msg_c218ae2c63244cc092cb98373a8171d2','room_4e394bb5966a4a0a9f592d52cf0b0865','usr_608f045d5a564a598b570ce745cb34f0','alice',NULL,'internal','The marigold launch is on Friday','[]',NULL,0,'[]',1798707636955,'00XYeoN5CavZJ5y9SFMlj++UwkMTpPPRjY+VFQoqc7n08fUL8Bz9Xq3GQLO0DYOctkWWVRIq5O+0cj3qBt2YBA==');
INSERT INTO "room_messages" VALUES(6,'msg_b92e9b27a38f4cdd80657cd160f027b0','room_85c01eea81fb4b4d844e0920780b13f1','usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb','dave',NULL,'external_peer','A word from outside','[]',NULL,0,'[]',1798707636965,'qVQ3PmvpvJCT+takNo+WnLfO8Kp5+nnH8Int3xHJAapxMi+zxq9OFuImfr3iW626iNTvuWyKSqMH68xBvfirAw==');
INSERT INTO "room_messages" VALUES(7,'msg_fea9602091b8466b9f370cb3936c6aa1','room_b6708acbdd5f4db2ac2ade7d5c2c6589','usr_953562f4417a47529dff64d7e7328f54','erin',NULL,'internal','A last word','[]',NULL,0,'[]',1798707636975,'3TPjWF/tJ2NWD0JJxLWNF6HsGqjJibWSKfimJehEYgN7/TssJ/yvLvr0LhP0DzQrr+jBAmlZAaxxy3sectamBw==');
INSERT INTO "room_messages" VALUES(8,'msg_a75f10c0f40242c2814d7cf3274bf843','room_6d58bf9ebab94bd8b054e639c4e20c9e','usr_43fba8e403b54b64b6e2b6fbd57a4f26','frank',NULL,'internal','To the administrator','[]',NULL,0,'[]',1798707636993,'1bfjEVt59FAzqTeOkr1FJw5AU8+cOmQqY2f9f4em4D+OzV66R2vVVtDAzok221mCKzgNrsRnZDGL6T5P73RuAA==');
INSERT INTO "room_messages" VALUES(9,'msg_8a134dcb866349c7aabee2b7c6fc0323','room_4e394bb5966a4a0a9f592d52cf0b0865','usr_608f045d5a564a598b570ce745cb34f0','alice',NULL,'internal','The notes','[]',NULL,0,'["art_0d0ae63d9d3a47b09cb06edb3a7d768b"]',1798707637127,'xlBJEGEYaE1Z1yKSy/d7rOcHIRym+gxeObxz5OSqvaLJ0H8W343KqW2kVisI+XvWiDfru23waEnVBxkgy8oxCw==');
CREATE TABLE rooms (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    group_slug TEXT,
    max_hops INTEGER NOT NULL DEFAULT 2,
    stopped INTEGER NOT NULL DEFAULT 0,
    created_by TEXT,
    created_at INTEGER NOT NULL
);
INSERT INTO "rooms" VALUES('room_77897a5da49a4cada5396e379f536ccb','Launch','group','engineering',2,0,'usr_608f045d5a564a598b570ce745cb34f0',1798707636846);
INSERT INTO "rooms" VALUES('room_36661368cc9747199c3c56423552fbd9','First pair','dm',NULL,2,0,'usr_78c684e8004e433ca2aa457cff8ab677',1798707636930);
INSERT INTO "rooms" VALUES('room_995b05217d704d66b0027195948a73d4','Three of them','dm',NULL,2,0,'usr_608f045d5a564a598b570ce745cb34f0',1798707636941);
INSERT INTO "rooms" VALUES('room_4e394bb5966a4a0a9f592d52cf0b0865','Pair in a group','dm','engineering',2,0,'usr_608f045d5a564a598b570ce745cb34f0',1798707636951);
INSERT INTO "rooms" VALUES('room_85c01eea81fb4b4d844e0920780b13f1','With a guest','dm',NULL,2,0,'usr_608f045d5a564a598b570ce745cb34f0',1798707636962);
INSERT INTO "rooms" VALUES('room_b6708acbdd5f4db2ac2ade7d5c2c6589','With somebody who left','dm',NULL,2,0,'usr_78c684e8004e433ca2aa457cff8ab677',1798707636972);
INSERT INTO "rooms" VALUES('room_52380f9c07584ad29cca3c584d246b01','Alone','dm',NULL,2,0,'usr_608f045d5a564a598b570ce745cb34f0',1798707636983);
INSERT INTO "rooms" VALUES('room_6d58bf9ebab94bd8b054e639c4e20c9e','With an administrator','dm',NULL,2,0,'usr_c9410138c7c8491880525cd6ac991314',1798707636990);
CREATE TABLE routing_policies (
    scope TEXT PRIMARY KEY,
    policy_json TEXT NOT NULL,
    updated_by TEXT,
    updated_at_ms INTEGER NOT NULL
);
CREATE TABLE runners (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    groups_json TEXT NOT NULL DEFAULT '[]',
    enrollment_token_hash TEXT NOT NULL UNIQUE,
    enrolled INTEGER NOT NULL DEFAULT 0,
    host_public_key TEXT,
    created_at INTEGER NOT NULL
, enrollment_expires_at INTEGER NOT NULL DEFAULT 0, revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE shared_agents (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    group_slug TEXT NOT NULL,
    mode TEXT NOT NULL,
    summary TEXT NOT NULL,
    skills_json TEXT NOT NULL DEFAULT '[]',
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    transcript_json TEXT NOT NULL DEFAULT '[]',
    redactions_count INTEGER NOT NULL DEFAULT 0,
    redacted_fields_json TEXT NOT NULL DEFAULT '[]',
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE skill_proposals (
    id TEXT PRIMARY KEY,
    proposer_id TEXT NOT NULL REFERENCES users(id),
    scope TEXT NOT NULL,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT NOT NULL,
    content TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','approved','rejected','withdrawn')),
    reviewer_id TEXT REFERENCES users(id),
    reviewed_at INTEGER,
    skill_id TEXT UNIQUE,
    CHECK ((status = 'approved') = (skill_id IS NOT NULL))
);
CREATE TABLE skill_subscriptions (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    PRIMARY KEY(user_id,scope)
);
CREATE TABLE skills (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    scope TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    policy TEXT NOT NULL DEFAULT 'approved',
    enabled INTEGER NOT NULL DEFAULT 1,
    tags_json TEXT NOT NULL DEFAULT '[]',
    content TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    created_by TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(name, version, scope)
);
CREATE TABLE tokens (
    token_hash TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
    device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
    host_id TEXT,
    revoked INTEGER NOT NULL DEFAULT 0,
    used INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
, approved_by_device_id TEXT);
INSERT INTO "tokens" VALUES('c26a7f01074b72beff2295b5cb02eb0b0fa871f4aca30367c51ffcd0c68d4832','access','usr_608f045d5a564a598b570ce745cb34f0','dev_832d0f77ade74232bd1c376b6214ec05',NULL,0,0,4102444800000,1798707636791,NULL);
INSERT INTO "tokens" VALUES('d13871d5173e396e4814ed2fcd507eec97658a96a2c885d77e4a14822dd30eb8','refresh','usr_608f045d5a564a598b570ce745cb34f0','dev_832d0f77ade74232bd1c376b6214ec05',NULL,0,0,1801299636791,1798707636791,NULL);
INSERT INTO "tokens" VALUES('1ccf8933062b5a156c5f57ad39314916ec1cbf46db164a70721323b8523c7068','access','usr_78c684e8004e433ca2aa457cff8ab677','dev_afd1207c460a4aa281eb7854ccf5303f',NULL,0,0,4102444800000,1798707636797,NULL);
INSERT INTO "tokens" VALUES('5d9408eb9e0237307aedede675d0afd53e0f32d8891a8cee5c2c3c9ec846a2eb','refresh','usr_78c684e8004e433ca2aa457cff8ab677','dev_afd1207c460a4aa281eb7854ccf5303f',NULL,0,0,1801299636797,1798707636797,NULL);
INSERT INTO "tokens" VALUES('aafedddf5ce7c92b4d5172ecc41ddcff2d4a3bfe1a8a7970fa55b69870663c4c','access','usr_c9410138c7c8491880525cd6ac991314','dev_9eaf03abd45649e5a1952fa6c29aed3f',NULL,0,0,4102444800000,1798707636802,NULL);
INSERT INTO "tokens" VALUES('d6dbf9e13b6cedb03dacd1f63a6b2972869b5ed401b21bd1794a9a98d947c4c8','refresh','usr_c9410138c7c8491880525cd6ac991314','dev_9eaf03abd45649e5a1952fa6c29aed3f',NULL,0,0,1801299636802,1798707636802,NULL);
INSERT INTO "tokens" VALUES('e9e8766d1754619b5cc9b062ec7b6cf605d03a56187293644f42dea91eaaafd7','access','usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb','dev_dd89c99d282147608b2982acd524d789',NULL,0,0,4102444800000,1798707636807,NULL);
INSERT INTO "tokens" VALUES('e7e14332d8e5da74c192d9d460d20a44ec548c5f4fb8694021be84fb42778ff4','refresh','usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb','dev_dd89c99d282147608b2982acd524d789',NULL,0,0,1801299636807,1798707636807,NULL);
INSERT INTO "tokens" VALUES('29a3dedca5483df25f9c79efeac1fa55179d458a80298d0b8987094da1b05981','access','usr_953562f4417a47529dff64d7e7328f54','dev_a94a006ded3b4ded9ce0753efe7a8f85',NULL,1,0,4102444800000,1798707636813,NULL);
INSERT INTO "tokens" VALUES('b556749dc83cb2fa43ae832ba67291dc1284e279c40efd84801467efc4501f92','refresh','usr_953562f4417a47529dff64d7e7328f54','dev_a94a006ded3b4ded9ce0753efe7a8f85',NULL,1,0,1801299636813,1798707636813,NULL);
INSERT INTO "tokens" VALUES('3ba3a11400ae0a1796857af409e323d8273dad9beed53f3b1baea394f6277f0c','access','usr_43fba8e403b54b64b6e2b6fbd57a4f26','dev_9b29dc1c78304220a5fd990787f1e822',NULL,0,0,4102444800000,1798707636818,NULL);
INSERT INTO "tokens" VALUES('45ca42bdf29739d40313c5f139a0cdb2a8fc70b7dbb19c0f3a74a1686449f877','refresh','usr_43fba8e403b54b64b6e2b6fbd57a4f26','dev_9b29dc1c78304220a5fd990787f1e822',NULL,0,0,1801299636818,1798707636818,NULL);
INSERT INTO "tokens" VALUES('c736892cf0cd6445bdf71ff56f81294fb75cbcbd4253034a066bff41ee709c23','access','usr_43fba8e403b54b64b6e2b6fbd57a4f26','dev_45ca471c07d04efe82c3fab1512da725',NULL,0,0,4102444800000,1798707636833,NULL);
INSERT INTO "tokens" VALUES('290124c36081844f5442b83c3072b9f3a6b4d51d5c98fa8a23cddc67501c73e4','refresh','usr_43fba8e403b54b64b6e2b6fbd57a4f26','dev_45ca471c07d04efe82c3fab1512da725',NULL,0,0,1801299636833,1798707636833,NULL);
INSERT INTO "tokens" VALUES('06179abbf8da74f125e9c486061c3806646653be8a80d26f0481a862f67e552c','host','usr_78c684e8004e433ca2aa457cff8ab677',NULL,'hst_c3d3e229cec74bca971e9a951d36e367',0,0,4102444800000,1798707636837,'dev_afd1207c460a4aa281eb7854ccf5303f');
CREATE TABLE usage_budgets (
    user_id TEXT UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    group_id TEXT UNIQUE REFERENCES groups(id) ON DELETE CASCADE,
    monthly_usd_micros INTEGER NOT NULL CHECK (monthly_usd_micros >= 0),
    enforcement TEXT NOT NULL CHECK (enforcement IN ('soft','hard')),
    CHECK ((user_id IS NULL) <> (group_id IS NULL))
) STRICT;
CREATE TABLE usage_feedback (
    event_id TEXT PRIMARY KEY REFERENCES usage_ledger(event_id) ON DELETE CASCADE,
    minutes_saved INTEGER NOT NULL CHECK(minutes_saved BETWEEN 0 AND 1440),
    submitted_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE usage_inflight (
    reservation_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE usage_inflight_clock (
    reservation_id TEXT PRIMARY KEY REFERENCES usage_inflight(reservation_id) ON DELETE CASCADE,
    clock_id TEXT NOT NULL,
    deadline_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE usage_janitor_tags (
    event_id TEXT PRIMARY KEY REFERENCES usage_ledger(event_id) ON DELETE CASCADE,
    module_id TEXT NOT NULL,
    janitor_id TEXT NOT NULL
) STRICT;
CREATE TABLE usage_ledger (
    event_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    group_slug TEXT,
    service TEXT NOT NULL CHECK (service IN ('llm','live_voice','tts','stt')),
    input_units INTEGER NOT NULL CHECK (input_units >= 0),
    output_units INTEGER NOT NULL CHECK (output_units >= 0),
    cached_units INTEGER NOT NULL CHECK (cached_units >= 0),
    cost_usd_micros INTEGER NOT NULL CHECK (cost_usd_micros >= 0),
    cost_nok_micros INTEGER NOT NULL CHECK (cost_nok_micros >= 0),
    ts_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE usage_monthly_spend (
    month TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('user','group')),
    target_id TEXT NOT NULL,
    spent_usd_micros INTEGER NOT NULL CHECK (spent_usd_micros >= 0),
    PRIMARY KEY (month, kind, target_id)
) STRICT;
CREATE TABLE users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    external_id TEXT,
    created_at INTEGER NOT NULL
);
INSERT INTO "users" VALUES('usr_608f045d5a564a598b570ce745cb34f0','alice@example.test','alice','org_owner',1,NULL,1798707636791);
INSERT INTO "users" VALUES('usr_78c684e8004e433ca2aa457cff8ab677','bob@example.test','bob','member',1,NULL,1798707636796);
INSERT INTO "users" VALUES('usr_c9410138c7c8491880525cd6ac991314','carol@example.test','carol','org_admin',1,NULL,1798707636802);
INSERT INTO "users" VALUES('usr_55ae0acef7a64ac0b6a3f1d1c7bdd4bb','dave@example.test','dave','external_guest',1,NULL,1798707636807);
INSERT INTO "users" VALUES('usr_953562f4417a47529dff64d7e7328f54','erin@example.test','erin','member',0,NULL,1798707636812);
INSERT INTO "users" VALUES('usr_43fba8e403b54b64b6e2b6fbd57a4f26','frank@example.test','frank','member',1,NULL,1798707636818);
CREATE INDEX raw_grants_by_user ON raw_model_grants(user_id);
CREATE TRIGGER revoke_raw_models_on_disable
AFTER UPDATE OF active, role ON users
WHEN NEW.active = 0 OR NEW.role = 'external_guest'
BEGIN
    DELETE FROM raw_model_grants WHERE user_id = NEW.id;
END;
CREATE INDEX member_groups_by_user ON group_members(user_id);
CREATE INDEX pending_invite_email ON invites(email COLLATE NOCASE)
    WHERE used = 0 AND revoked = 0;
CREATE TRIGGER keep_active_owner_update
BEFORE UPDATE OF role, active ON users
WHEN OLD.role = 'org_owner' AND OLD.active = 1
 AND (NEW.role != 'org_owner' OR NEW.active != 1)
 AND NOT EXISTS (SELECT 1 FROM users WHERE role = 'org_owner' AND active = 1 AND id != OLD.id)
BEGIN
    SELECT RAISE(ABORT, 'last_active_owner');
END;
CREATE TRIGGER keep_active_owner_delete
BEFORE DELETE ON users
WHEN OLD.role = 'org_owner' AND OLD.active = 1
 AND NOT EXISTS (SELECT 1 FROM users WHERE role = 'org_owner' AND active = 1 AND id != OLD.id)
BEGIN
    SELECT RAISE(ABORT, 'last_active_owner');
END;
CREATE TRIGGER disable_sessions
AFTER UPDATE OF active ON users WHEN NEW.active = 0
BEGIN
    UPDATE devices SET revoked = 1 WHERE user_id = NEW.id;
    UPDATE tokens SET revoked = 1 WHERE user_id = NEW.id;
    DELETE FROM device_auth_sessions WHERE approved_by_user_id = NEW.id;
END;
CREATE TRIGGER cancel_duplicate_invites
AFTER INSERT ON users
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND email = NEW.email COLLATE NOCASE;
END;
CREATE TRIGGER cancel_stale_invites
AFTER UPDATE OF email, role, active ON users
WHEN OLD.email != NEW.email OR OLD.role != NEW.role OR OLD.active != NEW.active
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND (created_by = OLD.id OR target_user_id = OLD.id
           OR email = OLD.email COLLATE NOCASE OR email = NEW.email COLLATE NOCASE);
END;
CREATE TRIGGER cancel_removed_group_invites
AFTER DELETE ON group_members
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND target_user_id = OLD.user_id;
END;
CREATE TRIGGER cancel_deleted_user_invites
AFTER DELETE ON users
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND (created_by = OLD.id OR target_user_id = OLD.id);
END;
CREATE INDEX events_by_room ON org_events(room_id, event_type, seq);
CREATE UNIQUE INDEX one_personal_job
    ON host_jobs(org_id,user_id) WHERE phase IN ('pending','ready');
CREATE INDEX stop_jobs ON host_jobs(org_id,user_id,phase);
CREATE INDEX pending_host_stops
    ON host_jobs(org_id,lease_until,host_id) WHERE phase='stopping';
CREATE INDEX host_credentials ON tokens(host_id) WHERE kind='host';
CREATE INDEX personal_assignments ON managed_hosts(org_id,user_id,disabled);
CREATE TRIGGER retire_host_tokens
AFTER UPDATE OF disabled,user_id,group_slug,host_url,host_token_enc ON managed_hosts
WHEN NEW.disabled != 0 OR NEW.user_id IS NOT OLD.user_id
    OR NEW.group_slug IS NOT OLD.group_slug OR NEW.host_url != OLD.host_url
    OR NEW.host_token_enc != OLD.host_token_enc
BEGIN
    UPDATE tokens SET revoked=1 WHERE kind='host' AND host_id=OLD.id;
END;
CREATE TRIGGER delete_host_tokens
AFTER DELETE ON managed_hosts
BEGIN
    UPDATE tokens SET revoked=1 WHERE kind='host' AND host_id=OLD.id;
END;
CREATE TRIGGER revoke_retired_job
AFTER UPDATE OF phase ON host_jobs WHEN NEW.phase='stopping'
BEGIN
    UPDATE tokens SET revoked=1 WHERE kind='host' AND host_id=NEW.host_id;
END;
CREATE TRIGGER retire_scim_issuer
AFTER UPDATE OF active,role ON users
WHEN (NEW.active=0 OR NEW.role!='org_owner')
 AND OLD.id=(SELECT value FROM org_meta WHERE key='scim_issuer')
BEGIN
    DELETE FROM org_meta WHERE key IN ('scim_token_hash','scim_issuer');
END;
CREATE TRIGGER fence_login
AFTER UPDATE OF active ON users WHEN NEW.active!=OLD.active
BEGIN
    DELETE FROM login_boundaries WHERE user_id=NEW.id;
    INSERT INTO login_boundaries(user_id) VALUES(NEW.id);
END;
CREATE TRIGGER begin_login
AFTER INSERT ON oidc_states
BEGIN
    INSERT INTO login_starts(state,generation)
        VALUES(NEW.state,coalesce((SELECT max(generation) FROM login_boundaries),0));
END;
CREATE TRIGGER offboarding_no_update
BEFORE UPDATE ON audit_log
WHEN OLD.action='user_offboarded' OR EXISTS(
    SELECT 1 FROM audit_log WHERE seq=NEW.seq AND action='user_offboarded')
BEGIN
    SELECT RAISE(ABORT, 'offboarding history is append-only');
END;
CREATE TRIGGER offboarding_no_delete
BEFORE DELETE ON audit_log WHEN OLD.action='user_offboarded'
BEGIN
    SELECT RAISE(ABORT, 'offboarding history is append-only');
END;
CREATE TRIGGER offboarding_no_replace
BEFORE INSERT ON audit_log WHEN EXISTS(
    SELECT 1 FROM audit_log WHERE seq=NEW.seq AND action='user_offboarded')
BEGIN
    SELECT RAISE(ABORT, 'offboarding history is append-only');
END;
CREATE TRIGGER retire_host_reservation
AFTER UPDATE OF active, role ON users
WHEN NEW.active=0 OR NEW.role='external_guest'
BEGIN
    DELETE FROM host_reservations WHERE user_id=NEW.id;
END;
CREATE INDEX proposals_by_author ON skill_proposals(proposer_id, created_at);
CREATE INDEX proposals_by_scope ON skill_proposals(scope, status);
CREATE UNIQUE INDEX pending_skill_submission
    ON skill_proposals(proposer_id,scope,name,version,sha256) WHERE status='pending';
CREATE TRIGGER clear_withdrawn_draft AFTER UPDATE OF status ON skill_proposals
WHEN NEW.status='withdrawn'
BEGIN
    UPDATE skill_proposals SET content='',description='',name='',version='',sha256='' WHERE id=NEW.id;
END;
CREATE TRIGGER leave_skill_group AFTER DELETE ON group_members
BEGIN
    DELETE FROM skill_subscriptions WHERE user_id=OLD.user_id
        AND scope='group:'||(SELECT slug FROM groups WHERE id=OLD.group_id);
    UPDATE skill_proposals SET status='withdrawn'
        WHERE proposer_id=OLD.user_id AND status='pending'
        AND scope='group:'||(SELECT slug FROM groups WHERE id=OLD.group_id);
END;
CREATE TRIGGER remove_skill_group BEFORE DELETE ON groups
BEGIN
    DELETE FROM skill_subscriptions WHERE scope='group:'||OLD.slug;
    UPDATE skill_proposals SET status='withdrawn'
        WHERE scope='group:'||OLD.slug AND status='pending';
    DELETE FROM skills WHERE scope='group:'||OLD.slug
        AND id IN (SELECT skill_id FROM skill_proposals WHERE status='approved');
END;
CREATE TRIGGER retire_skill_consent AFTER UPDATE OF role,active ON users
WHEN NEW.active=0 OR NEW.role='external_guest'
BEGIN
    DELETE FROM skill_subscriptions WHERE user_id=NEW.id;
    UPDATE skill_proposals SET status='withdrawn'
        WHERE proposer_id=NEW.id AND status='pending';
END;
CREATE TRIGGER preserve_promoted_skill BEFORE UPDATE ON skills
WHEN EXISTS(SELECT 1 FROM skill_proposals WHERE skill_id=OLD.id) AND
    (OLD.id<>NEW.id OR OLD.scope<>NEW.scope OR OLD.name<>NEW.name
    OR OLD.version<>NEW.version OR OLD.content<>NEW.content OR OLD.sha256<>NEW.sha256
    OR OLD.description<>NEW.description OR OLD.policy<>NEW.policy OR OLD.tags_json<>NEW.tags_json)
BEGIN
    SELECT RAISE(ABORT,'immutable approved skill');
END;
CREATE INDEX desk_artifact ON desk_publications(artifact_id);
CREATE TRIGGER withdraw_desk_publication AFTER UPDATE ON artifacts
BEGIN
    DELETE FROM desk_publications WHERE artifact_id=OLD.id;
END;
CREATE TRIGGER withdraw_renamed_desk AFTER UPDATE OF slug ON groups
WHEN OLD.slug<>NEW.slug
BEGIN
    DELETE FROM front_desks WHERE group_id=OLD.id;
END;
CREATE UNIQUE INDEX one_pending_desk_question
    ON desk_approvals(desk_id,requester_id,question) WHERE status='pending';
CREATE INDEX owner_inbox ON front_desks(owner_user_id,accepted);
CREATE INDEX approvals_by_desk ON desk_approvals(desk_id,status);
CREATE TRIGGER withdraw_inactive_desk AFTER UPDATE OF role,active ON users
WHEN NEW.active=0 OR NEW.role='external_guest'
BEGIN
    DELETE FROM front_desks WHERE owner_user_id=NEW.id;
    DELETE FROM desk_approvals WHERE requester_id=NEW.id;
END;
CREATE INDEX usage_window ON usage_ledger(ts_ms);
CREATE INDEX usage_user_window ON usage_ledger(user_id, ts_ms);
CREATE INDEX usage_inflight_user ON usage_inflight(user_id, expires_ms);
CREATE INDEX usage_inflight_expiry ON usage_inflight(expires_ms);
CREATE INDEX usage_inflight_deadline ON usage_inflight_clock(clock_id, deadline_ms);
CREATE TRIGGER control_compliance_profile_INSERT
            AFTER INSERT ON compliance_profile BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_compliance_profile_UPDATE
            AFTER UPDATE ON compliance_profile BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_compliance_profile_DELETE
            AFTER DELETE ON compliance_profile BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_compliance_attestations_INSERT
            AFTER INSERT ON compliance_attestations BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_compliance_attestations_UPDATE
            AFTER UPDATE ON compliance_attestations BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_compliance_attestations_DELETE
            AFTER DELETE ON compliance_attestations BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_users_INSERT
            AFTER INSERT ON users BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_users_UPDATE
            AFTER UPDATE ON users BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_users_DELETE
            AFTER DELETE ON users BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_groups_INSERT
            AFTER INSERT ON groups BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_groups_UPDATE
            AFTER UPDATE ON groups BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_groups_DELETE
            AFTER DELETE ON groups BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_group_members_INSERT
            AFTER INSERT ON group_members BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_group_members_UPDATE
            AFTER UPDATE ON group_members BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_group_members_DELETE
            AFTER DELETE ON group_members BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_invites_INSERT
            AFTER INSERT ON invites BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_invites_UPDATE
            AFTER UPDATE ON invites BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_invites_DELETE
            AFTER DELETE ON invites BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_routing_policies_INSERT
            AFTER INSERT ON routing_policies BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_routing_policies_UPDATE
            AFTER UPDATE ON routing_policies BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_routing_policies_DELETE
            AFTER DELETE ON routing_policies BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_usage_budgets_INSERT
            AFTER INSERT ON usage_budgets BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_usage_budgets_UPDATE
            AFTER UPDATE ON usage_budgets BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_usage_budgets_DELETE
            AFTER DELETE ON usage_budgets BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_skills_INSERT
            AFTER INSERT ON skills BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_skills_UPDATE
            AFTER UPDATE ON skills BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_skills_DELETE
            AFTER DELETE ON skills BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_artifact_types_INSERT
            AFTER INSERT ON artifact_types BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_artifact_types_UPDATE
            AFTER UPDATE ON artifact_types BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_artifact_types_DELETE
            AFTER DELETE ON artifact_types BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_mcp_servers_INSERT
            AFTER INSERT ON mcp_servers BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_mcp_servers_UPDATE
            AFTER UPDATE ON mcp_servers BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_mcp_servers_DELETE
            AFTER DELETE ON mcp_servers BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_raw_model_grants_INSERT
            AFTER INSERT ON raw_model_grants BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_raw_model_grants_UPDATE
            AFTER UPDATE ON raw_model_grants BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_raw_model_grants_DELETE
            AFTER DELETE ON raw_model_grants BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_org_policy_INSERT
             AFTER INSERT ON org_meta WHEN NEW.key='org_policy' BEGIN
             UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_org_policy_UPDATE
             AFTER UPDATE ON org_meta WHEN NEW.key='org_policy' BEGIN
             UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_org_policy_DELETE
             AFTER DELETE ON org_meta WHEN OLD.key='org_policy' BEGIN
             UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER connector_forget AFTER DELETE ON connector_grants BEGIN
 INSERT INTO connector_revocations(who,id,secret) VALUES(OLD.who,OLD.id,OLD.secret);
 DELETE FROM connector_approvals WHERE requested_by_user_id=OLD.who AND server_id=OLD.id;
END;
CREATE TRIGGER control_connector_catalog_INSERT
            AFTER INSERT ON connector_catalog BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_connector_catalog_UPDATE
            AFTER UPDATE ON connector_catalog BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE TRIGGER control_connector_catalog_DELETE
            AFTER DELETE ON connector_catalog BEGIN
            UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;
CREATE INDEX activity_due ON host_activity(due_ms);
CREATE INDEX activity_token ON host_activity(token_hash);
CREATE INDEX activity_binding ON tokens(host_id, user_id, kind);
CREATE TRIGGER activity_assignment_changed
AFTER UPDATE ON managed_hosts
WHEN NEW.disabled != 0 OR NEW.user_id IS NOT OLD.user_id
 OR NEW.group_slug IS NOT OLD.group_slug OR NEW.org_id != OLD.org_id
 OR NEW.host_mode != OLD.host_mode OR NEW.host_url != OLD.host_url
 OR NEW.host_token_enc != OLD.host_token_enc
BEGIN
    DELETE FROM host_activity WHERE host_id = OLD.id;
END;
CREATE TRIGGER activity_owner_origin
BEFORE UPDATE OF host_url ON managed_hosts
WHEN NEW.host_url != OLD.host_url AND OLD.host_token_enc != ''
 AND NEW.host_token_enc = OLD.host_token_enc
 AND (OLD.user_id IS NOT NULL OR NEW.user_id IS NOT NULL)
BEGIN
    SELECT RAISE(ABORT, 'new Host origin requires a new owner credential');
END;
CREATE TRIGGER activity_token_revoked
AFTER UPDATE ON tokens
WHEN OLD.kind = 'host' AND (NEW.revoked != 0 OR NEW.kind != 'host'
 OR NEW.user_id IS NOT OLD.user_id OR NEW.host_id IS NOT OLD.host_id)
BEGIN
    DELETE FROM host_activity WHERE token_hash = OLD.token_hash;
END;
CREATE TRIGGER activity_owner_disabled
AFTER UPDATE OF active, role ON users
WHEN NEW.active = 0 OR NEW.role = 'external_guest'
BEGIN
    DELETE FROM host_activity WHERE token_hash IN
        (SELECT token_hash FROM tokens WHERE user_id = NEW.id AND kind = 'host');
END;
CREATE INDEX edge_due ON edge_wakes(due) WHERE due IS NOT NULL;
CREATE INDEX edge_pending ON edge_sends(host) WHERE payload IS NOT NULL;
CREATE INDEX edge_actor ON edge_sends(actor) WHERE payload IS NOT NULL;
CREATE TRIGGER edge_retire AFTER DELETE ON edge_wakes
BEGIN
    UPDATE edge_sends SET status='revoked',payload=NULL,error='binding_revoked'
      WHERE host=OLD.host AND payload IS NOT NULL;
END;
CREATE TRIGGER edge_member AFTER UPDATE OF active,role ON users
WHEN NEW.active=0 OR NEW.role='external_guest'
BEGIN
    DELETE FROM edge_wakes WHERE member=OLD.id;
END;
CREATE TRIGGER edge_token AFTER UPDATE ON tokens
WHEN NEW.revoked!=0 OR NEW.user_id IS NOT OLD.user_id OR NEW.kind!=OLD.kind
  OR NEW.host_id IS NOT OLD.host_id OR NEW.device_id IS NOT OLD.device_id
BEGIN
    DELETE FROM edge_wakes WHERE binding=OLD.token_hash;
    UPDATE edge_sends SET status='revoked',payload=NULL,error='session_revoked'
      WHERE actor=OLD.token_hash AND payload IS NOT NULL;
END;
CREATE TRIGGER edge_token_removed AFTER DELETE ON tokens
BEGIN
    DELETE FROM edge_wakes WHERE binding=OLD.token_hash;
    UPDATE edge_sends SET status='revoked',payload=NULL,error='session_revoked'
      WHERE actor=OLD.token_hash AND payload IS NOT NULL;
END;
CREATE TRIGGER edge_device AFTER UPDATE OF revoked ON devices WHEN NEW.revoked!=0
BEGIN
    UPDATE edge_sends SET status='revoked',payload=NULL,error='device_revoked'
      WHERE actor IN (SELECT token_hash FROM tokens WHERE device_id=OLD.id) AND payload IS NOT NULL;
END;
CREATE TRIGGER edge_reassigned AFTER UPDATE ON managed_hosts
WHEN NEW.disabled!=0 OR NEW.user_id IS NOT OLD.user_id OR NEW.group_slug IS NOT OLD.group_slug
  OR NEW.org_id!=OLD.org_id OR NEW.host_mode!=OLD.host_mode OR NEW.host_url!=OLD.host_url
  OR NEW.host_token_enc!=OLD.host_token_enc
BEGIN
    DELETE FROM edge_wakes WHERE host=OLD.id;
END;
CREATE TRIGGER edge_removed AFTER DELETE ON managed_hosts
BEGIN
    DELETE FROM edge_wakes WHERE host=OLD.id;
END;
DELETE FROM "sqlite_sequence";
INSERT INTO "sqlite_sequence" VALUES('audit_log',34);
INSERT INTO "sqlite_sequence" VALUES('org_events',21);
INSERT INTO "sqlite_sequence" VALUES('room_messages',9);
INSERT INTO "sqlite_sequence" VALUES('connector_audit',0);
INSERT INTO "sqlite_sequence" VALUES('connector_revocations',0);
INSERT INTO "sqlite_sequence" VALUES('login_boundaries',1);
COMMIT;
