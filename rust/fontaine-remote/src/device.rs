//! The rules every device client follows when talking to a host: how a typed line is routed, how
//! messages are numbered, which approval choices may be sent and what the host's mode names are
//! called on a device.

use crate::paired::fresh_key;
use data_encoding::BASE64;

use crate::protocol::{ClientMsg, IMAGE_CHUNK_BYTES, WireAnswer};

pub const ALLOW_ONCE: &str = "allow once";
pub const ALLOW_SESSION: &str = "allow session";
/// The choice the host refuses from a device, so a device never offers or sends it.
pub const ALWAYS_ALLOW: &str = "always allow";
pub const DENY: &str = "deny";

/// What a device says when a `!` line cannot go to a host that does not classify lines.
pub const OLD_HOST_SHELL: &str = "this host is too old to run shell lines from a device";

/// How a device names each mode the host can list; a name not here shows as itself, so a host that
/// adds a mode still works.
pub const MODE_LABELS: &[(&str, &str)] = &[
    ("manual", "manual"),
    ("acceptEdits", "⏵⏵ accept edits"),
    ("auto", "⏵⏵ auto"),
    ("afk", "⏵⏵⏵ AFK"),
];

/// The label for a mode's settings name.
pub fn mode_label(name: &str) -> &str {
    MODE_LABELS
        .iter()
        .find(|(known, _)| *known == name)
        .map_or(name, |(_, label)| label)
}

/// Message ids of one device session: `<prefix>-<hex8>-<n>`, the tag fresh per session so two
/// sessions of one device never collide.
pub struct MessageIds {
    prefix: String,
    tag: String,
    next: u64,
}

