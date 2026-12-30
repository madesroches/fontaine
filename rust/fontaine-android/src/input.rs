//! The decisions behind a tap or a frame's key events, kept apart from the activity so host tests
//! cover them. The reducer changes the app, the field and the chrome itself and returns the work
//! that needs the platform, the keyboard, the clipboard, the camera and the controller, as
//! `Effect`s for the activity to carry out.

use fontaine_remote::hyperlink::web_url;
use fontaine_remote::{BindingId, SessionKey};

use crate::app::{Action, App, Screen};
use crate::back::BackAction;
use crate::chrome::Chrome;
use crate::composer_images::{Added, ComposerImages, ImageOutcome, Thumb};
use crate::field::Field;
use crate::ime::ImeSync;
use crate::keys::{self, Key};
use crate::layout::Rect;
use fontaine_remote::MAX_IMAGES;

/// What the person did this frame.
#[derive(Debug, PartialEq)]
pub enum Tap {
    /// Put the cursor at this byte offset of the field and open the keyboard.
    MoveCursor(usize),
    /// Select from the first offset to the second, which is the moving end.
    SelectRange(usize, usize),
    Cut,
    Copy,
    /// Put this text, the selected transcript blocks, on the system clipboard.
    CopyBlocks(String),
    /// Open this link in the system browser.
    OpenLink(String),
    SelectAll,
    SubmitField,
    /// Open the image picker.
    PickImages,
    /// Take this image off the message.
    RemoveImage(u64),
    PasteField,
    GrantCamera,
    /// Open the scan view from home.
    OpenScan,
    ConfirmPairing,
    DeclinePairing,
    /// Open this live session.
    OpenSession(SessionKey),
    /// Delete this binding.
    ForgetBinding(BindingId),
    Interrupt,
    /// Show this agent's transcript; `None` is the main conversation.
    ViewAgent(Option<String>),
    /// Stop the agent on screen.
    StopAgent,
    /// Put this line in the prompt field and open the composer.
    InsertCommand(String),
    /// Ask the host for this permission mode, by its settings name.
    SetMode(String),
    /// The status pill was touched: open the drawer, or close it.
    ToggleDrawer,
    /// The drawer's Wrap lines button: switch the transcript between wrapped and sideways-scrolling
    /// lines.
    ToggleWrap,
    /// The drawer's handle or the dimmed transcript was touched.
    CloseChrome,
    /// The message button: open the composer.
    Compose,
    Approval(String),
    Question(usize),
    Back,
}

/// What the activity must do for the reducer: work that needs the platform.
#[derive(Debug, PartialEq)]
pub enum Effect {
    ShowKeyboard,
    HideKeyboard,
    /// Read the clipboard and hand its text to `Input::paste`.
    ReadClipboard,
    /// Put `text` on the clipboard, then call `Input::copied(then)` on success or
    /// `Input::copy_failed()` on failure.
    WriteClipboard {
        text: String,
        then: AfterCopy,
    },
    /// Ask for the camera permission.
    RequestCamera,
    /// Open the platform's image picker for at most `max` images.
    PickImages {
        max: usize,
    },
    /// Open this validated http(s) URL in the system browser.
    OpenUrl(String),
    ClearBlockSelection,
    ToggleWrap,
    RefreshBindings,
    Perform(Action),
}

/// What a successful clipboard write goes on to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterCopy {
    Nothing,
    /// Remove the field's selection.
    Cut,
    ClearBlockSelection,
}

/// The state the decisions read and change, borrowed from the activity for one call.
pub struct Input<'a> {
    pub app: &'a mut App,
    pub field: &'a mut Field,
    pub ime: &'a mut ImeSync,
    pub chrome: &'a mut Chrome,
    pub images: &'a mut ComposerImages,
}

/// The chrome a tap leaves, before the screen checks `Input::tap` adds (a submit off the
/// session and scan screens changes nothing).
pub fn chrome_after(chrome: Chrome, tap: &Tap) -> Chrome {
    match tap {
        Tap::ToggleDrawer => chrome.pill_tap(),
        Tap::CloseChrome | Tap::ViewAgent(_) => chrome.dismiss_drawer(),
        Tap::InsertCommand(_) | Tap::Compose => chrome.compose(),
        Tap::SubmitField => chrome.sent(),
        Tap::Back => chrome.left_session(),
        _ => chrome,
    }
}

/// Whether a touch at `point` may start a pinch: on the session screen, with the drawer closed
/// and inside the transcript as drawn last frame (edges included).
pub fn pinch_may_start(
    screen: &Screen,
    chrome: Chrome,
    transcript: Option<Rect>,
    point: (f32, f32),
) -> bool {
    *screen == Screen::Session
        && chrome != Chrome::Drawer
        && transcript.is_some_and(|r| {
            point.0 >= r.x && point.0 <= r.right() && point.1 >= r.y && point.1 <= r.bottom()
        })
}

