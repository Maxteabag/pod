fn extract_quoted_arms(block: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in block.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Self::") else { continue };
        let Some((variant, rhs)) = rest.split_once("=>") else { continue };
        let Some((_, after_q)) = rhs.split_once('"') else { continue };
        let Some((wire, _)) = after_q.split_once('"') else { continue };
        out.push((variant.trim().to_string(), wire.to_string()));
    }
    out
}

fn extract_self_variants(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = block;
    while let Some(idx) = rest.find("Self::") {
        let after = &rest[idx + 6..];
        let end = after
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(after.len());
        if end > 0 {
            out.push(after[..end].to_string());
        }
        rest = &after[end..];
    }
    out
}

/// Cross-layer contract parity test: asserts that `desktop-rs/core`'s canonical
/// `ClarpModule` wire strings and `ModulePreset` definitions stay in lockstep
/// with `server-rs/crates/clarp-protocol/src/modules.rs` (when present in the
/// monorepo checkout) so Host and Desktop never drift on wire names or presets.
#[test]
fn host_protocol_modules_and_presets_match_desktop_core() {
    let proto_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../server-rs/crates/clarp-protocol/src/modules.rs");
    if !proto_path.exists() {
        // Standalone desktop-rs syncs (e.g. buildbox-cargo desktop-rs) omit server-rs/.
        return;
    }
    let src = fs::read_to_string(&proto_path).expect("read server-rs clarp-protocol modules.rs");

    // 1. MODULE_MANIFEST_FEATURE constant matches verbatim.
    let expected_feature = format!(
        "pub const MODULE_MANIFEST_FEATURE: &str = \"{}\";",
        clarp_core::modules::MODULE_MANIFEST_FEATURE
    );
    assert!(
        src.contains(&expected_feature),
        "Host protocol MODULE_MANIFEST_FEATURE does not match desktop core ({expected_feature})"
    );

    // 2. Host Module::key(self) wire strings match all Host-backed ClarpModule::host_key() entries.
    let key_start = src
        .find("pub const fn key(self)")
        .expect("locate Module::key in clarp-protocol");
    let key_end = src[key_start..]
        .find("pub const fn is_core(self)")
        .expect("locate end of Module::key");
    let host_key_arms = extract_quoted_arms(&src[key_start..key_start + key_end]);
    assert!(
        host_key_arms.len() >= 15,
        "expected >= 15 Host Module::key arms, parsed {}",
        host_key_arms.len()
    );
    let variant_to_key: std::collections::HashMap<String, String> =
        host_key_arms.iter().cloned().collect();
    let host_wire_keys: HashSet<String> = host_key_arms.iter().map(|(_, k)| k.clone()).collect();

    // Organization talks to standalone pod-org-host rather than the personal Host manifest.
    // The Desktop module and the Host implementation ship on separate branches.
    let before_recordings = fs::read_to_string(proto_path.parent().unwrap().join("../../clarp-host/src/edge.rs"))
        .is_ok_and(|edge| edge.contains("pub const HOST_CONTRACT: u64 = 276;"));
    let desktop_host_keys: HashSet<String> = ClarpModule::ALL
        .iter()
        .copied()
        .filter(|m| *m != ClarpModule::Organization)
        .filter(|m| !before_recordings || *m != ClarpModule::Recordings)
        .map(|m| m.host_key().to_string())
        .collect();
    assert_eq!(
        desktop_host_keys, host_wire_keys,
        "desktop ClarpModule::host_key() set drifted from server-rs clarp-protocol Module::key()"
    );
    for wire in &host_wire_keys {
        let parsed = ClarpModule::parse(wire)
            .unwrap_or_else(|| panic!("desktop ClarpModule::parse failed on Host wire key `{wire}`"));
        assert_eq!(parsed.host_key(), wire.as_str());
    }

    // 3. Host Module::CORE matches desktop ClarpModule::CORE.
    let core_decl = src
        .find("pub const CORE:")
        .expect("locate Module::CORE in clarp-protocol");
    let core_eq = core_decl
        + src[core_decl..]
            .find('=')
            .expect("locate '=' in Module::CORE");
    let core_end = core_eq
        + src[core_eq..]
            .find(';')
            .expect("locate ';' ending Module::CORE");
    let host_core_keys: HashSet<String> = extract_self_variants(&src[core_eq..core_end])
        .into_iter()
        .map(|v| variant_to_key[&v].clone())
        .collect();
    let desktop_core_keys: HashSet<String> = ClarpModule::CORE
        .iter()
        .map(|m| m.host_key().to_string())
        .collect();
    assert_eq!(
        desktop_core_keys, host_core_keys,
        "desktop ClarpModule::CORE drifted from Host Module::CORE"
    );

    // 4. Host Module::STANDARD matches desktop ClarpModule::STANDARD (excluding standalone Organization).
    let std_decl = src
        .find("pub const STANDARD:")
        .expect("locate Module::STANDARD in clarp-protocol");
    let std_eq = std_decl
        + src[std_decl..]
            .find('=')
            .expect("locate '=' in Module::STANDARD");
    let std_end = std_eq
        + src[std_eq..]
            .find(';')
            .expect("locate ';' ending Module::STANDARD");
    let host_std_keys: HashSet<String> = extract_self_variants(&src[std_eq..std_end])
        .into_iter()
        .map(|v| variant_to_key[&v].clone())
        .collect();
    let desktop_std_keys: HashSet<String> = ClarpModule::STANDARD
        .iter()
        .copied()
        .filter(|m| *m != ClarpModule::Organization)
        .map(|m| m.host_key().to_string())
        .collect();
    assert_eq!(
        desktop_std_keys, host_std_keys,
        "desktop ClarpModule::STANDARD (Host-backed) drifted from Host Module::STANDARD"
    );

    // 5. Host ModulePreset::as_str wire strings match desktop ModulePreset::as_str.
    let preset_start = src
        .find("impl ModulePreset")
        .expect("locate impl ModulePreset in clarp-protocol");
    let preset_end = src[preset_start..]
        .find("pub fn parse(")
        .expect("locate end of ModulePreset::as_str");
    let host_presets: HashSet<String> = extract_quoted_arms(&src[preset_start..preset_start + preset_end])
        .into_iter()
        .map(|(_, s)| s)
        .collect();
    let desktop_presets: HashSet<String> = [
        ModulePreset::Minimal,
        ModulePreset::Standard,
        ModulePreset::Full,
    ]
    .into_iter()
    .map(|p| p.as_str().to_string())
    .collect();
    assert_eq!(
        desktop_presets, host_presets,
        "desktop ModulePreset wire strings drifted from Host ModulePreset"
    );
}

