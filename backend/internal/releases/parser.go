package releases

import (
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"unicode"
)

var (
	yearRE       = regexp.MustCompile(`(?i)((?:19|20)\d{2})`)
	episodeRE    = regexp.MustCompile(`(?i)(?:^|[^A-Z0-9])S(\d{1,2})[ ._-]*E(\d{1,3})(?:[ ._-]*(?:-?[ ._-]*E?)(\d{1,3}))?`)
	xEpisodeRE   = regexp.MustCompile(`(?i)(?:^|[^A-Z0-9])(\d{1,2})X(\d{1,3})(?:[ ._-]*-[ ._-]*(\d{1,3}))?`)
	seasonRE     = regexp.MustCompile(`(?i)(?:^|[^A-Z0-9])S(?:EASON[ ._-]*)?(\d{1,2})(?:$|[^A-Z0-9]|E\d)`)
	absoluteRE   = regexp.MustCompile(`(?i)(?:[ ]-[ ]|[._])((?:0?[1-9]|[1-9]\d{1,2}))(?:V\d+)?[ ._()\[\]-]+(?:480P|576P|720P|1080[PI]|2160P|4K)\b`)
	resolutionRE = regexp.MustCompile(`(?i)(?:^|[^A-Z0-9])(2160P|1080[PI]|720P|576P|480P|4K|UHD)(?:$|[^A-Z0-9])`)
	channelsRE   = regexp.MustCompile(`(?i)(?:^|[^0-9])([257])[ ._-]([01])(?:$|[^0-9])`)
	groupRE      = regexp.MustCompile(`-([A-Za-z][A-Za-z0-9._]{1,31})(?:\[[^\]]+\])?$`)
	leadingTagRE = regexp.MustCompile(`^\[[^\]]+\][ ._-]*`)
)

type marker struct {
	value    string
	patterns []string
}

var sourceMarkers = []marker{{"remux", []string{"REMUX"}}, {"web-dl", []string{"WEB DL", "WEBDL"}}, {"web-rip", []string{"WEB RIP", "WEBRIP", "WEB"}}, {"blu-ray", []string{"BLU RAY", "BLURAY", "BDRIP", "BRRIP", "BDMV"}}, {"hdtv", []string{"HDTV", "PDTV"}}, {"dvd", []string{"DVDRIP", "DVD RIP", "DVD"}}, {"cam", []string{"TELESYNC", "HDTS", "CAMRIP", "CAM"}}}
var codecMarkers = []marker{{"av1", []string{"AV1"}}, {"h265", []string{"H 265", "H265", "X265", "HEVC"}}, {"h264", []string{"H 264", "H264", "X264", "AVC"}}, {"xvid", []string{"XVID"}}}
var audioMarkers = []marker{{"truehd", []string{"TRUEHD"}}, {"dts-x", []string{"DTS X"}}, {"dts-hd-ma", []string{"DTS HD MA", "DTSHD MA"}}, {"dts-hd", []string{"DTS HD", "DTSHD"}}, {"eac3", []string{"EAC3", "E AC 3", "DDP", "DDP5", "DDP7", "DD PLUS"}}, {"ac3", []string{"AC3", "AC 3", "DOLBY DIGITAL", "DD"}}, {"aac", []string{"AAC"}}, {"flac", []string{"FLAC"}}, {"opus", []string{"OPUS"}}, {"mp3", []string{"MP3"}}}
var languageMarkers = []marker{{"de", []string{"GERMAN", "GER DUB", "DEUTSCH"}}, {"en", []string{"ENGLISH", "ENG DUB", "ENG SUB"}}, {"ja", []string{"JAPANESE", "JPN", "JAP DUB"}}, {"fr", []string{"FRENCH", "TRUEFRENCH", "VFF", "VFQ"}}, {"es", []string{"SPANISH", "CASTILIAN", "LATINO"}}, {"it", []string{"ITALIAN"}}, {"multi", []string{"MULTI"}}, {"dual", []string{"DUAL AUDIO", "DUAL", "GERMAN DL"}}}