impl MessageIds {
    pub fn new(prefix: &str) -> MessageIds {
        let key = fresh_key();
        MessageIds {
            prefix: prefix.to_string(),
            tag: key[..4].iter().map(|b| format!("{b:02x}")).collect(),
            next: 0,
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> String {
        self.next += 1;
        format!("{}-{}-{}", self.prefix, self.tag, self.next)
    }
}

/// The message for a trimmed, non-empty line, or `None` for a `!` line to a host without `lines`:
/// it would reach that host as plain text for the model, so the caller shows `OLD_HOST_SHELL`.
/// A host with `lines` classifies everything itself.
pub fn route_line(text: &str, lines: bool, message_id: String) -> Option<ClientMsg> {
    let text = text.to_string();
    if lines {
        return Some(ClientMsg::Line { message_id, text });
    }
    if text.starts_with('!') {
        return None;
    }
    Some(if text.starts_with('/') {
        ClientMsg::Slash {
            message_id,
            line: text,
        }
    } else {
        ClientMsg::Prompt { message_id, text }
    })
}

/// The frames that send `text` with `images`: every part in order, then the prompt.
pub fn image_prompt(message_id: String, text: &str, images: &[Vec<u8>]) -> Vec<ClientMsg> {
    let mut frames = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let total = u32::try_from(image.len()).expect("an image is far below 4 GiB");
        for (n, chunk) in image.chunks(IMAGE_CHUNK_BYTES).enumerate() {
            frames.push(ClientMsg::ImagePart {
                message_id: message_id.clone(),
                image: u8::try_from(index).expect("a message has a handful of images"),
                offset: u32::try_from(n * IMAGE_CHUNK_BYTES).expect("bounded by total"),
                total,
                data: BASE64.encode(chunk),
            });
        }
    }
    frames.push(ClientMsg::ImagePrompt {
        message_id,
        text: text.to_string(),
        images: u8::try_from(images.len()).expect("a message has a handful of images"),
    });
    frames
}

/// The answer to send for `choice`, or `None` for "always allow" (in any case) or a choice the
/// dialog did not `offer`. Blank feedback is dropped.
pub fn approval_answer(
    id: u64,
    choice: &str,
    feedback: Option<String>,
    offered: &[String],
) -> Option<ClientMsg> {
    if choice.eq_ignore_ascii_case(ALWAYS_ALLOW) || !offered.iter().any(|c| c == choice) {
        return None;
    }
    Some(ClientMsg::ApprovalAnswer {
        id,
        answer: WireAnswer {
            choice: choice.to_string(),
            feedback: feedback.filter(|f| !f.trim().is_empty()),
        },
    })
}

/// The labels a device may offer: everything the host offered but "always allow".
pub fn device_choices(choices: &[String]) -> impl Iterator<Item = &str> {
    choices
        .iter()
        .map(String::as_str)
        .filter(|c| !c.eq_ignore_ascii_case(ALWAYS_ALLOW))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(text: &str, lines: bool) -> Option<ClientMsg> {
        route_line(text, lines, "id".into())
    }

    #[test]
    fn a_shell_line_to_a_host_without_lines_is_refused() {
        assert_eq!(route("!ls", false), None);
    }

    #[test]
    fn a_host_with_lines_gets_every_line_as_typed() {
        for text in ["!ls", "/cost", "hello"] {
            assert_eq!(
                route(text, true),
                Some(ClientMsg::Line {
                    message_id: "id".into(),
                    text: text.into()
                })
            );
        }
    }

    #[test]
    fn a_host_without_lines_gets_a_slash_or_a_prompt() {
        assert!(matches!(route("/x", false), Some(ClientMsg::Slash { line, .. }) if line == "/x"));
        assert!(matches!(route("hi", false), Some(ClientMsg::Prompt { text, .. }) if text == "hi"));
    }

    fn offered() -> Vec<String> {
        [ALLOW_ONCE, ALLOW_SESSION, ALWAYS_ALLOW, DENY]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn always_allow_is_never_answered_in_any_case() {
        for choice in ["always allow", "Always Allow", "ALWAYS ALLOW"] {
            assert_eq!(approval_answer(1, choice, None, &offered()), None);
        }
    }

    #[test]
    fn a_choice_the_dialog_did_not_offer_is_refused() {
        let offered = [ALLOW_ONCE, DENY].map(String::from);
        assert_eq!(approval_answer(1, ALLOW_SESSION, None, &offered), None);
        assert!(approval_answer(1, ALLOW_ONCE, None, &offered).is_some());
    }

    #[test]
    fn blank_feedback_is_dropped_and_a_reason_kept() {
        let answer = |feedback: Option<&str>| {
            let Some(ClientMsg::ApprovalAnswer { id, answer }) =
                approval_answer(7, DENY, feedback.map(String::from), &[DENY.to_string()])
            else {
                panic!("an answer");
            };
            assert_eq!(id, 7);
            answer.feedback
        };
        assert_eq!(answer(Some("  ")), None);
        assert_eq!(answer(None), None);
        assert_eq!(answer(Some("too risky")).as_deref(), Some("too risky"));
    }

    #[test]
    fn the_device_choices_leave_out_always_allow() {
        let offered = offered();
        assert_eq!(
            device_choices(&offered).collect::<Vec<_>>(),
            [ALLOW_ONCE, ALLOW_SESSION, DENY]
        );
    }

    #[test]
    fn an_image_prompt_is_parts_in_order_then_the_prompt() {
        use crate::protocol::{CLIENT_FRAME_CAP, encode_frame};
        let big: Vec<u8> = (0..70 * 1024).map(|i| (i % 251) as u8).collect();
        let frames = image_prompt("m".into(), "look", &[big.clone(), vec![1, 2, 3]]);
        assert_eq!(frames.len(), 3 + 1 + 1);
        let mut rebuilt = Vec::new();
        for (n, frame) in frames[..3].iter().enumerate() {
            let ClientMsg::ImagePart {
                image,
                offset,
                total,
                data,
                ..
            } = frame
            else {
                panic!("a part");
            };
            assert_eq!((*image, *total), (0, big.len() as u32));
            assert_eq!(*offset as usize, n * IMAGE_CHUNK_BYTES);
            assert_eq!(*offset as usize, rebuilt.len());
            rebuilt.extend(BASE64.decode(data.as_bytes()).unwrap());
        }
        assert_eq!(rebuilt, big);
        assert!(matches!(
            &frames[3],
            ClientMsg::ImagePart {
                image: 1,
                offset: 0,
                total: 3,
                ..
            }
        ));
        assert_eq!(
            frames[4],
            ClientMsg::ImagePrompt {
                message_id: "m".into(),
                text: "look".into(),
                images: 2
            }
        );
        for frame in &frames {
            assert!(encode_frame(frame).len() <= CLIENT_FRAME_CAP);
        }
    }

    #[test]
    fn message_ids_differ_and_carry_their_prefix() {
        let mut ids = MessageIds::new("a");
        let (first, second) = (ids.next(), ids.next());
        assert_ne!(first, second);
        assert!(first.starts_with("a-") && first.ends_with("-1"), "{first}");
        assert!(second.ends_with("-2"), "{second}");
        assert_ne!(MessageIds::new("a").next(), first);
    }

    #[test]
    fn an_unknown_mode_shows_as_itself() {
        assert_eq!(mode_label("hologram"), "hologram");
        assert_eq!(mode_label("afk"), "⏵⏵⏵ AFK");
    }
}
