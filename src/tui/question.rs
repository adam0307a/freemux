//! State machine for the question panel: questions a running agent asks the user.
//!
//! Mirrors OpenCode's own question footer. A single single-choice question submits
//! as soon as an option is picked; several questions (or a multi-select one) are
//! shown as tabs followed by a final `Confirm` tab.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::oneshot;

use crate::backends::BackendKind;
use crate::question::{QuestionAsk, QuestionPrompt, QuestionReply};

/// Label of the free-form choice appended to questions that allow one.
pub const CUSTOM_LABEL: &str = "Type your own answer";

/// What a key press did to the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionOutcome {
    /// Still answering.
    Pending,
    /// The user answered; one list of answers per question.
    Submit(Vec<Vec<String>>),
    /// The user dismissed the request.
    Dismiss,
}

pub struct QuestionPanel {
    pub backend: BackendKind,
    pub questions: Vec<QuestionPrompt>,
    /// Current tab; `questions.len()` is the `Confirm` tab (multi-tab flows only).
    pub tab: usize,
    /// Picked answers per question.
    pub answers: Vec<Vec<String>>,
    /// Saved custom text per question.
    pub custom: Vec<String>,
    /// Highlighted row in the current question.
    pub selected: usize,
    /// Typing a custom answer into `input`.
    pub editing: bool,
    pub input: String,
    reply: Option<oneshot::Sender<QuestionReply>>,
}

impl QuestionPanel {
    pub fn new(ask: QuestionAsk) -> Self {
        let n = ask.questions.len();
        Self {
            backend: ask.backend,
            questions: ask.questions,
            tab: 0,
            answers: vec![Vec::new(); n],
            custom: vec![String::new(); n],
            selected: 0,
            editing: false,
            input: String::new(),
            reply: Some(ask.reply),
        }
    }

    /// Deliver the reply to the waiting agent (once).
    pub fn send(&mut self, reply: QuestionReply) {
        if let Some(tx) = self.reply.take() {
            let _ = tx.send(reply);
        }
    }

    /// One single-choice question: no tabs, picking an option submits.
    pub fn single(&self) -> bool {
        self.questions.len() == 1 && !self.questions[0].multiple
    }

    pub fn tab_count(&self) -> usize {
        if self.single() {
            1
        } else {
            self.questions.len() + 1
        }
    }

    pub fn on_confirm(&self) -> bool {
        !self.single() && self.tab == self.questions.len()
    }

    pub fn current(&self) -> Option<&QuestionPrompt> {
        self.questions.get(self.tab)
    }

    /// Rows in the current question, including the custom-answer row.
    pub fn total(&self) -> usize {
        self.current()
            .map(|q| q.options.len() + usize::from(q.custom))
            .unwrap_or(0)
    }

    /// Whether the highlighted row is the custom-answer row.
    pub fn on_custom_row(&self) -> bool {
        self.current()
            .is_some_and(|q| q.custom && self.selected == q.options.len())
    }

    pub fn is_picked(&self, tab: usize, value: &str) -> bool {
        self.answers
            .get(tab)
            .is_some_and(|a| a.iter().any(|v| v == value))
    }

