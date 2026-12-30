use std::time::Instant;

use fontaine_remote::{AttachError, BindingScope, ClientEvent, ClientMsg, ControllerEvent};

use super::*;
use crate::app::fixtures::{binding, event, paired, session_key, ticket, up};
use crate::composer_images::Thumb;
use crate::mirror::LINK_DOWN;
use serde_json::json;

struct Rig {
    app: App,
    field: Field,
    ime: ImeSync,
    chrome: Chrome,
    images: ComposerImages,
}

impl Rig {
    fn new(app: App) -> Rig {
        Rig {
            app,
            field: Field::default(),
            ime: ImeSync::default(),
            chrome: Chrome::Reading,
            images: ComposerImages::default(),
        }
    }

    fn session() -> Rig {
        Rig::new(paired())
    }

    fn scan() -> Rig {
        let mut app = App::new();
        app.open_scan();
        Rig::new(app)
    }

    fn input(&mut self) -> Input<'_> {
        Input {
            app: &mut self.app,
            field: &mut self.field,
            ime: &mut self.ime,
            chrome: &mut self.chrome,
            images: &mut self.images,
        }
    }

    fn tap(&mut self, tap: Tap) -> Vec<Effect> {
        self.input().tap(tap)
    }
}

/// One rig per screen that is not a field screen.
fn off_field_screens() -> Vec<(&'static str, Rig)> {
    let confirm = confirm_then(|_| {});
    let pairing = confirm_then(|app| {
        app.confirm_pairing();
    });
    let error = confirm_then(|app| {
        app.confirm_pairing();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(
            AttachError::HostTooOld,
        )));
    });
    vec![
        ("home", Rig::new(App::new())),
        ("confirm", Rig::new(confirm)),
        ("pairing", Rig::new(pairing)),
        ("error", Rig::new(error)),
    ]
}

fn confirm_then(step: impl FnOnce(&mut App)) -> App {
    let mut app = App::new();
    app.submit_link(&ticket().link());
    step(&mut app);
    app
}

#[test]
fn paste_inserts_at_the_cursor_on_the_session_screen() {
    let mut rig = Rig::session();
    rig.field.replace_all("ac");
    rig.field.move_to(1);
    assert_eq!(rig.tap(Tap::PasteField), [Effect::ReadClipboard]);
    rig.input().paste("b");
    assert_eq!(rig.field.as_str(), "abc");
    assert!(rig.ime.wholesale());
}

#[test]
fn paste_replaces_the_field_with_the_trimmed_text_on_scan() {
    let mut rig = Rig::scan();
    rig.field.replace_all("old");
    assert_eq!(rig.tap(Tap::PasteField), [Effect::ReadClipboard]);
    rig.input().paste("  link \n");
    assert_eq!(rig.field.as_str(), "link");
    assert!(rig.ime.wholesale());
}

#[test]
fn paste_does_nothing_off_the_field_screens() {
    for (name, mut rig) in off_field_screens() {
        rig.field.replace_all("keep");
        assert!(rig.tap(Tap::PasteField).is_empty(), "{name}");
        rig.input().paste("x");
        assert_eq!(rig.field.as_str(), "keep", "{name}");
        assert!(!rig.ime.wholesale(), "{name}");
    }
}

#[test]
fn submit_on_session_sends_clears_and_hides_the_keyboard() {
    let mut rig = Rig::session();
    rig.chrome = Chrome::Composing;
    rig.field.replace_all("hello");
    let effects = rig.tap(Tap::SubmitField);
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0], Effect::HideKeyboard);
    assert!(matches!(
        &effects[1],
        Effect::Perform(Action::Send(ClientMsg::Prompt { text, .. })) if text == "hello"
    ));
    assert!(rig.field.is_empty());
    assert!(rig.ime.wholesale());
    assert_eq!(rig.chrome, Chrome::Reading);
}

#[test]
fn submit_on_scan_with_a_link_asks_for_confirmation() {
    let mut rig = Rig::scan();
    rig.field.replace_all(&ticket().link());
    assert_eq!(rig.tap(Tap::SubmitField), [Effect::HideKeyboard]);
    assert!(matches!(rig.app.screen(), Screen::Confirm { .. }));
    assert!(rig.field.is_empty());
}