// Parse derives identity and quality facts from a scene-style release name.
func Parse(raw string) Release {
	r := Release{Raw: raw, Kind: KindUnknown}
	name := strings.TrimSpace(raw)
	if ext := filepath.Ext(name); mediaExtension(ext) {
		name = strings.TrimSuffix(name, ext)
	}
	r.ReleaseGroup, name = parseGroup(name)
	words := normalizedWords(name)
	r.Resolution = parseResolution(name)
	r.Source = findMarker(words, sourceMarkers)
	r.VideoCodec = findMarker(words, codecMarkers)
	r.DynamicRange = parseDynamicRange(words)
	r.AudioCodec = findMarker(words, audioMarkers)
	r.AudioChannels = parseChannels(name)
	r.Languages = findMarkers(words, languageMarkers)
	r.Proper = hasWord(words, "PROPER")
	r.Repack = hasWord(words, "REPACK") || hasWord(words, "RERIP")
	cut := len(name)
	if m := lastYearMatch(name); m != nil {
		r.Year, _ = strconv.Atoi(name[m[2]:m[3]])
		cut = min(cut, m[2])
	}
	if m := episodeRE.FindStringSubmatchIndex(name); m != nil {
		r.Season, _ = strconv.Atoi(name[m[2]:m[3]])
		first, _ := strconv.Atoi(name[m[4]:m[5]])
		r.Episodes = []int{first}
		if m[6] >= 0 {
			last, _ := strconv.Atoi(name[m[6]:m[7]])
			r.Episodes = expandEpisodes(first, last)
		}
		r.Kind = KindEpisode
		cut = min(cut, markerStart(name, m[0]))
	} else if m := xEpisodeRE.FindStringSubmatchIndex(name); m != nil {
		r.Season, _ = strconv.Atoi(name[m[2]:m[3]])
		first, _ := strconv.Atoi(name[m[4]:m[5]])
		r.Episodes = []int{first}
		if m[6] >= 0 {
			last, _ := strconv.Atoi(name[m[6]:m[7]])
			r.Episodes = expandEpisodes(first, last)
		}
		r.Kind = KindEpisode
		cut = min(cut, markerStart(name, m[0]))
	} else if m := seasonRE.FindStringSubmatchIndex(name); m != nil {
		r.Season, _ = strconv.Atoi(name[m[2]:m[3]])
		r.Kind = KindSeasonPack
		cut = min(cut, markerStart(name, m[0]))
	} else if m := absoluteRE.FindStringSubmatchIndex(name); m != nil {
		r.AbsoluteEpisode, _ = strconv.Atoi(name[m[2]:m[3]])
		r.Kind = KindEpisode
		cut = min(cut, m[2])
	}
	if r.Kind == KindUnknown && (r.Year != 0 || r.Resolution != "" || r.Source != "") {
		r.Kind = KindMovie
	}
	cut = min(cut, technicalCut(name))
	r.Title = cleanTitle(name[:cut])
	return r
}

func lastYearMatch(name string) []int {
	matches := yearRE.FindAllStringSubmatchIndex(name, -1)
	for index := len(matches) - 1; index >= 0; index-- {
		match := matches[index]
		if match[2] > 0 && asciiDigit(name[match[2]-1]) {
			continue
		}
		if match[3] < len(name) && asciiDigit(name[match[3]]) {
			continue
		}
		return match
	}
	return nil
}