    pub fn hint(&self) -> &'static str {
        if self.on_confirm() {
            return "enter submit   esc dismiss";
        }
        if self.editing {
            return "enter save   esc cancel";
        }
        let multiple = self.current().is_some_and(|q| q.multiple);
        match (self.single(), multiple) {
            (true, _) => "↑↓ select   enter submit   esc dismiss",
            (false, true) => "⇆ tab   ↑↓ select   enter toggle   esc dismiss",
            (false, false) => "⇆ tab   ↑↓ select   enter confirm   esc dismiss",
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> QuestionOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if self.editing {
            match key.code {
                KeyCode::Esc => self.editing = false,
                KeyCode::Enter => return self.save(),
                KeyCode::Backspace => {
                    self.input.pop();
                }
                KeyCode::Char('u') if ctrl => self.input.clear(),
                KeyCode::Char(c) if !c.is_control() && (!ctrl || alt) => self.input.push(c),
                _ => {}
            }
            return QuestionOutcome::Pending;
        }

        let tabs = self.tab_count();
        if !self.single() {
            match key.code {
                KeyCode::Left | KeyCode::Char('h') => {
                    self.set_tab((self.tab + tabs - 1) % tabs);
                    return QuestionOutcome::Pending;
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    self.set_tab((self.tab + 1) % tabs);
                    return QuestionOutcome::Pending;
                }
                KeyCode::Tab => {
                    let back = key.modifiers.contains(KeyModifiers::SHIFT);
                    self.set_tab(if back {
                        (self.tab + tabs - 1) % tabs
                    } else {
                        (self.tab + 1) % tabs
                    });
                    return QuestionOutcome::Pending;
                }
                KeyCode::BackTab => {
                    self.set_tab((self.tab + tabs - 1) % tabs);
                    return QuestionOutcome::Pending;
                }
                _ => {}
            }
        }

        if self.on_confirm() {
            return match key.code {
                KeyCode::Enter => QuestionOutcome::Submit(self.answers.clone()),
                KeyCode::Esc => QuestionOutcome::Dismiss,
                _ => QuestionOutcome::Pending,
            };
        }

        let total = self.total();
        match key.code {
            KeyCode::Char(c @ '1'..='9') if !ctrl && !alt => {
                let idx = (c as usize) - ('1' as usize);
                if idx < total.min(9) {
                    self.selected = idx;
                    return self.select();
                }
                QuestionOutcome::Pending
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_by(-1);
                QuestionOutcome::Pending
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_by(1);
                QuestionOutcome::Pending
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.select(),
            KeyCode::Esc => QuestionOutcome::Dismiss,
            _ => QuestionOutcome::Pending,
        }
    }

    /// Paste into the custom answer being typed.
    pub fn paste(&mut self, text: &str) {
        if self.editing {
            let flat: String = text
                .chars()
                .map(|c| {
                    if c == '\n' || c == '\r' || c == '\t' {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            self.input.push_str(&flat);
        }
    }

    fn set_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.selected = 0;
        self.editing = false;
    }

    fn move_by(&mut self, dir: isize) {
        let total = self.total() as isize;
        if total > 0 {
            self.selected = ((self.selected as isize + dir + total) % total) as usize;
        }
    }

    fn start_editing(&mut self) {
        self.input = self.custom[self.tab].clone();
        self.editing = true;
    }

    fn toggle(&mut self, value: &str) {
        let list = &mut self.answers[self.tab];
        if let Some(pos) = list.iter().position(|v| v == value) {
            list.remove(pos);
        } else {
            list.push(value.to_string());
        }
    }

    fn pick(&mut self, answer: String, custom: bool) -> QuestionOutcome {
        self.answers[self.tab] = vec![answer.clone()];
        self.editing = false;
        if custom {
            self.custom[self.tab] = answer.clone();
        }
        if self.single() {
            return QuestionOutcome::Submit(vec![vec![answer]]);
        }
        self.set_tab(self.tab + 1);
        QuestionOutcome::Pending
    }

    fn select(&mut self) -> QuestionOutcome {
        let Some(q) = self.current().cloned() else {
            return QuestionOutcome::Pending;
        };
        if self.on_custom_row() {
            if !q.multiple {
                self.start_editing();
                return QuestionOutcome::Pending;
            }
            let value = self.custom[self.tab].clone();
            if !value.is_empty() && self.is_picked(self.tab, &value) {
                self.toggle(&value);
            } else {
                self.start_editing();
            }
            return QuestionOutcome::Pending;
        }
        let Some(option) = q.options.get(self.selected) else {
            return QuestionOutcome::Pending;
        };
        if q.multiple {
            self.toggle(&option.label);
            return QuestionOutcome::Pending;
        }
        self.pick(option.label.clone(), false)
    }

    fn save(&mut self) -> QuestionOutcome {
        let Some(q) = self.current().cloned() else {
            return QuestionOutcome::Pending;
        };
        let value = self.input.trim().to_string();
        let prev = self.custom[self.tab].clone();
        if value.is_empty() {
            if !prev.is_empty() {
                self.custom[self.tab].clear();
                self.answers[self.tab].retain(|v| *v != prev);
            }
            self.editing = false;
            return QuestionOutcome::Pending;
        }
        if q.multiple {
            let answers = &mut self.answers[self.tab];
            if !prev.is_empty() {
                answers.retain(|v| *v != prev);
            }
            if !answers.contains(&value) {
                answers.push(value.clone());
            }
            self.custom[self.tab] = value;
            self.editing = false;
            return QuestionOutcome::Pending;
        }
        self.pick(value, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::QuestionOption;

    fn prompt(header: &str, labels: &[&str], multiple: bool) -> QuestionPrompt {
        QuestionPrompt {
            question: format!("{header}?"),
            header: header.to_string(),
            options: labels
                .iter()
                .map(|l| QuestionOption {
                    label: l.to_string(),
                    description: String::new(),
                })
                .collect(),
            multiple,
            custom: true,
        }
    }

    fn panel(questions: Vec<QuestionPrompt>) -> (QuestionPanel, oneshot::Receiver<QuestionReply>) {
        let (tx, rx) = oneshot::channel();
        let p = QuestionPanel::new(QuestionAsk {
            backend: BackendKind::Opencode,
            questions,
            reply: tx,
        });
        (p, rx)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn single_question_submits_on_enter() {
        let (mut p, _rx) = panel(vec![prompt("Lang", &["Python", "Rust"], false)]);
        assert!(p.single());
        assert_eq!(p.handle_key(key(KeyCode::Down)), QuestionOutcome::Pending);
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            QuestionOutcome::Submit(vec![vec!["Rust".into()]])
        );
    }

    #[test]
    fn digit_picks_option_directly() {
        let (mut p, _rx) = panel(vec![prompt("Lang", &["Python", "Rust"], false)]);
        assert_eq!(
            p.handle_key(key(KeyCode::Char('1'))),
            QuestionOutcome::Submit(vec![vec!["Python".into()]])
        );
    }

    #[test]
    fn multi_question_flow_tabs_then_confirms() {
        let (mut p, _rx) = panel(vec![
            prompt("Lang", &["Python", "Rust"], false),
            prompt("Color", &["Red", "Blue"], false),
        ]);
        assert_eq!(p.tab_count(), 3);
        p.handle_key(key(KeyCode::Enter)); // Python, moves to Color
        assert_eq!(p.tab, 1);
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Enter)); // Blue, moves to Confirm
        assert!(p.on_confirm());
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            QuestionOutcome::Submit(vec![vec!["Python".into()], vec!["Blue".into()]])
        );
    }

    #[test]
    fn tab_cycles_and_backtab_goes_back() {
        let (mut p, _rx) = panel(vec![prompt("A", &["x"], false), prompt("B", &["y"], false)]);
        p.handle_key(key(KeyCode::Tab));
        assert_eq!(p.tab, 1);
        p.handle_key(key(KeyCode::Tab));
        assert_eq!(p.tab, 2);
        p.handle_key(key(KeyCode::Tab));
        assert_eq!(p.tab, 0);
        p.handle_key(key(KeyCode::BackTab));
        assert_eq!(p.tab, 2);
    }

    #[test]
    fn custom_answer_is_typed_and_saved() {
        let (mut p, _rx) = panel(vec![prompt("Lang", &["Python", "Rust"], false)]);
        p.handle_key(key(KeyCode::Char('3')));
        assert!(p.editing);
        for c in "Zig".chars() {
            p.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            QuestionOutcome::Submit(vec![vec!["Zig".into()]])
        );
    }

    #[test]
    fn esc_while_editing_only_leaves_the_field() {
        let (mut p, _rx) = panel(vec![prompt("Lang", &["Python"], false)]);
        p.handle_key(key(KeyCode::Char('2')));
        assert!(p.editing);
        assert_eq!(p.handle_key(key(KeyCode::Esc)), QuestionOutcome::Pending);
        assert!(!p.editing);
        assert_eq!(p.handle_key(key(KeyCode::Esc)), QuestionOutcome::Dismiss);
    }

    #[test]
    fn multiple_choice_toggles() {
        let (mut p, _rx) = panel(vec![prompt("Tags", &["a", "b", "c"], true)]);
        assert!(!p.single());
        p.handle_key(key(KeyCode::Enter)); // a
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Enter)); // c
        p.handle_key(key(KeyCode::Up));
        p.handle_key(key(KeyCode::Up));
        p.handle_key(key(KeyCode::Enter)); // a off
        assert_eq!(p.answers[0], vec!["c".to_string()]);
        p.handle_key(key(KeyCode::Tab));
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            QuestionOutcome::Submit(vec![vec!["c".into()]])
        );
    }

    #[test]
    fn send_delivers_once() {
        let (mut p, mut rx) = panel(vec![prompt("A", &["x"], false)]);
        p.send(QuestionReply::Dismiss);
        p.send(QuestionReply::Answers(vec![]));
        assert_eq!(rx.try_recv().unwrap(), QuestionReply::Dismiss);
    }
}