#[test]
fn submit_off_the_field_screens_changes_nothing() {
    for (name, mut rig) in off_field_screens() {
        rig.chrome = Chrome::Drawer;
        rig.field.replace_all("keep");
        assert!(rig.tap(Tap::SubmitField).is_empty(), "{name}");
        assert_eq!(rig.field.as_str(), "keep", "{name}");
        assert_eq!(rig.chrome, Chrome::Drawer, "{name}");
        assert!(!rig.ime.wholesale(), "{name}");
    }
}

#[test]
fn copy_cut_and_copy_blocks_write_only_non_empty_text() {
    let mut rig = Rig::session();
    for tap in [Tap::Copy, Tap::Cut, Tap::CopyBlocks(String::new())] {
        assert!(rig.tap(tap).is_empty());
    }
    rig.field.replace_all("hello");
    rig.field.select(1, 4);
    let write = |text: &str, then| {
        vec![Effect::WriteClipboard {
            text: text.to_string(),
            then,
        }]
    };
    assert_eq!(rig.tap(Tap::Copy), write("ell", AfterCopy::Nothing));
    assert_eq!(rig.tap(Tap::Cut), write("ell", AfterCopy::Cut));
    assert_eq!(
        rig.tap(Tap::CopyBlocks("blocks".into())),
        write("blocks", AfterCopy::ClearBlockSelection)
    );
    assert_eq!(
        rig.field.as_str(),
        "hello",
        "nothing is removed before the write"
    );
}

#[test]
fn a_successful_cut_removes_the_selection() {
    let mut rig = Rig::session();
    rig.field.replace_all("hello");
    rig.field.select(1, 4);
    assert!(rig.input().copied(AfterCopy::Cut).is_empty());
    assert_eq!(rig.field.as_str(), "ho");
    assert!(rig.ime.wholesale());
}

#[test]
fn a_successful_copy_clears_only_what_it_was_asked_to() {
    let mut rig = Rig::session();
    assert_eq!(
        rig.input().copied(AfterCopy::ClearBlockSelection),
        [Effect::ClearBlockSelection]
    );
    assert!(rig.input().copied(AfterCopy::Nothing).is_empty());
}

#[test]
fn a_failed_copy_sets_the_notice() {
    let mut rig = Rig::session();
    rig.input().copy_failed();
    assert_eq!(rig.app.view().notice, Some("cannot copy to the clipboard"));
}

#[test]
fn a_web_link_tap_opens_it_in_the_browser() {
    let mut rig = Rig::session();
    assert_eq!(
        rig.tap(Tap::OpenLink("https://example.com/a".into())),
        [Effect::OpenUrl("https://example.com/a".into())]
    );
}

#[test]
fn a_non_web_link_tap_pushes_nothing_and_sets_the_notice() {
    for bad in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "intent://x",
        "fontaine://pair/x",
    ] {
        let mut rig = Rig::session();
        let effects = rig.tap(Tap::OpenLink(bad.into()));
        assert!(effects.is_empty(), "{bad}: {effects:?}");
        assert_eq!(rig.app.view().notice, Some("cannot open the link"), "{bad}");
    }
}

#[test]
fn a_failed_open_sets_the_notice() {
    let mut rig = Rig::session();
    rig.input().open_failed();
    assert_eq!(rig.app.view().notice, Some("cannot open the link"));
}

#[test]
fn the_drawer_toggle_hides_the_keyboard_only_from_the_composer() {
    let mut rig = Rig::session();
    rig.chrome = Chrome::Composing;
    assert_eq!(rig.tap(Tap::ToggleDrawer), [Effect::HideKeyboard]);
    assert_eq!(rig.chrome, Chrome::Drawer);
    assert!(rig.tap(Tap::ToggleDrawer).is_empty());
    assert_eq!(rig.chrome, Chrome::Reading);
    assert!(rig.tap(Tap::ToggleDrawer).is_empty());
    assert_eq!(rig.chrome, Chrome::Drawer);
}

#[test]
fn a_command_fills_the_field_composes_and_shows_the_keyboard() {
    let mut rig = Rig::session();
    assert_eq!(
        rig.tap(Tap::InsertCommand("/cost".into())),
        [Effect::ShowKeyboard]
    );
    assert_eq!(rig.field.as_str(), "/cost");
    assert_eq!(rig.chrome, Chrome::Composing);
    assert!(rig.ime.wholesale());
}

