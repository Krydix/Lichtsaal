package torrentengine

import (
	"crypto/sha256"
	"fmt"
	"path"
	"regexp"
	"strings"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
)

var videoExtensions = map[string]bool{
	".mkv": true, ".mp4": true, ".avi": true, ".m4v": true,
	".ts": true, ".mov": true, ".wmv": true,
}

var unwantedVideoName = regexp.MustCompile(`(?i)(^|[._ /-])(sample|trailer|featurette|extras?)([._ /-]|$)`)

func wantedFiles(downloadID string, request mediaRequest, files []runtimeFile) (map[string]bool, []downloadFile, error) {
	candidates := make([]runtimeFile, 0, len(files))
	all := make([]runtimeFile, 0, len(files))
	for _, file := range files {
		if !safeTorrentPath(file.Path()) {
			return nil, nil, fmt.Errorf("torrent contains unsafe file path %q", file.Path())
		}
		all = append(all, file)
		if videoExtensions[strings.ToLower(path.Ext(file.Path()))] && !unwantedVideoName.MatchString(file.Path()) {
			candidates = append(candidates, file)
		}
	}
	selected := make(map[string]bool)
	switch request.Scope.Kind {
	case app.ScopeMovie:
		if len(candidates) > 0 {
			selected[largestFile(candidates).Path()] = true
		}
	case app.ScopeEpisode:
		if request.Scope.Season != nil && request.Scope.Episode != nil {
			pattern := regexp.MustCompile(fmt.Sprintf(`(?i)s%02de%02d(?:\D|$)`, *request.Scope.Season, *request.Scope.Episode))
			for _, file := range candidates {
				if pattern.MatchString(file.Path()) {
					selected[file.Path()] = true
				}
			}
		}
		if len(selected) == 0 && len(candidates) > 0 {
			selected[largestFile(candidates).Path()] = true
		}
	case app.ScopeSeason, app.ScopeShow:
		for _, file := range candidates {
			selected[file.Path()] = true
		}
	default:
		return nil, nil, fmt.Errorf("unsupported request scope %q", request.Scope.Kind)
	}
	if len(selected) == 0 {
		return nil, nil, fmt.Errorf("torrent does not contain a selectable media file")
	}
	result := make([]downloadFile, 0, len(all))
	for _, file := range all {
		result = append(result, downloadFile{
			ID: stableFileID(downloadID, file.Path()), DownloadID: downloadID, Path: file.Path(), Length: file.Length(),
			CompletedBytes: file.BytesCompleted(), Selected: selected[file.Path()],
		})
	}
	return selected, result, nil
}

func largestFile(files []runtimeFile) runtimeFile {
	result := files[0]
	for _, file := range files[1:] {
		if file.Length() > result.Length() || (file.Length() == result.Length() && file.Path() < result.Path()) {
			result = file
		}
	}
	return result
}

func safeTorrentPath(value string) bool {
	if value == "" || strings.ContainsRune(value, 0) || strings.Contains(value, `\`) || path.IsAbs(value) {
		return false
	}
	cleaned := path.Clean(value)
	return cleaned == value && cleaned != "." && cleaned != ".." && !strings.HasPrefix(cleaned, "../")
}

func stableFileID(downloadID, value string) string {
	hash := sha256.Sum256([]byte(downloadID + "\x00" + value))
	return fmt.Sprintf("%x", hash[:16])
}