/// Automated open-source privacy boundary guard: scans `desktop-rs/` sources,
/// UI files, i18n catalogs, scripts, and docs to guarantee zero regressions of
/// personal hostnames, real tailnet domains, personal home paths, or employer
/// identifiers.
#[test]
fn no_personal_or_corp_identifiers_in_desktop_sources() {
    const SKIP_NAMES: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        "dist",
        ".build",
        "vendor",
        "__pycache__",
    ];
    const SKIP_EXTS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "svg", "woff", "woff2", "ttf", "otf",
        "mo", "pdf", "wav", "mp3", "ogg", "mp4", "webm", "zip", "gz", "tar", "db", "sqlite",
        "sqlite3", "body", "lock",
    ];
    // Constructed with concat! so this guard test itself never contains a literal forbidden token.
    const FORBIDDEN: &[&str] = &[
        concat!("elite", "book"),
        concat!("laptop", "studio"),
        concat!("ai-", "swarm"),
        concat!("ec", "it-", "buildbox"),
        concat!("tailf", "14237.ts.net"),
        concat!("/home/pe", "ter"),
        concat!("/media/pe", "ter"),
        concat!("/users/pe", "ter"),
        concat!("ec", "it ", "solutions"),
        concat!("ec", "it", "solutions"),
        concat!("bj", "ørn"),
        concat!("xp", "s15"),
        concat!("xp", "s-15"),
        concat!("xp", "s 15"),
        concat!("haz", "el-74f6"),
        concat!("arn", "ie-85ef"),
        concat!("max", "imus-6c37"),
        concat!("jas", "per-050b"),
        concat!("ne", "on-fixer"),
    ];

    fn collect_text_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if SKIP_NAMES.contains(&name_str.as_ref()) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                collect_text_files(&path, out);
            } else if ft.is_file() {
                let skip_ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| SKIP_EXTS.contains(&e.to_ascii_lowercase().as_str()));
                if !skip_ext {
                    out.push(path);
                }
            }
        }
    }

    let desktop_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    collect_text_files(&desktop_root, &mut files);
    files.sort();
    assert!(
        files.len() >= 100,
        "expected >= 100 desktop-rs files, found {}",
        files.len()
    );

    let mut violations = Vec::new();
    let mut files_checked = 0usize;
    for path in &files {
        let Ok(bytes) = fs::read(path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        files_checked += 1;
        let text = String::from_utf8_lossy(&bytes);
        let rel = path.strip_prefix(&desktop_root).unwrap_or(path).display();
        for (idx, line) in text.lines().enumerate() {
            let lower = line.to_lowercase();
            for &needle in FORBIDDEN {
                if lower.contains(needle) {
                    violations.push(format!("{rel}:{}: matched forbidden identifier", idx + 1));
                    break;
                }
            }
        }
    }

    assert!(
        files_checked >= 100,
        "expected >= 100 desktop-rs text files scanned, checked {files_checked}"
    );
    assert!(
        violations.is_empty(),
        "desktop privacy boundary violations found ({} hits across {files_checked} files):\n{}",
        violations.len(),
        violations.join("\n")
    );
}
