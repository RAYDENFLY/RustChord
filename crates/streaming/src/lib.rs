pub mod addon;
pub mod proxy;
pub mod resolver;
pub mod source;
pub mod youtube;

pub use proxy::ProxyRouter;
pub use resolver::{SearchOutcome, SourceResolver};
pub use source::{
    AudioCodec, AudioStreamMeta, ManifestKind, MusicSource, QualityTier, ResolvedStream,
    SourceError, SourceHealth, SourceId, SourceKind, SourceTrack, StreamRequest, StreamTarget,
};