#[test]
fn moving_the_cursor_and_composing_show_the_keyboard() {
    let mut rig = Rig::session();
    rig.field.replace_all("abc");
    assert_eq!(rig.tap(Tap::MoveCursor(1)), [Effect::ShowKeyboard]);
    assert_eq!(rig.field.cursor(), 1);
    assert_eq!(rig.tap(Tap::Compose), [Effect::ShowKeyboard]);
    assert_eq!(rig.chrome, Chrome::Composing);
}

#[test]
fn platform_taps_are_effects() {
    let mut rig = Rig::session();
    assert_eq!(rig.tap(Tap::GrantCamera), [Effect::RequestCamera]);
    assert_eq!(rig.tap(Tap::ToggleWrap), [Effect::ToggleWrap]);
}

#[test]
fn a_tap_that_the_app_answers_with_an_action_performs_it() {
    let mut rig = Rig::session();
    assert_eq!(
        rig.tap(Tap::Interrupt),
        [Effect::Perform(Action::Send(ClientMsg::Interrupt))]
    );
    assert!(rig.tap(Tap::StopAgent).is_empty(), "main has none");
}

#[test]
fn a_back_tap_resets_the_chrome_and_goes_home() {
    let mut rig = Rig::session();
    rig.chrome = Chrome::Drawer;
    assert_eq!(rig.tap(Tap::Back), [Effect::RefreshBindings]);
    assert_eq!(rig.chrome, Chrome::Reading);
    assert_eq!(*rig.app.screen(), Screen::Home);

    let mut rig = Rig::new(confirm_then(|app| {
        app.confirm_pairing();
    }));
    assert_eq!(
        rig.tap(Tap::Back),
        [
            Effect::RefreshBindings,
            Effect::Perform(Action::CancelPairing)
        ]
    );
}

#[test]
fn back_closes_the_chrome_and_hides_the_keyboard_only_from_the_composer() {
    let mut rig = Rig::session();
    rig.chrome = Chrome::Composing;
    let effects = rig
        .input()
        .after_events(Some(BackAction::CloseChrome), &[], false);
    assert_eq!(effects, [Effect::HideKeyboard]);
    assert_eq!(rig.chrome, Chrome::Reading);

    rig.chrome = Chrome::Drawer;
    let effects = rig
        .input()
        .after_events(Some(BackAction::CloseChrome), &[], false);
    assert!(effects.is_empty());
    assert_eq!(rig.chrome, Chrome::Reading);
}

#[test]
fn back_on_a_session_leaves_it_and_system_or_none_change_nothing() {
    let mut rig = Rig::session();
    for back in [Some(BackAction::System), None] {
        assert!(rig.input().after_events(back, &[], false).is_empty());
        assert_eq!(*rig.app.screen(), Screen::Session);
    }
    let effects = rig.input().after_events(Some(BackAction::Home), &[], false);
    assert_eq!(effects, [Effect::RefreshBindings]);
    assert_eq!(*rig.app.screen(), Screen::Home);
}

#[test]
fn keys_then_enter_submit_the_typed_line() {
    let mut rig = Rig::session();
    let keys = [Key::Char('h'), Key::Char('i'), Key::Enter];
    let effects = rig.input().after_events(None, &keys, false);
    assert!(matches!(
        effects.as_slice(),
        [Effect::HideKeyboard, Effect::Perform(Action::Send(ClientMsg::Prompt { text, .. }))]
            if text == "hi"
    ));
    assert!(rig.field.is_empty());
}

#[test]
fn the_ime_submit_flag_submits_a_non_empty_field_only() {
    let mut rig = Rig::session();
    assert!(rig.input().after_events(None, &[], true).is_empty());
    rig.field.replace_all("go");
    let effects = rig.input().after_events(None, &[], true);
    assert_eq!(effects.len(), 2);
    assert!(rig.field.is_empty());
}

#[test]
fn an_enter_on_an_empty_field_submits_nothing() {
    let mut rig = Rig::session();
    assert!(
        rig.input()
            .after_events(None, &[Key::Enter], false)
            .is_empty()
    );
}

