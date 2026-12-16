//! `YtError` taxonomy (technical plan §6) and the mapping from `playabilityStatus`.

use crate::innertube::Playability;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum YtError {
    #[error("offline")]
    Offline,
    #[error("timeout")]
    Timeout,
    #[error("network: {0}")]
    Network(String),
    #[error("rate limited (HTTP 429)")]
    RateLimited,
    #[error("http status {0}")]
    Http(u16),
    #[error("bot check: {0}")]
    BotCheck(String),
    #[error("stream forbidden (HTTP 403)")]
    StreamForbidden,
    #[error("no playable format")]
    NoPlayableFormat,
    #[error("age restricted")]
    AgeRestricted,
    #[error("private video")]
    Private,
    #[error("removed or unavailable: {0}")]
    Removed(String),
    #[error("members only")]
    MembersOnly,
    #[error("not available in this region")]
    GeoBlocked,
    #[error("live event not started: {0}")]
    LiveUpcoming(String),
    #[error("premiere not started: {0}")]
    Premiere(String),
    /// UNPLAYABLE "This video is not available" for this client (e.g. made-for-kids on
    /// visionos/android_vr); the next route may still work.
    #[error("not available for this client: {0}")]
    ClientUnavailable(String),
    /// "The page needs to be reloaded": the client context was rejected.
    #[error("client context rejected")]
    ClientRejected,
    /// Status or wording Mica does not recognise. Retryable: the next route may work.
    #[error("unrecognised playability status {0}: {1}")]
    Unknown(String, String),
    /// A response body went over its size cap (player/search 2 MB, playlists 1 MB).
    #[error("response too large")]
    TooLarge,
    /// A URL outside the host allowlist (https + YouTube/googlevideo hosts only).
    #[error("untrusted url")]
    UntrustedUrl,
    #[error("invalid input: {0}")]
    InvalidInput(&'static str),
    #[error("parse: {0}")]
    Parse(String),
    /// A response nested deeper than `feed::MAX_DEPTH`: refused before it can exhaust a
    /// small thread stack.
    #[error("response nested too deeply")]
    TooDeep,
    #[error("not implemented: {0}")]
    Unimplemented(&'static str),
}

impl YtError {
    /// Whether trying the next route in the chain can help.
    pub fn try_next_route(&self) -> bool {
        matches!(
            self,
            YtError::BotCheck(_)
                | YtError::StreamForbidden
                | YtError::NoPlayableFormat
                | YtError::ClientUnavailable(_)
                | YtError::ClientRejected
                | YtError::Parse(_)
                | YtError::Unimplemented(_)
                | YtError::Unknown(..)
                | YtError::UntrustedUrl
                // A 403 on the player POST rejects this client, not the stream.
                | YtError::Http(403)
        )
    }

    /// Map a non-OK playability status to an error. Returns `None` for `OK`.
    pub fn from_playability(p: &Playability) -> Option<YtError> {
        let reason = p.reason.clone().unwrap_or_default();
        let all = format!("{} {}", reason, p.subreason.clone().unwrap_or_default()).to_lowercase();
        let has = |s: &str| all.contains(s);
        Some(match p.status.as_str() {
            "OK" => return None,
            "LOGIN_REQUIRED" => {
                if has("not a bot") {
                    YtError::BotCheck(reason)
                } else if has("reloaded") {
                    YtError::ClientRejected
                } else if age_restricted(&all) {
                    YtError::AgeRestricted
                } else if has("member") {
                    YtError::MembersOnly
                } else if has("private") {
                    YtError::Private
                } else {
                    YtError::Unknown(p.status.clone(), reason)
                }
            }
            "AGE_CHECK_REQUIRED" | "CONTENT_CHECK_REQUIRED" => YtError::AgeRestricted,
            "LIVE_STREAM_OFFLINE" => {
                // The reason says when it starts ("Premieres in 2 hours"); some responses
                // carry that line only in the error screen's subreason.
                let when = if reason.is_empty() {
                    p.subreason.clone().unwrap_or_default()
                } else {
                    reason
                };
                if has("premiere") {
                    YtError::Premiere(when)
                } else {
                    YtError::LiveUpcoming(when)
                }
            }
            "UNPLAYABLE" | "ERROR" => {
                if has("member") {
                    YtError::MembersOnly
                } else if has("removed") || has("violating") {
                    YtError::Removed(reason)
                } else if has("available in your country") || has("in your region") {
                    YtError::GeoBlocked
                } else if has("reloaded") {
                    YtError::ClientRejected
                } else if has("private") {
                    YtError::Private
                } else if age_restricted(&all) {
                    YtError::AgeRestricted
                } else if p.status == "UNPLAYABLE" && has("not available") {
                    YtError::ClientUnavailable(reason)
                } else if has("unavailable")
                    || has("no longer available")
                    || has("terminated")
                    || has("does not exist")
                {
                    YtError::Removed(reason)
                } else {
                    YtError::Unknown(p.status.clone(), reason)
                }
            }
            other => YtError::Unknown(other.to_string(), reason),
        })
    }

    /// Converts a reqwest error without its URL: stream URLs carry signed parameters that
    /// must never reach logs or error screens.
    pub(crate) fn from_reqwest(e: reqwest::Error) -> YtError {
        let e = e.without_url();
        if e.is_timeout() {
            YtError::Timeout
        } else if e.is_connect() {
            YtError::Offline
        } else if e.is_decode() {
            YtError::Parse("body decode".into())
        } else {
            YtError::Network(e.to_string())
        }
    }
}

/// Matches YouTube's age-gate wording without catching words such as "page" or "usage".
fn age_restricted(all: &str) -> bool {
    [
        "age-restricted",
        "age restricted",
        "confirm your age",
        "age verification",
        "inappropriate for some users",
    ]
    .iter()
    .any(|p| all.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::innertube::Playability;

    fn p(status: &str, reason: &str) -> Playability {
        Playability {
            status: status.into(),
            reason: Some(reason.into()),
            subreason: None,
        }
    }

    #[test]
    fn page_reload_is_not_age_gate() {
        assert_eq!(
            YtError::from_playability(&p("LOGIN_REQUIRED", "The page needs to be reloaded.")),
            Some(YtError::ClientRejected)
        );
        assert_eq!(
            YtError::from_playability(&p("UNPLAYABLE", "The page needs to be reloaded.")),
            Some(YtError::ClientRejected)
        );
    }

    #[test]
    fn an_unstarted_stream_keeps_the_line_that_says_when() {
        let q = |reason: Option<&str>, sub: Option<&str>| Playability {
            status: "LIVE_STREAM_OFFLINE".into(),
            reason: reason.map(Into::into),
            subreason: sub.map(Into::into),
        };
        assert_eq!(
            YtError::from_playability(&q(Some("Premieres in 2 hours"), None)),
            Some(YtError::Premiere("Premieres in 2 hours".into()))
        );
        assert_eq!(
            YtError::from_playability(&q(None, Some("Live event will begin in 3 hours."))),
            Some(YtError::LiveUpcoming(
                "Live event will begin in 3 hours.".into()
            ))
        );
    }

    #[test]
    fn real_age_gate_still_detected() {
        assert_eq!(
            YtError::from_playability(&p("LOGIN_REQUIRED", "Sign in to confirm your age")),
            Some(YtError::AgeRestricted)
        );
    }
}
