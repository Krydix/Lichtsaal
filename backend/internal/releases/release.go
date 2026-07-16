// Package releases parses media release names into normalized facts.
package releases

type Kind string

const (
	KindUnknown    Kind = "unknown"
	KindMovie      Kind = "movie"
	KindEpisode    Kind = "episode"
	KindSeasonPack Kind = "season-pack"
)

// Release is a best-effort, policy-free description of a release name.
type Release struct {
	Raw, Title                     string
	Kind                           Kind
	Year, Season                   int
	Episodes                       []int
	AbsoluteEpisode                int
	Resolution, Source, VideoCodec string
	DynamicRange                   []string
	AudioCodec, AudioChannels      string
	Languages                      []string
	ReleaseGroup                   string
	Proper, Repack                 bool
}
