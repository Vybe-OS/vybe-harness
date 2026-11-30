use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    widgets::Block,
    Frame,
};

use crate::{
    components::settings_popup::{SettingsPopup, SettingsPopupAction},
    core::screen::{Action, Screen},
    screens::{messages_screen::MessagesScreen, welcome_screen::WelcomeScreen},
};

pub struct App {
    pub screen: Box<dyn Screen>,
    settings_popup: Option<SettingsPopup>,
}

impl App {
    pub fn new() -> Self {
        App {
            screen: Box::new(WelcomeScreen::new()),
            settings_popup: None,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        if let Some(popup) = &mut self.settings_popup {
            let action = popup.handle_key(key);
            match action {
                SettingsPopupAction::None => {}
                SettingsPopupAction::Close => {
                    self.settings_popup = None;
                    self.screen.refresh_settings();
                }
                SettingsPopupAction::RefreshSettings => self.screen.refresh_settings(),
                SettingsPopupAction::NewSession => {
                    self.settings_popup = None;
                    self.screen = Box::new(WelcomeScreen::new());
                }
                SettingsPopupAction::CurrentSessionDeleted => {
                    self.settings_popup = None;
                    self.screen = Box::new(WelcomeScreen::new());
                }
                SettingsPopupAction::OpenSession(session) => {
                    self.settings_popup = None;
                    self.screen = Box::new(MessagesScreen::from_session(session));
                }
            }
            return Action::None;
        }

        if key.code == KeyCode::Char('p') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if !self.screen.is_busy() {
                let active_session_id = self.screen.active_session_id().map(str::to_owned);
                self.settings_popup = Some(SettingsPopup::open(active_session_id));
            }
            return Action::None;
        }

        self.screen.handle_key(key)
    }

    pub fn tick(&mut self) -> Action {
        self.screen.tick()
    }

    pub fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::None => {}
            Action::Goto(next) => {
                self.screen = next;
            }
            Action::Quit => return true,
        }

        false
    }

    pub fn render_ui(frame: &mut Frame, app: &mut App) {
        let body = Block::default();
        let inner_body = body.inner(frame.area());
        frame.render_widget(body, frame.area());

        app.screen.render(frame, inner_body);
        if let Some(popup) = &mut app.settings_popup {
            popup.render(frame);
        }
    }
}
