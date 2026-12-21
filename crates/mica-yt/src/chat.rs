//! Read-only live chat and chat replay (`live_chat/get_live_chat`, `get_live_chat_replay`).
//! The watch page's `next` response names where the chat starts ([`chat_ref`]); each
//! response of the chat endpoints is parsed by [`parse_chat`] into plain messages and the
//! tokens for the next request. Everything in a response is untrusted: counts and text
//! lengths are capped, text is cleaned, unknown kinds of message are skipped.

use crate::feed::clean;
use serde_json::Value;

/// Messages kept from one response (the newest ones when there are more).
pub const MAX_PAGE: usize = 250;
/// Chat actions read from one response.
const MAX_ACTIONS: usize = 600;
const MAX_TEXT: usize = 300;
const MAX_AUTHOR: usize = 60;
const MAX_AMOUNT: usize = 24;
const MAX_ID: usize = 120;
const MAX_TOKEN: usize = 4096;
/// Bounds for the polling interval the server asks for, in milliseconds.
const MIN_WAIT_MS: u64 = 1_500;
const MAX_WAIT_MS: u64 = 30_000;

/// Where a video's chat starts, from its `next` response.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ChatRef {
    pub continuation: String,
    /// The stream is over and its chat is replayed with the video.
    pub replay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Text,
    /// A Super Chat or Super Sticker: `amount` is set.
    Paid,
    /// A new member, a milestone or gifted memberships.
    Member,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: String,
    /// Replay: when it appeared, in milliseconds of video time. Live: 0.
    pub offset_ms: u64,
    pub author: String,
    pub text: String,
    pub amount: Option<String>,
    pub kind: ChatKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatNext {
    pub continuation: String,
    /// How long the server asks to wait before the next request.
    pub wait_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatPage {
    pub messages: Vec<ChatMessage>,
    pub next: Option<ChatNext>,
    /// Replay only: the token to ask with after a jump in the video.
    pub seek: Option<String>,
}

fn token(c: &Value) -> Option<String> {
    c["continuation"]
        .as_str()
        .filter(|t| !t.is_empty() && t.len() <= MAX_TOKEN)
        .map(str::to_owned)
}

/// The chat of a watch page's `next` response, if it has one (a live stream or a replay;
/// videos without chat have none or only a `conversationBarRenderer` notice).
pub fn chat_ref(next: &Value) -> Option<ChatRef> {
    let chat =
        &next["contents"]["twoColumnWatchNextResults"]["conversationBar"]["liveChatRenderer"];
    let continuation = token(&chat["continuations"][0]["reloadContinuationData"])?;
    Some(ChatRef {
        continuation,
        replay: chat["isReplay"].as_bool().unwrap_or(false),
    })
}

/// Text of `simpleText` or `runs`; emoji stay text: the character when YouTube gives one,
/// else its `:name:`.
fn run_text(p: &Value) -> String {
    if let Some(s) = p["simpleText"].as_str() {
        return s.to_owned();
    }
    let mut out = String::new();
    for run in p["runs"].as_array().into_iter().flatten() {
        if let Some(t) = run["text"].as_str() {
            out.push_str(t);
        } else if let Some(e) = run.get("emoji") {
            let unicode = e["emojiId"]
                .as_str()
                .filter(|id| !e["isCustomEmoji"].as_bool().unwrap_or(false) && !id.is_ascii());
            let name = e["shortcuts"][0].as_str().map(str::to_owned).or_else(|| {
                let l = e["image"]["accessibility"]["accessibilityData"]["label"].as_str()?;
                Some(format!(":{}:", l.replace(' ', "-")))
            });
            match (unicode, name) {
                (Some(u), _) => out.push_str(u),
                (None, Some(n)) => out.push_str(&n),
                (None, None) => {}
            }
        }
    }
    out
}

fn message(item: &Value, offset_ms: u64) -> Option<ChatMessage> {
    let (r, kind) = [
        ("liveChatTextMessageRenderer", ChatKind::Text),
        ("liveChatPaidMessageRenderer", ChatKind::Paid),
        ("liveChatPaidStickerRenderer", ChatKind::Paid),
        ("liveChatMembershipItemRenderer", ChatKind::Member),
        (
            "liveChatSponsorshipsGiftPurchaseAnnouncementRenderer",
            ChatKind::Member,
        ),
        (
            "liveChatSponsorshipsGiftRedemptionAnnouncementRenderer",
            ChatKind::Member,
        ),
    ]
    .into_iter()
    .find_map(|(k, kind)| Some((item.get(k)?, kind)))?;
    let id = r["id"]
        .as_str()
        .filter(|i| !i.is_empty() && i.len() <= MAX_ID)?;
    let header = &r["header"]["liveChatSponsorshipsHeaderRenderer"];
    let author = run_text(if r["authorName"].is_null() {
        &header["authorName"]
    } else {
        &r["authorName"]
    });
    let parts = [
        &r["headerPrimaryText"],
        &header["primaryText"],
        &r["headerSubtext"],
        &r["message"],
    ];
    let text = parts.map(run_text).join(" ");
    let amount = (kind == ChatKind::Paid)
        .then(|| clean(&run_text(&r["purchaseAmountText"]), MAX_AMOUNT, false))
        .filter(|a| !a.is_empty());
    let text = clean(&text, MAX_TEXT, false);
    if text.is_empty() && amount.is_none() {
        return None;
    }
    Some(ChatMessage {
        id: id.to_owned(),
        offset_ms,
        author: clean(&author, MAX_AUTHOR, false),
        text,
        amount,
        kind,
    })
}

/// One response of `get_live_chat` or `get_live_chat_replay`.
pub fn parse_chat(v: &Value) -> ChatPage {
    let c = &v["continuationContents"]["liveChatContinuation"];
    let mut messages = Vec::new();
    for a in c["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_ACTIONS)
    {
        if let Some(r) = a.get("replayChatItemAction") {
            let offset = r["videoOffsetTimeMsec"]
                .as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .map_or(0, |n| n.max(0) as u64);
            messages.extend(
                r["actions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| message(&b["addChatItemAction"]["item"], offset)),
            );
        } else if let Some(m) = message(&a["addChatItemAction"]["item"], 0) {
            messages.push(m);
        }
    }
    if messages.len() > MAX_PAGE {
        messages.drain(..messages.len() - MAX_PAGE);
    }
    let (mut next, mut seek) = (None, None);
    for c in c["continuations"].as_array().into_iter().flatten() {
        if let Some(d) = ["invalidationContinuationData", "timedContinuationData"]
            .iter()
            .find_map(|k| c.get(*k))
            && let Some(t) = token(d)
        {
            let wait = d["timeoutMs"].as_u64().unwrap_or(MIN_WAIT_MS);
            next.get_or_insert(ChatNext {
                continuation: t,
                wait_ms: wait.clamp(MIN_WAIT_MS, MAX_WAIT_MS),
            });
        } else if let Some(d) = c.get("liveChatReplayContinuationData")
            && let Some(t) = token(d)
        {
            let wait = d["timeUntilLastMessageMsec"]
                .as_u64()
                .unwrap_or(MIN_WAIT_MS);
            next.get_or_insert(ChatNext {
                continuation: t,
                wait_ms: wait.clamp(MIN_WAIT_MS, MAX_WAIT_MS),
            });
        } else if let Some(t) = token(&c["playerSeekContinuationData"]) {
            seek.get_or_insert(t);
        }
    }
    ChatPage {
        messages,
        next,
        seek,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/yt")
            .join(name);
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn live_stream_chat_ref() {
        let r = chat_ref(&fixture("next_chat_live.json")).unwrap();
        assert_eq!(r.continuation, "TOKEN_start");
        assert!(!r.replay);
    }

    #[test]
    fn replay_chat_ref() {
        assert!(chat_ref(&fixture("next_chat_replay.json")).unwrap().replay);
    }

    #[test]
    fn videos_without_chat_have_no_ref() {
        assert_eq!(chat_ref(&fixture("next_watch.json")), None);
        let notice = serde_json::json!({"contents": {"twoColumnWatchNextResults":
            {"conversationBar": {"conversationBarRenderer": {"availabilityMessage": {}}}}}});
        assert_eq!(chat_ref(&notice), None);
    }

    #[test]
    fn live_page_has_text_emoji_paid_and_member_messages() {
        let p = parse_chat(&fixture("chat_live.json"));
        let by = |id: &str| p.messages.iter().find(|m| m.id == id).unwrap();
        assert_eq!(by("t1").author, "@first");
        assert_eq!(by("t1").text, "hello :face-green-smiling: there 😀");
        let paid = by("p1");
        assert_eq!(paid.kind, ChatKind::Paid);
        assert_eq!(paid.amount.as_deref(), Some("$5.00"));
        assert_eq!(paid.text, "Great stream");
        assert_eq!(by("s1").amount.as_deref(), Some("¥500"));
        let new = by("m1");
        assert_eq!(new.kind, ChatKind::Member);
        assert_eq!(new.text, "Welcome to Lofi!");
        assert_eq!(by("m2").text, "Member for 6 months Tier one");
        assert_eq!(by("g1").text, "Sent 5 Lofi gift memberships");
        assert_eq!(by("g1").author, "@giver");
        // The engagement notice and the ticker are not messages.
        assert_eq!(p.messages.len(), 7);
        let n = p.next.unwrap();
        assert_eq!((n.continuation.as_str(), n.wait_ms), ("TOKEN_next", 10_000));
        assert_eq!(p.seek, None);
    }

    #[test]
    fn replay_messages_carry_video_time_and_a_seek_token() {
        let p = parse_chat(&fixture("chat_replay.json"));
        let offsets: Vec<_> = p.messages.iter().map(|m| m.offset_ms).collect();
        assert_eq!(offsets, [44_547, 47_137]);
        assert_eq!(p.next.as_ref().unwrap().continuation, "TOKEN_replay_next");
        assert_eq!(p.seek.as_deref(), Some("TOKEN_seek"));
    }

    #[test]
    fn wait_is_bounded_and_empty_responses_parse() {
        let v = serde_json::json!({"continuationContents": {"liveChatContinuation": {
            "continuations": [{"timedContinuationData": {"timeoutMs": 1, "continuation": "a"}}]}}});
        assert_eq!(parse_chat(&v).next.unwrap().wait_ms, MIN_WAIT_MS);
        assert_eq!(parse_chat(&serde_json::json!({})), ChatPage::default());
    }

    #[test]
    fn counts_and_lengths_are_capped_and_text_is_cleaned() {
        let long = "x".repeat(5000);
        let one = |i: usize| {
            serde_json::json!({"addChatItemAction": {"item": {"liveChatTextMessageRenderer": {
                "id": format!("id{i}"), "authorName": {"simpleText": "a\u{202E}b"},
                "message": {"runs": [{"text": long}]}}}}})
        };
        let actions: Vec<_> = (0..1000).map(one).collect();
        let v = serde_json::json!({"continuationContents": {"liveChatContinuation": {"actions": actions}}});
        let p = parse_chat(&v);
        assert_eq!(p.messages.len(), MAX_PAGE);
        assert_eq!(p.messages[0].text.chars().count(), MAX_TEXT);
        assert_eq!(p.messages[0].author, "ab");
        assert_eq!(
            p.messages.last().unwrap().id,
            format!("id{}", MAX_ACTIONS - 1)
        );
    }
}
