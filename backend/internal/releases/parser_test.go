package releases

import (
	"reflect"
	"testing"
)

func TestParseRepresentativeNames(t *testing.T) {
	tests := []struct {
		name, raw string
		want      Release
	}{
		{"movie", "Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX.mkv", Release{Title: "Dune Part Two", Kind: KindMovie, Year: 2024, Resolution: "2160p", Source: "web-dl", VideoCodec: "h265", DynamicRange: []string{"dolby-vision", "hdr"}, AudioCodec: "eac3", AudioChannels: "5.1", ReleaseGroup: "FLUX"}},
		{"episode range", "The.Bear.S03E01-E03.1080p.WEB.H264-GROUP", Release{Title: "The Bear", Kind: KindEpisode, Season: 3, Episodes: []int{1, 2, 3}, Resolution: "1080p", Source: "web-rip", VideoCodec: "h264", ReleaseGroup: "GROUP"}},
		{"season pack", "Dark.S02.GERMAN.DUAL.1080p.BluRay.x265.REPACK-GROUP", Release{Title: "Dark", Kind: KindSeasonPack, Season: 2, Resolution: "1080p", Source: "blu-ray", VideoCodec: "h265", Languages: []string{"de", "dual"}, ReleaseGroup: "GROUP", Repack: true}},
		{"anime absolute", "[SubsPlease] Frieren - 28 (1080p) [ABC123].mkv", Release{Title: "Frieren", Kind: KindEpisode, AbsoluteEpisode: 28, Resolution: "1080p"}},
		{"alternate episode", "Doctor.Who.2005.1x02.720p.HDTV.x264-LOL", Release{Title: "Doctor Who", Kind: KindEpisode, Year: 2005, Season: 1, Episodes: []int{2}, Resolution: "720p", Source: "hdtv", VideoCodec: "h264", ReleaseGroup: "LOL"}},
		{"title containing a year", "Blade.Runner.2049.2017.1080p.BluRay.x265-GROUP", Release{Title: "Blade Runner 2049", Kind: KindMovie, Year: 2017, Resolution: "1080p", Source: "blu-ray", VideoCodec: "h265", ReleaseGroup: "GROUP"}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			got := Parse(tt.raw)
			got.Raw = ""
			if !reflect.DeepEqual(got, tt.want) {
				t.Fatalf("got %#v\nwant %#v", got, tt.want)
			}
		})
	}
}

func TestParseUnknownDoesNotInventFacts(t *testing.T) {
	got := Parse("A.Strangely.Named.Release")
	if got.Kind != KindUnknown || got.Year != 0 || got.Resolution != "" {
		t.Fatalf("unexpected facts: %#v", got)
	}
	if got.Title != "A Strangely Named Release" {
		t.Fatalf("title=%q", got.Title)
	}
}
