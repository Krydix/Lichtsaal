package torrentengine

import (
	"context"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

type download = app.Download
type downloadFile = app.DownloadFile
type downloadState = app.DownloadState
type releaseCandidate = app.ReleaseCandidate
type mediaRequest = app.MediaRequest

type runtimeFactory func(string) (runtimeClient, error)

type runtimeClient interface {
	AddMagnet(string) (runtimeTorrent, error)
	AddMetainfo([]byte) (runtimeTorrent, error)
	Close() error
}

type runtimeTorrent interface {
	Ready() bool
	InfoHash() string
	Name() string
	Metainfo() ([]byte, error)
	Files() []runtimeFile
	Stats() runtimeStats
	Drop()
}

type runtimeFile interface {
	Path() string
	Length() int64
	BytesCompleted() int64
	Download()
}

type runtimeStats struct {
	BytesRead        int64
	BytesWritten     int64
	ActivePeers      int
	ConnectedSeeders int
}

type workflow interface {
	PrepareTorrentAcquisition(context.Context, string, string) (download, releaseCandidate, error)
	TorrentSource(context.Context, string) (releaseCandidate, error)
	GetRequest(context.Context, string) (mediaRequest, error)
	SaveDownloadProgress(context.Context, download, []downloadFile) error
	MarkDownloadState(context.Context, download, []downloadFile, downloadState, string) error
}
