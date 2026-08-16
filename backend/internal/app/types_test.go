package app

import "testing"

func TestCreateRequestCommandValidation(t *testing.T) {
	season, episode := 1, 2
	tests := []struct {
		name    string
		command CreateRequestCommand
		wantErr bool
	}{
		{
			name: "full show is not implemented",
			command: CreateRequestCommand{
				Media: MediaRef{Source: "tmdb", Type: MediaTypeTV, ID: "95396"},
				Title: "Severance", Scope: RequestScope{Kind: ScopeShow},
				QualityProfile: "1080p", RequestedBy: "user:1",
			},
			wantErr: true,
		},
		{
			name: "movie",
			command: CreateRequestCommand{
				Media: MediaRef{Source: "tmdb", Type: MediaTypeMovie, ID: "335984"},
				Title: "Blade Runner 2049", Scope: RequestScope{Kind: ScopeMovie},
				QualityProfile: "1080p", RequestedBy: "user:1",
			},
		},
		{
			name: "episode",
			command: CreateRequestCommand{
				Media: MediaRef{Source: "tmdb", Type: MediaTypeTV, ID: "95396"},
				Title: "Severance", Scope: RequestScope{Kind: ScopeEpisode, Season: &season, Episode: &episode},
				QualityProfile: "4k", RequestedBy: "agent:codex",
			},
		},
		{
			name: "movie with TV scope",
			command: CreateRequestCommand{
				Media: MediaRef{Source: "tmdb", Type: MediaTypeMovie, ID: "1"},
				Title: "Wrong", Scope: RequestScope{Kind: ScopeSeason, Season: &season},
				QualityProfile: "any", RequestedBy: "user:1",
			},
			wantErr: true,
		},
		{
			name: "episode missing number",
			command: CreateRequestCommand{
				Media: MediaRef{Source: "tmdb", Type: MediaTypeTV, ID: "1"},
				Title: "Wrong", Scope: RequestScope{Kind: ScopeEpisode, Season: &season},
				QualityProfile: "any", RequestedBy: "user:1",
			},
			wantErr: true,
		},
	}

	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			err := test.command.Validate()
			if (err != nil) != test.wantErr {
				t.Fatalf("Validate() error = %v, wantErr %v", err, test.wantErr)
			}
		})
	}
}

func TestRequestStatusTransitions(t *testing.T) {
	valid := [][2]RequestStatus{
		{RequestStatusRequested, RequestStatusSearching},
		{RequestStatusSearching, RequestStatusReleaseSelected},
		{RequestStatusReleaseSelected, RequestStatusAwaitingVPN},
		{RequestStatusAwaitingVPN, RequestStatusFetchingMetadata},
		{RequestStatusAwaitingVPN, RequestStatusDownloading},
		{RequestStatusFetchingMetadata, RequestStatusDownloading},
		{RequestStatusFetchingMetadata, RequestStatusAwaitingVPN},
		{RequestStatusDownloading, RequestStatusAwaitingVPN},
		{RequestStatusDownloading, RequestStatusVerifying},
		{RequestStatusVerifying, RequestStatusImporting},
		{RequestStatusImporting, RequestStatusKodiScanning},
		{RequestStatusKodiScanning, RequestStatusSeeding},
		{RequestStatusSeeding, RequestStatusAvailable},
		{RequestStatusDownloading, RequestStatusCancelled},
		{RequestStatusImporting, RequestStatusCancelled},
		{RequestStatusSearching, RequestStatusFailed},
	}
	for _, transition := range valid {
		if !transition[0].CanTransitionTo(transition[1]) {
			t.Errorf("expected %s -> %s to be valid", transition[0], transition[1])
		}
	}

	invalid := [][2]RequestStatus{
		{RequestStatusRequested, RequestStatusAvailable},
		{RequestStatusAvailable, RequestStatusCancelled},
		{RequestStatusFailed, RequestStatusSearching},
		{RequestStatusSearching, RequestStatusDownloading},
		{RequestStatusImporting, RequestStatusAvailable},
		{RequestStatusKodiScanning, RequestStatusCancelled},
		{RequestStatusSeeding, RequestStatusCancelled},
	}
	for _, transition := range invalid {
		if transition[0].CanTransitionTo(transition[1]) {
			t.Errorf("expected %s -> %s to be invalid", transition[0], transition[1])
		}
	}
	if !RequestStatusAvailable.IsTerminal() || !RequestStatusFailed.IsTerminal() || !RequestStatusCancelled.IsTerminal() {
		t.Fatal("available, failed, and cancelled must be terminal")
	}
	if RequestStatusDownloading.IsTerminal() {
		t.Fatal("downloading must not be terminal")
	}
	if RequestStatus("unknown").IsActive() {
		t.Fatal("unknown request states must not be treated as active")
	}
}

func TestOnlyWorkflowStatesAreActiveRequests(t *testing.T) {
	active := []RequestStatus{
		RequestStatusRequested, RequestStatusSearching, RequestStatusReleaseSelected, RequestStatusAwaitingVPN,
		RequestStatusFetchingMetadata, RequestStatusDownloading, RequestStatusVerifying, RequestStatusImporting,
		RequestStatusKodiScanning, RequestStatusSeeding,
	}
	for _, status := range active {
		if !status.IsActive() {
			t.Errorf("expected %q to be active", status)
		}
	}
	inactive := []RequestStatus{RequestStatusAvailable, RequestStatusFailed, RequestStatusCancelled}
	for _, status := range inactive {
		if status.IsActive() {
			t.Errorf("expected %q not to be active", status)
		}
	}
}
