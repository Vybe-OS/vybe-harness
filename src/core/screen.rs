use ratatui::{crossterm::event::KeyEvent, layout::Rect, Frame};

pub enum Action {
    None,
    Goto(Box<dyn Screen>),
    Quit,
}

pub trait Screen {
    fn render(&mut self, frame: &mut Frame, area: Rect);
    fn handle_key(&mut self, key: KeyEvent) -> Action;
    fn refresh_settings(&mut self) {}
    fn is_busy(&self) -> bool {
        false
    }
    fn active_session_id(&self) -> Option<&str> {
        None
    }
    fn tick(&mut self) -> Action {
        Action::None
    }
}
