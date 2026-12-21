//! The images of one device message while they arrive in parts. One connection holds at most one.

use data_encoding::BASE64;

use crate::protocol::{
    IMAGE_CHUNK_BYTES, MAX_IMAGE_BYTES, MAX_IMAGES, MAX_MESSAGE_BYTES, MAX_MESSAGE_ID_BYTES, Reason,
};

/// A refusal to tell the device, under the message it concerns.
pub(crate) type Refusal = (String, Reason);

pub(crate) struct Upload {
    message_id: String,
    images: Vec<Vec<u8>>,
    totals: Vec<usize>,
    /// The first failure was told; the rest of this message is dropped silently.
    failed: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_MESSAGE_ID_BYTES
}

impl Upload {
    fn new(message_id: &str) -> Upload {
        Upload {
            message_id: message_id.to_string(),
            images: Vec::new(),
            totals: Vec::new(),
            failed: false,
        }
    }

    fn check_part(&mut self, image: u8, offset: u32, total: u32, data: &str) -> Result<(), Reason> {
        let image = usize::from(image);
        if image >= MAX_IMAGES {
            return Err(Reason::TooLarge);
        }
        let (offset, total) = (offset as usize, total as usize);
        if total == 0 {
            return Err(Reason::Malformed);
        }
        if total > MAX_IMAGE_BYTES {
            return Err(Reason::TooLarge);
        }
        let open = self.images.len();
        if image + 1 == open {
            if self.totals[image] != total {
                return Err(Reason::Malformed);
            }
        } else if image == open {
            if open > 0 && self.images[open - 1].len() != self.totals[open - 1] {
                return Err(Reason::Malformed);
            }
        } else {
            return Err(Reason::Malformed);
        }
        let have = if image < open {
            self.images[image].len()
        } else {
            0
        };
        if offset != have {
            return Err(Reason::Malformed);
        }
        if data.len() > IMAGE_CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(Reason::TooLarge);
        }
        let chunk = BASE64
            .decode(data.as_bytes())
            .map_err(|_| Reason::Malformed)?;
        if chunk.is_empty() {
            return Err(Reason::Malformed);
        }
        if chunk.len() > IMAGE_CHUNK_BYTES || have + chunk.len() > total {
            return Err(Reason::TooLarge);
        }
        if image == open {
            self.images.push(Vec::new());
            self.totals.push(total);
        }
        self.images[image].extend_from_slice(&chunk);
        Ok(())
    }
}

/// Applies one `ImagePart`. `Err` is the first failure of that message, to be told once.
pub(crate) fn part(
    slot: &mut Option<Upload>,
    message_id: &str,
    image: u8,
    offset: u32,
    total: u32,
    data: &str,
) -> Result<(), Refusal> {
    if !valid_id(message_id) {
        return Err((message_id.to_string(), Reason::Malformed));
    }
    if slot.as_ref().is_none_or(|u| u.message_id != message_id) {
        *slot = Some(Upload::new(message_id));
    }
    let upload = slot.as_mut().expect("just set");
    if upload.failed {
        return Ok(());
    }
    upload.check_part(image, offset, total, data).map_err(|r| {
        upload.failed = true;
        (message_id.to_string(), r)
    })
}

/// What an `ImagePrompt` came to.
pub(crate) enum Prompt {
    /// The complete images, in order.
    Ready(Vec<Vec<u8>>),
    Refused(Refusal),
    /// Its upload already failed and was told.
    Dropped,
}