func asciiDigit(value byte) bool { return value >= '0' && value <= '9' }
func parseGroup(name string) (string, string) {
	m := groupRE.FindStringSubmatchIndex(name)
	if m == nil {
		return "", name
	}
	c := name[m[2]:m[3]]
	switch strings.ToUpper(c) {
	case "DL", "RIP", "DTS", "HD", "MA", "HDR", "DV", "PROPER", "REPACK":
		return "", name
	}
	return c, strings.TrimSpace(name[:m[0]])
}
func parseResolution(name string) string {
	m := resolutionRE.FindStringSubmatch(name)
	if len(m) == 0 {
		return ""
	}
	switch strings.ToUpper(m[1]) {
	case "4K", "UHD", "2160P":
		return "2160p"
	case "1080I":
		return "1080i"
	default:
		return strings.ToLower(m[1])
	}
}
func parseDynamicRange(w string) []string {
	var o []string
	if hasWord(w, "DOLBY VISION") || hasWord(w, "DOVI") || hasWord(w, "DV") {
		o = append(o, "dolby-vision")
	}
	if hasWord(w, "HDR10+") || hasWord(w, "HDR10 PLUS") {
		o = append(o, "hdr10+")
	} else if hasWord(w, "HDR10") {
		o = append(o, "hdr10")
	} else if hasWord(w, "HDR") {
		o = append(o, "hdr")
	}
	if hasWord(w, "HLG") {
		o = append(o, "hlg")
	}
	return o
}
func parseChannels(n string) string {
	m := channelsRE.FindStringSubmatch(n)
	if len(m) == 0 {
		return ""
	}
	return m[1] + "." + m[2]
}
func findMarker(w string, ms []marker) string {
	for _, m := range ms {
		for _, p := range m.patterns {
			if hasWord(w, p) {
				return m.value
			}
		}
	}
	return ""
}
func findMarkers(w string, ms []marker) []string {
	var o []string
	for _, m := range ms {
		if findMarker(w, []marker{m}) != "" {
			o = append(o, m.value)
		}
	}
	return o
}
func normalizedWords(v string) string {
	var b strings.Builder
	b.WriteByte(' ')
	space := true
	for _, r := range strings.ToUpper(v) {
		if unicode.IsLetter(r) || unicode.IsDigit(r) || r == '+' {
			b.WriteRune(r)
			space = false
		} else if !space {
			b.WriteByte(' ')
			space = true
		}
	}
	if !space {
		b.WriteByte(' ')
	}
	return b.String()
}
func hasWord(w, p string) bool {
	return strings.Contains(" "+strings.TrimSpace(w)+" ", " "+strings.TrimSpace(p)+" ")
}
func technicalCut(n string) int {
	ps := []*regexp.Regexp{resolutionRE, regexp.MustCompile(`(?i)(?:^|[^A-Z0-9])(?:WEB[ ._-]?(?:DL|RIP)|BLU[ ._-]?RAY|BDRIP|BRRIP|REMUX|HDTV|DVDRIP|CAMRIP)(?:$|[^A-Z0-9])`), regexp.MustCompile(`(?i)(?:^|[^A-Z0-9])(?:X26[45]|H[ ._-]?26[45]|HEVC|AVC|AV1|XVID)(?:$|[^A-Z0-9])`)}
	c := len(n)
	for _, p := range ps {
		if m := p.FindStringIndex(n); m != nil {
			c = min(c, markerStart(n, m[0]))
		}
	}
	return c
}
func markerStart(n string, s int) int {
	for s < len(n) && isSeparator(rune(n[s])) {
		s++
	}
	return s
}
func cleanTitle(v string) string {
	v = leadingTagRE.ReplaceAllString(strings.TrimSpace(v), "")
	v = strings.Trim(v, " ._-()[]")
	var b strings.Builder
	space := false
	for _, r := range v {
		if isSeparator(r) {
			if !space && b.Len() > 0 {
				b.WriteByte(' ')
				space = true
			}
			continue
		}
		b.WriteRune(r)
		space = false
	}
	return strings.TrimSpace(b.String())
}
func expandEpisodes(a, z int) []int {
	if z <= a || z-a > 100 {
		if z > 0 && z != a {
			return []int{a, z}
		}
		return []int{a}
	}
	o := make([]int, 0, z-a+1)
	for n := a; n <= z; n++ {
		o = append(o, n)
	}
	return o
}
func isSeparator(r rune) bool { return unicode.IsSpace(r) || r == '.' || r == '_' || r == '-' }
func mediaExtension(e string) bool {
	switch strings.ToLower(e) {
	case ".torrent", ".mkv", ".mp4", ".avi", ".m4v", ".ts", ".mov", ".wmv":
		return true
	}
	return false
}
