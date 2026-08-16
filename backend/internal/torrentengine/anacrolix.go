package torrentengine

import (
	"bytes"
	"errors"
	"log/slog"
	"os"
	"path/filepath"

	anacrolix "github.com/anacrolix/torrent"
	"github.com/anacrolix/torrent/metainfo"
	"github.com/anacrolix/torrent/storage"
)

type anacrolixRuntime struct {
	client *anacrolix.Client
}

func newAnacrolixRuntime(dataDir string) (runtimeClient, error) {
	logger := slog.New(slog.NewTextHandler(os.Stderr, &slog.HandlerOptions{Level: slog.LevelWarn}))
	fileStorage := storage.NewFileOpts(storage.NewFileClientOpts{
		ClientBaseDir: dataDir,
		Logger:        logger,
		TorrentDirMaker: func(baseDir string, _ *metainfo.Info, infoHash metainfo.Hash) string {
			return filepath.Join(baseDir, infoHash.HexString())
		},
	})
	configuration := anacrolix.NewDefaultClientConfig()
	configuration.DataDir = dataDir
	configuration.DefaultStorage = fileStorage
	configuration.Seed = true
	configuration.DisableIPv6 = true
	configuration.NoDefaultPortForwarding = true
	configuration.DisableWebtorrent = true
	configuration.Slogger = logger
	client, err := anacrolix.NewClient(configuration)
	if err != nil {
		_ = fileStorage.Close()
		return nil, err
	}
	return &anacrolixRuntime{client: client}, nil
}

func (runtime *anacrolixRuntime) AddMagnet(uri string) (runtimeTorrent, error) {
	torrent, err := runtime.client.AddMagnet(uri)
	if err != nil {
		return nil, err
	}
	return anacrolixTorrent{torrent}, nil
}

func (runtime *anacrolixRuntime) AddMetainfo(value []byte) (runtimeTorrent, error) {
	info, err := metainfo.Load(bytes.NewReader(value))
	if err != nil {
		return nil, err
	}
	torrent, err := runtime.client.AddTorrent(info)
	if err != nil {
		return nil, err
	}
	return anacrolixTorrent{torrent}, nil
}

func (runtime *anacrolixRuntime) Close() error {
	return errors.Join(runtime.client.Close()...)
}

type anacrolixTorrent struct {
	torrent *anacrolix.Torrent
}

func (torrent anacrolixTorrent) Ready() bool      { return torrent.torrent.Info() != nil }
func (torrent anacrolixTorrent) InfoHash() string { return torrent.torrent.InfoHash().HexString() }
func (torrent anacrolixTorrent) Name() string     { return torrent.torrent.Name() }
func (torrent anacrolixTorrent) Drop()            { torrent.torrent.Drop() }

func (torrent anacrolixTorrent) Metainfo() ([]byte, error) {
	var buffer bytes.Buffer
	value := torrent.torrent.Metainfo()
	if err := value.Write(&buffer); err != nil {
		return nil, err
	}
	return buffer.Bytes(), nil
}

func (torrent anacrolixTorrent) Files() []runtimeFile {
	files := torrent.torrent.Files()
	result := make([]runtimeFile, len(files))
	for index := range files {
		result[index] = anacrolixFile{files[index]}
	}
	return result
}

func (torrent anacrolixTorrent) Stats() runtimeStats {
	stats := torrent.torrent.Stats()
	return runtimeStats{
		BytesRead: stats.BytesReadUsefulData.Int64(), BytesWritten: stats.BytesWrittenData.Int64(),
		ActivePeers: stats.ActivePeers, ConnectedSeeders: stats.ConnectedSeeders,
	}
}

type anacrolixFile struct {
	file *anacrolix.File
}

func (file anacrolixFile) Path() string          { return file.file.Path() }
func (file anacrolixFile) Length() int64         { return file.file.Length() }
func (file anacrolixFile) BytesCompleted() int64 { return file.file.BytesCompleted() }
func (file anacrolixFile) Download()             { file.file.Download() }