#[test]
fn a_pinch_starts_only_inside_the_transcript_of_a_closed_session_view() {
    let rect = Rect {
        x: 10.0,
        y: 20.0,
        w: 100.0,
        h: 200.0,
    };
    let at = |screen: &Screen, chrome, rect, point| pinch_may_start(screen, chrome, rect, point);
    let s = Screen::Session;
    assert!(at(&s, Chrome::Reading, Some(rect), (50.0, 50.0)));
    assert!(at(&s, Chrome::Composing, Some(rect), (50.0, 50.0)));
    for edge in [(10.0, 20.0), (110.0, 20.0), (10.0, 220.0), (110.0, 220.0)] {
        assert!(at(&s, Chrome::Reading, Some(rect), edge), "{edge:?}");
    }
    for out in [(9.9, 50.0), (110.1, 50.0), (50.0, 19.9), (50.0, 220.1)] {
        assert!(!at(&s, Chrome::Reading, Some(rect), out), "{out:?}");
    }
    assert!(!at(&s, Chrome::Reading, None, (50.0, 50.0)));
    assert!(!at(&s, Chrome::Drawer, Some(rect), (50.0, 50.0)));
    assert!(!at(
        &Screen::Home,
        Chrome::Reading,
        Some(rect),
        (50.0, 50.0)
    ));
}

#[test]
fn chrome_after_follows_the_taps() {
    assert_eq!(
        chrome_after(Chrome::Reading, &Tap::ToggleDrawer),
        Chrome::Drawer
    );
    assert_eq!(
        chrome_after(Chrome::Drawer, &Tap::ViewAgent(None)),
        Chrome::Reading
    );
    assert_eq!(
        chrome_after(Chrome::Reading, &Tap::Compose),
        Chrome::Composing
    );
    assert_eq!(
        chrome_after(Chrome::Composing, &Tap::SubmitField),
        Chrome::Reading
    );
    assert_eq!(chrome_after(Chrome::Drawer, &Tap::Back), Chrome::Reading);
    assert_eq!(chrome_after(Chrome::Drawer, &Tap::Copy), Chrome::Drawer);
}

fn picked(rig: &mut Rig) -> u64 {
    rig.images
        .add(
            vec![1, 2, 3],
            Thumb {
                w: 1,
                h: 1,
                rgba: vec![0; 4],
            },
        )
        .1
        .expect("room for the image")
}

fn with_images_host(rig: &mut Rig) {
    rig.app.on_client_event(event(json!({
        "kind": "status",
        "status": { "mode": "manual", "model": "m", "lines": true, "images": true },
    })));
}

#[test]
fn picking_asks_for_what_room_is_left_and_only_from_a_host_with_images() {
    let mut rig = Rig::session();
    assert!(rig.tap(Tap::PickImages).is_empty());
    with_images_host(&mut rig);
    assert_eq!(
        rig.tap(Tap::PickImages),
        [Effect::PickImages {
            max: fontaine_remote::MAX_IMAGES
        }]
    );
    picked(&mut rig);
    assert_eq!(
        rig.tap(Tap::PickImages),
        [Effect::PickImages {
            max: fontaine_remote::MAX_IMAGES - 1
        }]
    );
    for _ in 1..fontaine_remote::MAX_IMAGES {
        picked(&mut rig);
    }
    assert!(rig.tap(Tap::PickImages).is_empty());
}

#[test]
fn an_image_is_removed_by_its_id() {
    let mut rig = Rig::session();
    let a = picked(&mut rig);
    let b = picked(&mut rig);
    rig.tap(Tap::RemoveImage(a));
    assert_eq!(rig.images.items().len(), 1);
    assert_eq!(rig.images.items()[0].id, b);
}

#[test]
fn submitting_with_images_and_no_text_sends_and_without_images_does_not() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    assert!(rig.input().after_events(None, &[], true).is_empty());
    picked(&mut rig);
    let effects = rig.input().after_events(None, &[], true);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Perform(crate::app::Action::SendAll(frames)) if frames.len() == 2
        )),
        "{effects:?}"
    );
    assert!(rig.images.is_sending());
}

