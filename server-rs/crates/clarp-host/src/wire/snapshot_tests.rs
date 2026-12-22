use super::parse_codex_config_window;

#[test]
fn parses_top_level_and_profile_codex_context_window() {
    assert_eq!(
        parse_codex_config_window("model = \"gpt-6-luna\"\nmodel_context_window = 1000000\n"),
        Some(1_000_000)
    );
    assert_eq!(
        parse_codex_config_window(
            "profile = \"big\"\nmodel_context_window = 272000\n[profiles.big]\nmodel_context_window = 1000000\n"
        ),
        Some(1_000_000)
    );
    assert_eq!(
        parse_codex_config_window("model = \"gpt-6.3-astra\"\n"),
        None
    );
}
