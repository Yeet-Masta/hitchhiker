/// Why a request to YouTube failed, reduced to what the UI can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    /// Could not reach YouTube at all.
    #[error("network error: {0}")]
    Network(String),
    /// The video, channel or page does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// YouTube refuses to play this for an anonymous client (age gate,
    /// private, region lock, sign-in wall). Carries YouTube's own reason.
    #[error("{0}")]
    Unplayable(String),
    /// InnerTube answered with something the pinned parser did not expect.
    /// This is the "YouTube changed something" bucket: the fix is almost
    /// always bumping innertube-rs in `crates/api/Cargo.toml`.
    #[error("unexpected response from YouTube: {0}")]
    Upstream(String),
}

impl From<innertube_rs::error::InnertubeError> for ApiError {
    fn from(e: innertube_rs::error::InnertubeError) -> Self {
        use innertube_rs::error::InnertubeError as E;
        match e {
            E::Network(e) => Self::Network(e.to_string()),
            E::NotFound(m) => Self::NotFound(m),
            E::Restricted(m) | E::AuthenticationRequired(m) => Self::Unplayable(m),
            other => Self::Upstream(other.to_string()),
        }
    }
}