#[test]
fn a_refused_image_message_keeps_its_text_and_images() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    picked(&mut rig);
    rig.field.replace_all("/cost");
    let effects = rig.tap(Tap::SubmitField);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(rig.field.as_str(), "/cost");
    assert_eq!(rig.images.len(), 1);
}

#[test]
fn a_submit_while_reconnecting_keeps_the_image_draft_and_says_so() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    assert_eq!(rig.input().attach_image(vec![1, 2, 3], thumb()), Added::Yes);
    rig.field.replace_all("look");
    rig.chrome = Chrome::Composing;
    rig.app.pause();
    rig.tap(Tap::OpenSession(session_key(9)));
    let effects = rig.tap(Tap::SubmitField);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(rig.field.as_str(), "look");
    assert_eq!(rig.images.len(), 1);
    assert!(!rig.images.is_sending());
    assert_eq!(rig.app.view().notice, Some(LINK_DOWN));
    assert_eq!(rig.chrome, Chrome::Composing);
    rig.app.on_controller_event(up(9, 1));
    let effects = rig.tap(Tap::SubmitField);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Perform(crate::app::Action::SendAll(frames)) if frames.len() == 2
        )),
        "{effects:?}"
    );
    assert!(rig.field.is_empty());
    assert!(rig.images.is_sending());
}

#[test]
fn a_submit_while_reconnecting_keeps_the_text_draft_and_says_so() {
    let mut rig = Rig::session();
    rig.field.replace_all("hello");
    rig.chrome = Chrome::Composing;
    rig.app.pause();
    rig.tap(Tap::OpenSession(session_key(9)));
    let effects = rig.tap(Tap::SubmitField);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(rig.field.as_str(), "hello");
    assert_eq!(rig.app.view().notice, Some(LINK_DOWN));
    assert_eq!(rig.chrome, Chrome::Composing);
}

#[test]
fn an_over_limit_message_keeps_its_draft_with_the_limit_notice() {
    let mut rig = Rig::session();
    rig.field
        .replace_all(&"x".repeat(fontaine_remote::MAX_MESSAGE_BYTES + 1));
    rig.chrome = Chrome::Composing;
    let effects = rig.tap(Tap::SubmitField);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        rig.field.as_str().len(),
        fontaine_remote::MAX_MESSAGE_BYTES + 1
    );
    assert!(rig.app.view().notice.expect("a notice").contains("limit"));
    assert_eq!(rig.chrome, Chrome::Composing);
}

#[test]
fn a_whitespace_only_submit_still_closes_the_composer() {
    let mut rig = Rig::session();
    rig.chrome = Chrome::Composing;
    rig.field.replace_all("   ");
    assert_eq!(rig.tap(Tap::SubmitField), [Effect::HideKeyboard]);
    assert!(rig.field.is_empty());
    assert_eq!(rig.chrome, Chrome::Reading);
    assert_eq!(rig.app.view().notice, None);
}

#[test]
fn leaving_a_session_drops_its_unsent_images() {
    let mut rig = Rig::session();
    picked(&mut rig);
    rig.tap(Tap::Back);
    assert!(rig.images.is_empty());
}

#[test]
fn delivered_images_clear_and_kept_ones_unlock_and_return_the_text() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    picked(&mut rig);
    rig.field.replace_all("look");
    rig.tap(Tap::SubmitField);
    assert!(rig.field.is_empty() && rig.images.is_sending());
    rig.input()
        .settle_images(session_key(9), ImageOutcome::Kept);
    assert_eq!(rig.field.as_str(), "look");
    assert!(!rig.images.is_sending() && rig.images.len() == 1);
    rig.tap(Tap::SubmitField);
    rig.input()
        .settle_images(session_key(9), ImageOutcome::Delivered);
    assert!(rig.images.is_empty() && !rig.images.is_sending());
}

#[test]
fn a_pause_while_images_are_on_their_way_keeps_them_and_the_text_for_the_return() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    picked(&mut rig);
    rig.field.replace_all("look");
    rig.tap(Tap::SubmitField);
    rig.app.pause();
    let (session, outcome) = rig.app.take_image_outcome().expect("link down settles");
    rig.input().settle_images(session, outcome);
    assert_eq!(rig.images.len(), 1);
    assert!(!rig.images.is_sending());
    assert!(rig.field.is_empty());
    rig.tap(Tap::OpenSession(session_key(9)));
    assert_eq!(rig.field.as_str(), "look");
    assert_eq!(rig.images.len(), 1);
}

