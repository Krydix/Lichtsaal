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
