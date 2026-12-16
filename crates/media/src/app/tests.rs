use super::*;

fn command(media_type: MediaType, id: &str, scope: RequestScope, profile: &str, by: &str) -> CreateRequestCommand {
    CreateRequestCommand {
        media: MediaRef::new("tmdb", media_type, id),
        title: "Title".into(),
        scope,
        quality_profile: profile.into(),
        requested_by: by.into(),
        external_ids: ExternalIds::new(),
        auto_download: Some(false),
        idempotency_key: String::new(),
        correlation_id: String::new(),
    }
}

#[test]
fn create_request_command_validation() {
    let cases = [
        ("full show is not implemented", command(MediaType::Tv, "95396", RequestScope { kind: ScopeKind::Show, season: None, episode: None }, "1080p", "user:1"), true),
        ("movie", command(MediaType::Movie, "335984", RequestScope::movie(), "1080p", "user:1"), false),
        ("episode", command(MediaType::Tv, "95396", RequestScope::episode(1, 2), "4k", "agent:codex"), false),
        ("movie with TV scope", command(MediaType::Movie, "1", RequestScope::season(1), "any", "user:1"), true),
        (
            "episode missing number",
            command(MediaType::Tv, "1", RequestScope { kind: ScopeKind::Episode, season: Some(1), episode: None }, "any", "user:1"),
            true,
        ),
        ("missing requester", command(MediaType::Movie, "1", RequestScope::movie(), "any", " "), true),
    ];
    for (name, command, want_error) in cases {
        assert_eq!(command.validate().is_err(), want_error, "{name}");
    }
}

#[test]
fn request_status_transitions() {
    use RequestStatus::*;
    let valid = [
        (Requested, Searching),
        (Searching, ReleaseSelected),
        (ReleaseSelected, AwaitingVpn),
        (AwaitingVpn, FetchingMetadata),
        (AwaitingVpn, Downloading),
        (FetchingMetadata, Downloading),
        (FetchingMetadata, AwaitingVpn),
        (Downloading, AwaitingVpn),
        (Downloading, Verifying),
        (Verifying, Importing),
        (Importing, KodiScanning),
        (KodiScanning, Seeding),
        (Seeding, Available),
        (Downloading, Cancelled),
        (Importing, Cancelled),
        (Searching, Failed),
    ];
    for (from, to) in valid {
        assert!(from.can_transition_to(to), "expected {from} -> {to} to be valid");
    }
    let invalid = [
        (Requested, Available),
        (Available, Cancelled),
        (Failed, Searching),
        (Searching, Downloading),
        (Importing, Available),
        (KodiScanning, Cancelled),
        (Seeding, Cancelled),
    ];
    for (from, to) in invalid {
        assert!(!from.can_transition_to(to), "expected {from} -> {to} to be invalid");
    }
    assert!(Available.is_terminal() && Failed.is_terminal() && Cancelled.is_terminal());
    assert!(!Downloading.is_terminal());
    assert!(RequestStatus::parse("unknown").is_err());
}

#[test]
fn only_workflow_states_are_active_requests() {
    use RequestStatus::*;
    for status in [Requested, Searching, ReleaseSelected, AwaitingVpn, FetchingMetadata, Downloading, Verifying, Importing, KodiScanning, Seeding] {
        assert!(status.is_active(), "expected {status} to be active");
    }
    for status in [Available, Failed, Cancelled] {
        assert!(!status.is_active(), "expected {status} not to be active");
    }
    assert_eq!(RequestStatus::ALL.len(), 13);
}

#[test]
fn json_uses_contract_names_and_rejects_unknown_fields() {
    let command: CreateRequestCommand = serde_json::from_str(
        r#"{"media":{"source":"imdb","type":"tv","id":"tt1"},"title":"Show","scope":{"kind":"episode","season":1,"episode":2},
            "qualityProfile":"1080p","requestedBy":"user:1","externalIds":{"tmdb":"42"}}"#,
    )
    .unwrap();
    assert_eq!(command.scope, RequestScope::episode(1, 2));
    assert_eq!(command.external_ids["tmdb"], "42");
    assert!(serde_json::from_str::<CreateRequestCommand>(
        r#"{"media":{"source":"tmdb","type":"movie","id":"1"},"title":"x","scope":{"kind":"movie"},"qualityProfile":"a","requestedBy":"b","downloadUrl":"x"}"#
    )
    .is_err());
    assert!(serde_json::from_str::<CreateRequestCommand>(
        r#"{"media":{"source":"tmdb","type":"book","id":"1"},"title":"x","scope":{"kind":"movie"},"qualityProfile":"a","requestedBy":"b"}"#
    )
    .is_err());

    let candidate = ReleaseCandidate {
        id: "c".into(),
        link: "https://indexer.test/details?passkey=hidden".into(),
        download_url: "https://indexer.test/download?apikey=hidden".into(),
        parsed: ParsedRelease { title: "Movie".into(), kind: RELEASE_KIND_MOVIE.into(), ..Default::default() },
        ..Default::default()
    };
    let encoded = serde_json::to_string(&candidate).unwrap();
    assert!(!encoded.contains("hidden") && !encoded.contains("downloadUrl") && !encoded.contains("link"));
    assert!(encoded.contains("\"searchId\"") && encoded.contains("\"Title\":\"Movie\"") && encoded.contains("\"Kind\":\"movie\""));
    assert!(!encoded.contains("publishedAt"));
}