fn perform(effects: &mut Vec<Effect>, action: Option<Action>) {
    effects.extend(action.map(Effect::Perform));
}

fn write(text: String, then: AfterCopy) -> Vec<Effect> {
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Effect::WriteClipboard { text, then }]
    }
}

impl Input<'_> {
    /// Images never move to another session, however that one came on screen (a pairing puts
    /// its session up without a tap): ones attached elsewhere are dropped, or when on their way
    /// dropped as the host answers.
    fn drop_foreign_images(&mut self) {
        let (Some(owner), Some(selected)) = (self.images.owner(), self.app.selected()) else {
            return;
        };
        if owner == selected {
            return;
        }
        if self.images.is_sending() {
            self.images.set_abandoned(true);
        } else {
            self.images.clear();
        }
    }

    pub fn tap(&mut self, tap: Tap) -> Vec<Effect> {
        self.drop_foreign_images();
        let mut effects = Vec::new();
        match tap {
            Tap::MoveCursor(idx) => {
                self.field.move_to(idx);
                effects.push(Effect::ShowKeyboard);
            }
            Tap::SelectRange(anchor, cursor) => self.field.select(anchor, cursor),
            Tap::SelectAll => self.field.select_all(),
            Tap::Copy => return write(self.field.selected().to_string(), AfterCopy::Nothing),
            Tap::CopyBlocks(text) => return write(text, AfterCopy::ClearBlockSelection),
            Tap::OpenLink(url) => match web_url(&url) {
                Some(url) => effects.push(Effect::OpenUrl(url)),
                None => self.open_failed(),
            },
            Tap::Cut => return write(self.field.selected().to_string(), AfterCopy::Cut),
            Tap::PasteField => {
                if matches!(self.app.screen(), Screen::Session | Screen::Scan) {
                    effects.push(Effect::ReadClipboard);
                }
            }
            Tap::SubmitField => {
                let text = self.field.as_str().to_string();
                let action = match self.app.screen() {
                    Screen::Session => {
                        let action = self.app.send_prompt(&text, self.images);
                        // A refusal keeps the draft, text and images alike; its notice says why.
                        if action.is_none() && (!text.trim().is_empty() || !self.images.is_empty())
                        {
                            return effects;
                        }
                        action
                    }
                    Screen::Scan => {
                        self.app.submit_link(&text);
                        None
                    }
                    _ => return effects,
                };
                if self.images.is_sending() && self.images.owner().is_none() {
                    self.images.set_owner(self.app.selected());
                }
                self.field.clear();
                self.ime.note_wholesale();
                effects.push(Effect::HideKeyboard);
                *self.chrome = chrome_after(*self.chrome, &Tap::SubmitField);
                perform(&mut effects, action);
            }
            Tap::PickImages => {
                if self.app.images_allowed() && !self.images.is_sending() && !self.images.is_full()
                {
                    effects.push(Effect::PickImages {
                        max: MAX_IMAGES - self.images.len(),
                    });
                }
            }
            Tap::RemoveImage(id) => {
                self.images.remove(id);
            }
            Tap::GrantCamera => effects.push(Effect::RequestCamera),
            Tap::ConfirmPairing => perform(&mut effects, self.app.confirm_pairing()),
            Tap::OpenScan => self.app.open_scan(),
            Tap::DeclinePairing => self.app.decline_pairing(),
            Tap::OpenSession(key) => {
                // Images belong to the session they were attached in; ones on their way settle later.
                if self.images.owner() == Some(key) {
                    self.images.set_abandoned(false);
                    if !self.images.is_sending()
                        && let Some(text) = self.images.take_parked_text()
                        && self.field.is_empty()
                    {
                        self.field.replace_all(&text);
                        self.ime.note_wholesale();
                    }
                } else if self.images.is_sending() {
                    self.images.set_abandoned(true);
                } else {
                    self.images.clear();
                }
                self.app.open_session(key);
            }
            Tap::ForgetBinding(id) => effects.push(Effect::Perform(self.app.forget(id))),
            Tap::Interrupt => perform(&mut effects, self.app.interrupt()),
            Tap::ViewAgent(agent) => {
                self.app.view_agent(agent.as_deref());
                *self.chrome = chrome_after(*self.chrome, &Tap::ViewAgent(agent));
            }
            Tap::StopAgent => perform(&mut effects, self.app.stop_agent()),
            Tap::InsertCommand(line) => {
                self.field.replace_all(&line);
                self.ime.note_wholesale();
                *self.chrome = chrome_after(*self.chrome, &Tap::InsertCommand(line));
                effects.push(Effect::ShowKeyboard);
            }
            Tap::SetMode(name) => perform(&mut effects, self.app.set_mode(&name)),
            Tap::ToggleDrawer => {
                let was = *self.chrome;
                *self.chrome = chrome_after(was, &Tap::ToggleDrawer);
                // The draft stays in the field; only the keyboard goes.
                if was == Chrome::Composing {
                    effects.push(Effect::HideKeyboard);
                }
            }
            Tap::ToggleWrap => effects.push(Effect::ToggleWrap),
            Tap::CloseChrome => *self.chrome = chrome_after(*self.chrome, &Tap::CloseChrome),
            Tap::Compose => {
                *self.chrome = chrome_after(*self.chrome, &Tap::Compose);
                effects.push(Effect::ShowKeyboard);
            }
            Tap::Approval(choice) => perform(&mut effects, self.app.answer_approval(&choice, None)),
            Tap::Question(option) => perform(&mut effects, self.app.answer_question(option)),
            Tap::Back => {
                *self.chrome = chrome_after(*self.chrome, &Tap::Back);
                if *self.app.screen() == Screen::Session {
                    if self.images.is_sending() {
                        self.images.set_abandoned(true);
                    } else {
                        self.images.clear();
                    }
                }
                let action = self.app.back_home();
                effects.push(Effect::RefreshBindings);
                perform(&mut effects, action);
            }
        }
        effects
    }

    /// Attaches a picked image. The first one ties the images to the open session, so they
    /// survive a pause that leaves the session and are dropped when another one is opened.
    pub fn attach_image(&mut self, jpeg: Vec<u8>, thumb: Thumb) -> Added {
        let (added, _) = self.images.add(jpeg, thumb);
        if added == Added::Yes && self.images.owner().is_none() {
            self.images.set_owner(self.app.selected());
        }
        added
    }

    /// What became of the image message sent in `session`: delivered images are spent; kept ones
    /// unlock, and their text goes back to an empty field when that session is on screen, or
    /// waits for the person's return to it.
    pub fn settle_images(&mut self, session: SessionKey, outcome: ImageOutcome) {
        if self.images.owner() != Some(session) {
            return;
        }
        match outcome {
            ImageOutcome::Delivered => self.images.clear(),
            ImageOutcome::Kept => {
                let text = self.images.take_unsent_text();
                let elsewhere = self.app.selected().is_some_and(|s| s != session);
                if self.images.is_abandoned() || elsewhere {
                    self.images.clear();
                    return;
                }
                let Some(text) = text else { return };
                if *self.app.screen() == Screen::Session && self.app.selected() == Some(session) {
                    if self.field.is_empty() {
                        self.field.replace_all(&text);
                        self.ime.note_wholesale();
                    }
                } else {
                    self.images.park_text(text);
                }
            }
        }
    }

    /// The clipboard's text, for the screen that has a field to take it.
    pub fn paste(&mut self, text: &str) {
        match self.app.screen() {
            Screen::Session => self.field.insert(text),
            Screen::Scan => self.field.replace_all(text.trim()),
            _ => return,
        }
        self.ime.note_wholesale();
    }

    /// The clipboard write of `then` succeeded.
    pub fn copied(&mut self, then: AfterCopy) -> Vec<Effect> {
        match then {
            AfterCopy::Nothing => Vec::new(),
            AfterCopy::Cut => {
                self.field.cut();
                self.ime.note_wholesale();
                Vec::new()
            }
            AfterCopy::ClearBlockSelection => vec![Effect::ClearBlockSelection],
        }
    }

    pub fn copy_failed(&mut self) {
        self.app
            .set_notice("cannot copy to the clipboard".to_string());
    }

    /// A link could not be opened, or its address is not a web URL.
    pub fn open_failed(&mut self) {
        self.app.set_notice("cannot open the link".to_string());
    }

    /// After the frame's events: the Back a key-down routed (`None` when none came), the keys
    /// pressed, and whether the IME asked to submit, in that order.
    pub fn after_events(
        &mut self,
        back: Option<BackAction>,
        keys: &[Key],
        ime_submit: bool,
    ) -> Vec<Effect> {
        self.drop_foreign_images();
        let mut effects = Vec::new();
        match back {
            Some(BackAction::CloseChrome) => {
                let was = *self.chrome;
                *self.chrome = was.back();
                if was == Chrome::Composing {
                    effects.push(Effect::HideKeyboard);
                }
            }
            Some(BackAction::Home) => effects.extend(self.tap(Tap::Back)),
            Some(BackAction::System) | None => {}
        }
        let mut submitted = ime_submit;
        for &key in keys {
            if keys::apply(self.field, key) {
                submitted = true;
            }
        }
        let has_images = *self.app.screen() == Screen::Session && !self.images.is_empty();
        if submitted && (!self.field.is_empty() || has_images) {
            effects.extend(self.tap(Tap::SubmitField));
        }
        effects
    }
}

#[cfg(test)]
mod tests;
