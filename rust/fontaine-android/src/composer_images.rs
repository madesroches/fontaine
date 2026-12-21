//! The images attached to the message being written: what the picker returned, kept until the host
//! says it has the message. Portable and host-tested; the platform only decodes and uploads.

use fontaine_remote::{MAX_IMAGES, SessionKey};

/// A small RGBA preview of an image, for the chip in the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// One picked image: the JPEG that is sent and the preview that is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    pub id: u64,
    pub label: String,
    pub jpeg: Vec<u8>,
    pub thumb: Thumb,
}

/// What `ComposerImages::add` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    Yes,
    /// `MAX_IMAGES` are attached already.
    Full,
    /// The attached images are on their way to the host.
    Locked,
}

/// What became of the images of a sent message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageOutcome {
    /// The host accepted the message: the images are spent.
    Delivered,
    /// The host refused it, or the link ended without a reply: the images stay to be sent again.
    Kept,
}

#[derive(Debug, Default)]
pub struct ComposerImages {
    items: Vec<Picked>,
    next_id: u64,
    /// The text of the message whose images are on their way; while set, nothing changes.
    sending: Option<String>,
    /// The session the message was sent in; the images never move to another one.
    owner: Option<SessionKey>,
    /// The person left `owner` while the images were on their way: they are dropped when the
    /// host answers.
    abandoned: bool,
    /// The text of a message that came back while its session was off screen, for when the
    /// person returns to it.
    parked: Option<String>,
}

impl ComposerImages {
    pub fn items(&self) -> &[Picked] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.items.len() >= MAX_IMAGES
    }

    pub fn is_sending(&self) -> bool {
        self.sending.is_some()
    }

    /// How many more images the picker may return.
    pub fn room(&self) -> usize {
        MAX_IMAGES.saturating_sub(self.items.len())
    }

    /// Attaches an image; `None` when it is refused, with the reason in `Added`.
    pub fn add(&mut self, label: String, jpeg: Vec<u8>, thumb: Thumb) -> (Added, Option<u64>) {
        if self.is_sending() {
            return (Added::Locked, None);
        }
        if self.is_full() {
            return (Added::Full, None);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Picked {
            id,
            label,
            jpeg,
            thumb,
        });
        (Added::Yes, Some(id))
    }

    /// Removes the image `id`; refused while the images are on their way.
    pub fn remove(&mut self, id: u64) -> bool {
        if self.is_sending() {
            return false;
        }
        let before = self.items.len();
        self.items.retain(|image| image.id != id);
        self.items.len() != before
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.sending = None;
        self.owner = None;
        self.abandoned = false;
        self.parked = None;
    }

    pub fn owner(&self) -> Option<SessionKey> {
        self.owner
    }

    pub fn set_owner(&mut self, session: Option<SessionKey>) {
        self.owner = session;
    }

    /// Whether the person has left the owning session while the images are on their way.
    pub fn set_abandoned(&mut self, abandoned: bool) {
        self.abandoned = abandoned;
    }

    pub fn is_abandoned(&self) -> bool {
        self.abandoned
    }

    pub fn park_text(&mut self, text: String) {
        self.parked = Some(text);
    }

    pub fn take_parked_text(&mut self) -> Option<String> {
        self.parked.take()
    }

    /// The images leave with `text`; they are locked until the host answers.
    pub fn start_sending(&mut self, text: &str) {
        self.sending = Some(text.to_string());
    }

    /// Unlocks the images after a message that did not get through and gives back its text.
    pub fn take_unsent_text(&mut self) -> Option<String> {
        self.sending.take()
    }

    /// The image bytes, in order, for `device::image_prompt`.
    pub fn jpegs(&self) -> Vec<Vec<u8>> {
        self.items.iter().map(|image| image.jpeg.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thumb() -> Thumb {
        Thumb {
            w: 1,
            h: 1,
            rgba: vec![0; 4],
        }
    }

    fn add(images: &mut ComposerImages, label: &str) -> (Added, Option<u64>) {
        images.add(label.into(), vec![1, 2, 3], thumb())
    }

    #[test]
    fn images_are_capped_and_extras_refused() {
        let mut images = ComposerImages::default();
        for n in 0..MAX_IMAGES {
            assert_eq!(add(&mut images, &format!("{n}")).0, Added::Yes);
        }
        assert!(images.is_full());
        assert_eq!(add(&mut images, "extra"), (Added::Full, None));
        assert_eq!(images.room(), 0);
    }

    #[test]
    fn an_image_is_removed_by_id_and_ids_are_not_reused() {
        let mut images = ComposerImages::default();
        let (_, a) = add(&mut images, "a");
        let (_, b) = add(&mut images, "b");
        assert!(images.remove(a.unwrap()));
        assert!(!images.remove(a.unwrap()));
        assert_eq!(images.items().len(), 1);
        assert_eq!(images.items()[0].id, b.unwrap());
        let (_, c) = add(&mut images, "c");
        assert_ne!(c, a);
    }

    #[test]
    fn nothing_changes_while_the_images_are_on_their_way() {
        let mut images = ComposerImages::default();
        let (_, id) = add(&mut images, "a");
        images.start_sending("look");
        assert_eq!(add(&mut images, "b"), (Added::Locked, None));
        assert!(!images.remove(id.unwrap()));
        assert_eq!(images.take_unsent_text().as_deref(), Some("look"));
        assert!(!images.is_sending());
        assert!(images.remove(id.unwrap()));
    }
}
