package torrentengine

import (
	"testing"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

type selectionFile struct {
	path      string
	length    int64
	completed int64
	downloads int
}

func (file *selectionFile) Path() string          { return file.path }
func (file *selectionFile) Length() int64         { return file.length }
func (file *selectionFile) BytesCompleted() int64 { return file.completed }
func (file *selectionFile) Download()             { file.downloads++ }

func TestWantedFilesSelectsExpectedVideoForScope(t *testing.T) {
	files := []runtimeFile{
		&selectionFile{path: "Arrival.2016/sample.mkv", length: 200},
		&selectionFile{path: "Arrival.2016/Arrival.2016.1080p.mkv", length: 2_000},
		&selectionFile{path: "Arrival.2016/Arrival.2016.720p.mp4", length: 1_000},
		&selectionFile{path: "Arrival.2016/readme.txt", length: 10},
	}
	selected, snapshots, err := wantedFiles("download", app.MediaRequest{
		Scope: app.RequestScope{Kind: app.ScopeMovie},
	}, files)
	if err != nil {
		t.Fatal(err)
	}
	if len(selected) != 1 || !selected["Arrival.2016/Arrival.2016.1080p.mkv"] {
		t.Fatalf("selected files = %#v", selected)
	}
	if len(snapshots) != len(files) || snapshots[3].Selected {
		t.Fatalf("snapshots = %#v", snapshots)
	}
}

func TestWantedFilesSelectsMatchingEpisode(t *testing.T) {
	season, episode := 1, 2
	files := []runtimeFile{
		&selectionFile{path: "Show.S01E01.mkv", length: 900},
		&selectionFile{path: "Show.S01E02.mkv", length: 800},
		&selectionFile{path: "Show.S01E03.mkv", length: 1_000},
	}
	selected, _, err := wantedFiles("download", app.MediaRequest{
		Scope: app.RequestScope{Kind: app.ScopeEpisode, Season: &season, Episode: &episode},
	}, files)
	if err != nil {
		t.Fatal(err)
	}
	if len(selected) != 1 || !selected["Show.S01E02.mkv"] {
		t.Fatalf("selected files = %#v", selected)
	}
}

func TestWantedFilesRejectsUnsafeOrNonVideoPayloads(t *testing.T) {
	request := app.MediaRequest{Scope: app.RequestScope{Kind: app.ScopeMovie}}
	if _, _, err := wantedFiles("download", request, []runtimeFile{
		&selectionFile{path: "../escape.mkv", length: 100},
	}); err == nil {
		t.Fatal("unsafe traversal path was accepted")
	}
	if _, _, err := wantedFiles("download", request, []runtimeFile{
		&selectionFile{path: "installer.exe", length: 100},
	}); err == nil {
		t.Fatal("non-video payload was accepted")
	}
}
