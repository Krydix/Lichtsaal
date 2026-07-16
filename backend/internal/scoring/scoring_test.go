package scoring

import (
	"github.com/christiantrieb/kodiyt-remote/backend/internal/releases"
	"reflect"
	"testing"
)

func TestEvaluateAcceptsAndExplainsScore(t *testing.T) {
	r := releases.Parse("Movie.2024.2160p.WEB-DL.DDP5.1.HDR.x265.REPACK-GROUP")
	p := Profile{AllowedResolutions: []string{"1080p", "2160p"}, AllowedSources: []string{"web-dl"}, ResolutionScores: map[string]int{"2160p": 100}, SourceScores: map[string]int{"web-dl": 40}, VideoCodecScores: map[string]int{"h265": 20}, AudioCodecScores: map[string]int{"eac3": 10}, DynamicRangeScores: map[string]int{"hdr": 15}, PreferredTerms: map[string]int{"group": 5}, RepackScore: 25}
	got := Evaluate(p, r)
	if !got.Accepted || got.Score != 215 {
		t.Fatalf("decision=%#v", got)
	}
	want := []string{"preferred_resolution", "preferred_source", "preferred_video_codec", "preferred_audio_codec", "preferred_dynamic_range", "preferred_term", "repack"}
	var codes []string
	for _, x := range got.Reasons {
		codes = append(codes, x.Code)
	}
	if !reflect.DeepEqual(codes, want) {
		t.Fatalf("codes=%v want=%v", codes, want)
	}
}

func TestEvaluateReturnsEveryRejection(t *testing.T) {
	r := releases.Parse("Film.2024.720p.CAM.GERMAN.DV.HDR.xvid-BAD")
	p := Profile{AllowedResolutions: []string{"1080p"}, AllowedSources: []string{"web-dl"}, AllowedVideoCodecs: []string{"h264", "h265"}, AllowedLanguages: []string{"en"}, RequiredLanguages: []string{"en"}, RejectHDR: true, RejectDolbyVision: true, RejectedTerms: []string{"BAD"}}
	got := Evaluate(p, r)
	if got.Accepted {
		t.Fatal("expected rejection")
	}
	want := []string{"disallowed_resolution", "disallowed_source", "disallowed_video_codec", "missing_language", "disallowed_language", "hdr_rejected", "dolby_vision_rejected", "rejected_term"}
	var codes []string
	for _, x := range got.Reasons {
		codes = append(codes, x.Code)
	}
	if !reflect.DeepEqual(codes, want) {
		t.Fatalf("codes=%v want=%v", codes, want)
	}
}

func TestEvaluateIsDeterministicAndExplainsNoMatch(t *testing.T) {
	r := releases.Parse("Odd.Release")
	p := Profile{}
	a := Evaluate(p, r)
	b := Evaluate(p, r)
	if !reflect.DeepEqual(a, b) {
		t.Fatal("not deterministic")
	}
	if len(a.Reasons) != 1 || a.Reasons[0].Code != "no_rules_matched" {
		t.Fatalf("reasons=%#v", a.Reasons)
	}
}
