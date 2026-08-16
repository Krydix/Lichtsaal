package importing

import (
	"fmt"
	"path"
	"regexp"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
)

var windowsReservedName = regexp.MustCompile(`(?i)^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\..*)?$`)

func libraryRelativePaths(request app.MediaRequest, candidate app.ReleaseCandidate, files []app.DownloadFile, moviesFolder, seriesFolder string) (map[string]string, error) {
	title := safeSegment(request.Title)
	identity := title
	if candidate.Parsed.Year > 0 {
		identity += fmt.Sprintf(" (%d)", candidate.Parsed.Year)
	}
	identity += fmt.Sprintf(" {tmdb=%s}", safeSegment(request.Media.ID))
	quality := qualitySuffix(candidate.Parsed)
	result := make(map[string]string, len(files))
	switch request.Scope.Kind {
	case app.ScopeMovie:
		if len(files) != 1 {
			return nil, fmt.Errorf("movie import requires exactly one selected video, got %d", len(files))
		}
		extension, err := safeVideoExtension(files[0].Path)
		if err != nil {
			return nil, err
		}
		result[files[0].ID] = path.Join(moviesFolder, identity, identity+quality+extension)
	case app.ScopeEpisode, app.ScopeSeason, app.ScopeShow:
		seen := make(map[string]string)
		for _, file := range files {
			extension, err := safeVideoExtension(file.Path)
			if err != nil {
				return nil, err
			}
			season, episodes, err := episodeIdentity(request, file)
			if err != nil {
				return nil, err
			}
			for _, episode := range episodes {
				key := fmt.Sprintf("S%02dE%02d", season, episode)
				if previous := seen[key]; previous != "" {
					return nil, fmt.Errorf("episode %s occurs in both %q and %q", key, previous, file.Path)
				}
				seen[key] = file.Path
			}
			episodeToken := fmt.Sprintf("S%02dE%02d", season, episodes[0])
			if len(episodes) > 1 {
				episodeToken += fmt.Sprintf("-E%02d", episodes[len(episodes)-1])
			}
			episodeTitle := fmt.Sprintf("Episode %02d", episodes[0])
			if len(episodes) > 1 {
				episodeTitle = fmt.Sprintf("Episodes %02d-%02d", episodes[0], episodes[len(episodes)-1])
			}
			fileName := fmt.Sprintf("%s - %s - %s%s%s", title, episodeToken, episodeTitle, quality, extension)
			result[file.ID] = path.Join(seriesFolder, identity, fmt.Sprintf("Season %02d", season), fileName)
		}
	default:
		return nil, fmt.Errorf("unsupported import scope %q", request.Scope.Kind)
	}
	return result, nil
}

func episodeIdentity(request app.MediaRequest, file app.DownloadFile) (int, []int, error) {
	parsed := releases.Parse(path.Base(file.Path))
	if request.Scope.Kind == app.ScopeEpisode && request.Scope.Season != nil && request.Scope.Episode != nil {
		if len(parsed.Episodes) > 0 && (parsed.Season != *request.Scope.Season || !containsEpisode(parsed.Episodes, *request.Scope.Episode)) {
			return 0, nil, fmt.Errorf("selected file %q does not match requested S%02dE%02d", file.Path, *request.Scope.Season, *request.Scope.Episode)
		}
		return *request.Scope.Season, []int{*request.Scope.Episode}, nil
	}
	if len(parsed.Episodes) == 0 {
		return 0, nil, fmt.Errorf("selected TV file %q has no season/episode identity", file.Path)
	}
	if request.Scope.Kind == app.ScopeSeason && request.Scope.Season != nil && parsed.Season != *request.Scope.Season {
		return 0, nil, fmt.Errorf("selected file %q belongs to season %d, expected season %d", file.Path, parsed.Season, *request.Scope.Season)
	}
	return parsed.Season, parsed.Episodes, nil
}

func containsEpisode(episodes []int, wanted int) bool {
	for _, episode := range episodes {
		if episode == wanted {
			return true
		}
	}
	return false
}

func qualitySuffix(parsed releases.Release) string {
	parts := make([]string, 0, 2)
	if parsed.Resolution != "" {
		parts = append(parts, parsed.Resolution)
	}
	if parsed.Source != "" {
		parts = append(parts, strings.ToUpper(parsed.Source))
	}
	if len(parts) == 0 {
		return ""
	}
	return " [" + strings.Join(parts, " ") + "]"
}

func safeVideoExtension(value string) (string, error) {
	extension := strings.ToLower(path.Ext(value))
	switch extension {
	case ".mkv", ".mp4", ".avi", ".m4v", ".ts", ".mov", ".wmv":
		return extension, nil
	default:
		return "", fmt.Errorf("selected file %q is not a supported video", value)
	}
}

func safeSegment(value string) string {
	value = strings.Map(func(character rune) rune {
		if character < 32 || character == 127 || strings.ContainsRune(`<>:"/\|?*`, character) {
			return ' '
		}
		if unicode.IsSpace(character) {
			return ' '
		}
		return character
	}, strings.TrimSpace(value))
	value = strings.Join(strings.Fields(value), " ")
	value = strings.Trim(value, " .")
	if value == "" {
		value = "Untitled"
	}
	if windowsReservedName.MatchString(value) {
		value = "_" + value
	}
	runes := []rune(value)
	if len(runes) > 120 {
		value = strings.TrimRight(string(runes[:120]), " .")
	}
	if !utf8.ValidString(value) {
		return "Untitled"
	}
	return value
}
