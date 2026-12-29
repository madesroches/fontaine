use fontaine_sdk::core::accounts::SignInState;
use fontaine_sdk::core::providers::CredentialPolicy;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::{AccountsKey, AccountsScreen, Screen, Secret};
use crate::input::typed_char;
use crate::text::clip;
use crate::text_field::{FieldEvent, TextField, caret};
use crate::theme::Theme;

impl AccountsScreen {
    /// Moves to the log-in action of `account`: a sign-in for a kind that has one, a key prompt
    /// otherwise.
    pub(super) fn login(&mut self, account: &str) -> AccountsKey {
        let Some(row) = self.row(account) else {
            self.screen = Screen::Message {
                text: format!("unknown account `{account}`"),
                failed: true,
            };
            return AccountsKey::None;
        };
        if row.kind.provider().credential() == CredentialPolicy::ExternalCli {
            // Fontaine neither prompts for a key nor runs a login unasked: it checks the external one
            // and offers its login when nobody is signed in.
            self.screen = Screen::Waiting {
                account: account.to_string(),
                url: None,
                code: None,
                notes: vec!["checking the external login…".to_string()],
            };
            return AccountsKey::ExternalCheck(account.to_string());
        }
        if row.kind.provider().credential() == CredentialPolicy::SignIn {
            self.screen = Screen::Waiting {
                account: account.to_string(),
                url: None,
                code: None,
                notes: Vec::new(),
            };
            return AccountsKey::SignIn(account.to_string());
        }
        self.screen = Screen::Key {
            account: account.to_string(),
            field: TextField::default(),
        };
        AccountsKey::None
    }

    pub(super) fn key_is_optional(&self, account: &str) -> bool {
        self.row(account)
            .is_some_and(|r| r.kind.provider().credential() == CredentialPolicy::Optional)
    }

    /// Drops a sign-in that was cancelled from outside the dialog (Ctrl-C), back to the list.
    pub fn cancel_sign_in(&mut self) {
        if matches!(self.screen, Screen::Waiting { .. }) {
            self.back_to_list();
            self.notice = Some("sign-in cancelled".to_string());
        }
    }

    pub(super) fn secret_key(&mut self, key: KeyEvent) -> AccountsKey {
        let optional = match &self.screen {
            Screen::Key { account, .. } => self.key_is_optional(account),
            _ => false,
        };
        let Screen::Key { account, field } = &mut self.screen else {
            return AccountsKey::None;
        };
        match field.key(&key, |_| true) {
            FieldEvent::Cancel => self.back_to_list(),
            FieldEvent::Submit => {
                let account = account.clone();
                if field.input.is_empty() {
                    if !optional {
                        field.error = Some("a key is required".to_string());
                        return AccountsKey::None;
                    }
                    // Skipping the key of a keyless kind goes on as a finished log-in.
                    let adding = self.adding.take().is_some_and(|name| name == account);
                    self.back_to_list();
                    if adding {
                        return AccountsKey::PickModel(account);
                    }
                    return AccountsKey::None;
                }
                let key = Secret::new(std::mem::take(&mut field.input));
                return self.request(AccountsKey::StoreKey { account, key });
            }
            FieldEvent::Edited | FieldEvent::Ignored => {}
        }
        AccountsKey::None
    }

    pub(super) fn offer_login_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::OfferLogin {
            account, reason, ..
        } = &self.screen
        else {
            return AccountsKey::None;
        };
        let (account, reason) = (account.clone(), reason.clone());
        match key.code {
            KeyCode::Char('y') if typed_char(&key) == Some('y') => {
                self.request(AccountsKey::ExternalLogin(account))
            }
            KeyCode::Esc => {
                self.fail(reason);
                AccountsKey::None
            }
            KeyCode::Char('n') if typed_char(&key) == Some('n') => {
                self.fail(reason);
                AccountsKey::None
            }
            _ => AccountsKey::None,
        }
    }

    /// The key prompt, the wait for a sign-in and the offer to run an external login.
    pub(super) fn sign_in_body(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        match &self.screen {
            Screen::Key { account, field } => {
                let (input, error) = (&field.input, &field.error);
                let masked = "•".repeat(input.chars().count().min(width.saturating_sub(2)));
                let mut out = vec![
                    line(format!("API key for `{account}`")),
                    line(caret(&masked, field.cursor)),
                ];
                if let Some(SignInState::KeyFromEnv { var } | SignInState::EnvUnset { var }) =
                    self.row(account).map(|r| &r.state)
                {
                    out.push(Line::styled(
                        clip(
                            &format!(
                                "this account sets api_key_env = \"{var}\", so a stored key is ignored while it is set"
                            ),
                            width,
                        ),
                        warn,
                    ));
                }
                if let Some(error) = error {
                    out.push(Line::styled(clip(error, width), warn));
                }
                out
            }
            Screen::Waiting {
                account,
                url,
                code,
                notes,
            } => {
                let mut out = vec![line(format!("signing in to `{account}`"))];
                match (url, code) {
                    (Some(url), Some(code)) => {
                        out.push(line(format!("open {url}")));
                        out.push(line(format!("and confirm the code {code}")));
                        out.push(Line::styled("waiting for approval…", dim));
                    }
                    _ => out.push(Line::styled("contacting the console…", dim)),
                }
                for note in notes {
                    out.push(Line::styled(clip(note, width), warn));
                }
                out
            }
            Screen::OfferLogin { account, login, .. } => vec![
                line(format!("`{account}` is not signed in. Run `{login}` now?")),
                Line::styled(
                    "It opens a browser and may ask you to paste a code; the terminal is the login's until it ends.",
                    dim,
                ),
            ],
            _ => Vec::new(),
        }
    }
}
