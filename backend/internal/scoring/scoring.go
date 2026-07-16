// Package scoring applies a deterministic, explainable quality profile to a release.
package scoring

import (
	"fmt"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
	"sort"
	"strings"
)

type ReasonKind string

const (
	ReasonScore       ReasonKind = "score"
	ReasonRejection   ReasonKind = "rejection"
	ReasonInformation ReasonKind = "information"
)

type Reason struct {
	Code    string     `json:"code"`
	Kind    ReasonKind `json:"kind"`
	Field   string     `json:"field"`
	Value   string     `json:"value,omitempty"`
	Points  int        `json:"points"`
	Message string     `json:"message"`
}
type Decision struct {
	Accepted bool     `json:"accepted"`
	Score    int      `json:"score"`
	Reasons  []Reason `json:"reasons"`
}

// Profile combines hard constraints and soft preferences. Empty allowed lists permit any value.
type Profile struct {
	AllowedResolutions, AllowedSources, AllowedVideoCodecs, AllowedAudioCodecs, AllowedLanguages           []string
	RequiredLanguages                                                                                      []string
	RejectUnknownResolution, RejectUnknownSource, RejectHDR, RejectDolbyVision                             bool
	ResolutionScores, SourceScores, VideoCodecScores, AudioCodecScores, LanguageScores, DynamicRangeScores map[string]int
	PreferredTerms                                                                                         map[string]int
	RejectedTerms                                                                                          []string
	ProperScore, RepackScore                                                                               int
}

// Evaluate returns all applicable reasons in a stable order. Hard rejections do not suppress scoring explanations.
func Evaluate(p Profile, r releases.Release) Decision {
	d := Decision{Accepted: true, Reasons: make([]Reason, 0)}
	reject := func(code, field, value, msg string) {
		d.Accepted = false
		d.Reasons = append(d.Reasons, Reason{Code: code, Kind: ReasonRejection, Field: field, Value: value, Message: msg})
	}
	score := func(code, field, value string, points int, msg string) {
		if points == 0 {
			return
		}
		d.Score += points
		d.Reasons = append(d.Reasons, Reason{Code: code, Kind: ReasonScore, Field: field, Value: value, Points: points, Message: msg})
	}
	checkAllowed := func(field, value string, allowed []string, rejectUnknown bool) {
		if value == "" {
			if rejectUnknown {
				reject("unknown_"+field, field, value, "release does not declare "+field)
			}
			return
		}
		if len(allowed) > 0 && !containsFold(allowed, value) {
			reject("disallowed_"+field, field, value, fmt.Sprintf("%s %q is not allowed", field, value))
		}
	}
	checkAllowed("resolution", r.Resolution, p.AllowedResolutions, p.RejectUnknownResolution)
	checkAllowed("source", r.Source, p.AllowedSources, p.RejectUnknownSource)
	checkAllowed("video_codec", r.VideoCodec, p.AllowedVideoCodecs, false)
	checkAllowed("audio_codec", r.AudioCodec, p.AllowedAudioCodecs, false)
	for _, lang := range sorted(p.RequiredLanguages) {
		if !containsFold(r.Languages, lang) {
			reject("missing_language", "language", lang, fmt.Sprintf("required language %q was not detected", lang))
		}
	}
	if len(p.AllowedLanguages) > 0 {
		for _, lang := range r.Languages {
			if lang != "multi" && lang != "dual" && !containsFold(p.AllowedLanguages, lang) {
				reject("disallowed_language", "language", lang, fmt.Sprintf("language %q is not allowed", lang))
			}
		}
	}
	if p.RejectHDR && hasHDR(r.DynamicRange) {
		reject("hdr_rejected", "dynamic_range", strings.Join(r.DynamicRange, ","), "HDR releases are not allowed")
	}
	if p.RejectDolbyVision && containsFold(r.DynamicRange, "dolby-vision") {
		reject("dolby_vision_rejected", "dynamic_range", "dolby-vision", "Dolby Vision releases are not allowed")
	}
	upperRaw := " " + normalize(r.Raw) + " "
	for _, term := range sorted(p.RejectedTerms) {
		if phraseMatch(upperRaw, term) {
			reject("rejected_term", "term", term, fmt.Sprintf("title contains rejected term %q", term))
		}
	}
	scoreMap := func(field, value string, values map[string]int) {
		if value != "" {
			score("preferred_"+field, field, value, lookupFold(values, value), fmt.Sprintf("%s preference for %q", field, value))
		}
	}
	scoreMap("resolution", r.Resolution, p.ResolutionScores)
	scoreMap("source", r.Source, p.SourceScores)
	scoreMap("video_codec", r.VideoCodec, p.VideoCodecScores)
	scoreMap("audio_codec", r.AudioCodec, p.AudioCodecScores)
	for _, v := range sorted(r.Languages) {
		score("preferred_language", "language", v, lookupFold(p.LanguageScores, v), fmt.Sprintf("language preference for %q", v))
	}
	for _, v := range sorted(r.DynamicRange) {
		score("preferred_dynamic_range", "dynamic_range", v, lookupFold(p.DynamicRangeScores, v), fmt.Sprintf("dynamic range preference for %q", v))
	}
	terms := mapKeysSorted(p.PreferredTerms)
	for _, term := range terms {
		if phraseMatch(upperRaw, term) {
			score("preferred_term", "term", term, p.PreferredTerms[term], fmt.Sprintf("title contains preferred term %q", term))
		}
	}
	if r.Proper {
		score("proper", "proper", "true", p.ProperScore, "release is marked PROPER")
	}
	if r.Repack {
		score("repack", "repack", "true", p.RepackScore, "release is marked REPACK or RERIP")
	}
	if len(d.Reasons) == 0 {
		d.Reasons = append(d.Reasons, Reason{Code: "no_rules_matched", Kind: ReasonInformation, Message: "release passed without matching a scored preference"})
	}
	return d
}
func hasHDR(vs []string) bool {
	for _, v := range vs {
		if v == "hdr" || strings.HasPrefix(v, "hdr10") || v == "hlg" {
			return true
		}
	}
	return false
}
func containsFold(vs []string, w string) bool {
	for _, v := range vs {
		if strings.EqualFold(v, w) {
			return true
		}
	}
	return false
}
func lookupFold(m map[string]int, w string) int {
	if v, ok := m[w]; ok {
		return v
	}
	for _, k := range mapKeysSorted(m) {
		if strings.EqualFold(k, w) {
			return m[k]
		}
	}
	return 0
}
func sorted(vs []string) []string {
	o := append([]string(nil), vs...)
	sort.Slice(o, func(i, j int) bool { return strings.ToLower(o[i]) < strings.ToLower(o[j]) })
	return o
}
func mapKeysSorted(m map[string]int) []string {
	o := make([]string, 0, len(m))
	for k := range m {
		o = append(o, k)
	}
	return sorted(o)
}
func normalize(v string) string {
	return strings.Join(strings.FieldsFunc(strings.ToUpper(v), func(r rune) bool { return !(r >= 'A' && r <= 'Z' || r >= '0' && r <= '9') }), " ")
}
func phraseMatch(normalized, term string) bool {
	return strings.Contains(normalized, " "+normalize(term)+" ")
}