fn thumb() -> Thumb {
    Thumb {
        w: 1,
        h: 1,
        rgba: vec![0; 4],
    }
}

#[test]
fn unsent_images_survive_a_pause_only_for_their_own_session() {
    let mut rig = Rig::session();
    rig.app.on_controller_event(up(10, 1));
    with_images_host(&mut rig);
    assert_eq!(rig.input().attach_image(vec![1], thumb()), Added::Yes);
    rig.field.replace_all("draft");
    assert_eq!(rig.images.owner(), Some(session_key(9)));
    rig.app.pause();
    rig.tap(Tap::OpenSession(session_key(9)));
    assert_eq!(rig.images.len(), 1);
    assert_eq!(rig.field.as_str(), "draft");

    rig.app.pause();
    rig.tap(Tap::OpenSession(session_key(10)));
    assert!(rig.images.is_empty());
}

/// A pause, then a new pairing whose session comes up on screen without a tap.
fn pair_another_session(rig: &mut Rig) {
    rig.app.pause();
    rig.app.submit_link(&ticket().qr_payload());
    rig.app.confirm_pairing();
    rig.app.on_controller_event(up(10, 2));
    assert_eq!(rig.app.selected(), Some(session_key(10)));
}

#[test]
fn a_pairing_that_puts_up_another_session_drops_unsent_images() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    picked(&mut rig);
    rig.images.set_owner(Some(session_key(9)));
    pair_another_session(&mut rig);
    rig.input().after_events(None, &[], false);
    assert!(rig.images.is_empty());
    assert_eq!(rig.images.owner(), None);
}

#[test]
fn a_pairing_that_puts_up_another_session_abandons_images_in_flight() {
    let mut rig = Rig::session();
    with_images_host(&mut rig);
    picked(&mut rig);
    rig.images.set_owner(Some(session_key(9)));
    rig.field.replace_all("look");
    rig.tap(Tap::SubmitField);
    assert!(rig.images.is_sending());
    pair_another_session(&mut rig);
    rig.input().after_events(None, &[], false);
    assert!(rig.images.is_abandoned());
    rig.input()
        .settle_images(session_key(9), ImageOutcome::Kept);
    assert!(rig.images.is_empty() && !rig.images.is_sending());
    assert!(rig.field.is_empty());
}

#[test]
fn a_sibling_redial_after_the_picker_keeps_the_image_message() {
    let mut app = App::new();
    app.set_bindings(vec![binding(1, BindingScope::Project)]);
    for seed in [5, 6] {
        app.on_controller_event(up(seed, 1));
        app.on_controller_event(ControllerEvent::Session(
            session_key(seed),
            event(json!({
                "kind": "status",
                "status": { "mode": "manual", "model": "m", "images": true },
            })),
        ));
    }
    app.open_session(session_key(5));
    let mut rig = Rig::new(app);
    assert_eq!(rig.input().attach_image(vec![1, 2, 3], thumb()), Added::Yes);
    rig.field.replace_all("look");
    rig.app.picker_opened();
    rig.app.link_down();
    rig.app.resume(Instant::now());
    rig.app.on_controller_event(up(6, 1));
    rig.app.on_controller_event(up(5, 1));
    let effects = rig.tap(Tap::SubmitField);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Perform(crate::app::Action::SendAll(frames)) if frames.len() == 2
        )),
        "{effects:?}"
    );
    assert!(rig.images.is_sending());
    assert!(rig.field.is_empty());
}

#[test]
fn images_in_flight_never_unlock_into_another_session() {
    let mut rig = Rig::session();
    rig.app.on_controller_event(up(10, 1));
    with_images_host(&mut rig);
    picked(&mut rig);
    rig.field.replace_all("look");
    rig.tap(Tap::SubmitField);
    rig.tap(Tap::Back);
    rig.tap(Tap::OpenSession(session_key(10)));
    rig.input()
        .settle_images(session_key(9), ImageOutcome::Kept);
    assert!(rig.images.is_empty() && !rig.images.is_sending());
    assert!(rig.field.is_empty());
}