/// Applies one `ImagePrompt`, taking the upload out of the slot.
pub(crate) fn prompt(
    slot: &mut Option<Upload>,
    message_id: &str,
    text: &str,
    images: u8,
) -> Prompt {
    let refuse = |reason| Prompt::Refused((message_id.to_string(), reason));
    if !valid_id(message_id) {
        return refuse(Reason::Malformed);
    }
    if slot
        .as_ref()
        .is_some_and(|u| u.message_id == message_id && u.failed)
    {
        *slot = None;
        return Prompt::Dropped;
    }
    if text.len() > MAX_MESSAGE_BYTES {
        return refuse(Reason::TooLarge);
    }
    let count = usize::from(images);
    if count == 0 || count > MAX_IMAGES {
        return refuse(Reason::Malformed);
    }
    let complete = slot.as_ref().is_some_and(|u| {
        u.message_id == message_id
            && u.images.len() == count
            && u.images.iter().zip(&u.totals).all(|(i, t)| i.len() == *t)
    });
    if !complete {
        return refuse(Reason::Malformed);
    }
    Prompt::Ready(slot.take().expect("checked").images)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(bytes: &[u8]) -> String {
        BASE64.encode(bytes)
    }

    #[test]
    fn parts_assemble_in_order() {
        let mut slot = None;
        part(&mut slot, "m", 0, 0, 4, &b64(&[1, 2])).unwrap();
        part(&mut slot, "m", 0, 2, 4, &b64(&[3, 4])).unwrap();
        part(&mut slot, "m", 1, 0, 1, &b64(&[9])).unwrap();
        let Prompt::Ready(images) = prompt(&mut slot, "m", "", 2) else {
            panic!("ready");
        };
        assert_eq!(images, [vec![1, 2, 3, 4], vec![9]]);
        assert!(slot.is_none());
    }

    #[test]
    fn a_violation_is_told_once_and_the_rest_dropped() {
        let mut slot = None;
        assert_eq!(
            part(&mut slot, "m", 0, 5, 4, &b64(&[1])).unwrap_err().1,
            Reason::Malformed
        );
        part(&mut slot, "m", 0, 0, 4, &b64(&[1])).unwrap();
        assert!(matches!(prompt(&mut slot, "m", "", 1), Prompt::Dropped));
    }

    #[test]
    fn size_rules_are_too_large() {
        let mut slot = None;
        let over = u32::try_from(MAX_IMAGE_BYTES + 1).unwrap();
        assert_eq!(
            part(&mut slot, "m", 0, 0, over, &b64(&[1])).unwrap_err().1,
            Reason::TooLarge
        );
        let mut slot = None;
        let chunk = vec![0u8; IMAGE_CHUNK_BYTES + 1];
        assert_eq!(
            part(&mut slot, "m", 0, 0, 100_000, &b64(&chunk))
                .unwrap_err()
                .1,
            Reason::TooLarge
        );
        let mut slot = None;
        assert_eq!(
            part(&mut slot, "m", 0, 0, 1, &b64(&[1, 2])).unwrap_err().1,
            Reason::TooLarge
        );
    }

    #[test]
    fn skipped_images_bad_base64_and_incomplete_prompts_are_malformed() {
        let mut slot = None;
        assert_eq!(
            part(&mut slot, "m", 1, 0, 1, &b64(&[1])).unwrap_err().1,
            Reason::Malformed
        );
        let mut slot = None;
        assert_eq!(
            part(&mut slot, "m", 0, 0, 1, "!!").unwrap_err().1,
            Reason::Malformed
        );
        let mut slot = None;
        part(&mut slot, "m", 0, 0, 2, &b64(&[1])).unwrap();
        assert!(matches!(
            prompt(&mut slot, "m", "", 1),
            Prompt::Refused((_, Reason::Malformed))
        ));
        assert!(matches!(
            prompt(&mut None, "m", "", 1),
            Prompt::Refused((_, Reason::Malformed))
        ));
    }

    #[test]
    fn more_than_the_most_images_is_refused() {
        let mut slot = None;
        for n in 0..MAX_IMAGES {
            part(&mut slot, "m", u8::try_from(n).unwrap(), 0, 1, &b64(&[1])).unwrap();
        }
        assert_eq!(
            part(
                &mut slot,
                "m",
                u8::try_from(MAX_IMAGES).unwrap(),
                0,
                1,
                &b64(&[1])
            )
            .unwrap_err()
            .1,
            Reason::TooLarge
        );
    }

    #[test]
    fn a_new_message_id_replaces_an_open_upload() {
        let mut slot = None;
        part(&mut slot, "a", 0, 0, 2, &b64(&[1])).unwrap();
        part(&mut slot, "b", 0, 0, 1, &b64(&[7])).unwrap();
        assert!(matches!(
            prompt(&mut slot, "a", "", 1),
            Prompt::Refused((_, Reason::Malformed))
        ));
        let mut slot = None;
        part(&mut slot, "a", 0, 0, 2, &b64(&[1])).unwrap();
        part(&mut slot, "b", 0, 0, 1, &b64(&[7])).unwrap();
        assert!(matches!(prompt(&mut slot, "b", "", 1), Prompt::Ready(_)));
    }
}
