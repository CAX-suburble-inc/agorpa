//! The tray's decisions, with no Windows code in them, so they are tested on Linux too:
//! when a card may be shown, which button gives which answer, and when a card runs out.

use std::time::{Duration, Instant};

/// How long an ask card waits for a click, as in the GNOME helper.
pub const ASK_SECONDS: u64 = 60;

/// The words the service understands from a card. Anything else it drops.
#[cfg(test)]
pub const ANSWERS: [&str; 8] = [
    "stopped",
    "expired",
    "close",
    "not-now",
    "never",
    "timeout",
    "postponed",
    "busy",
];

/// A card's number and the word that answers it.
pub type Answer = (u32, &'static str);

/// Whether the user must not be interrupted. The number is Windows' own
/// `QUERY_USER_NOTIFICATION_STATE`: 2 busy (a full-screen app), 3 a full-screen Direct3D
/// game, 4 presentation mode, 6 Quiet time (Focus Assist). 1 (away) and 5 and 7 (ready)
/// are not holds. A failed query is not a hold either.
pub fn held(state: Option<i32>) -> bool {
    matches!(state, Some(2 | 3 | 4 | 6))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// `yes` is the main button's label.
    Ask {
        yes: &'static str,
    },
    Notice {
        seconds: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: u32,
    pub text: String,
    pub kind: Kind,
}

impl Card {
    /// Only the labels the GNOME helper allows; anything else is the usual one.
    pub fn ask(id: u32, text: &str, yes: &str) -> Card {
        let yes = ["Sleep it", "Stop it"]
            .into_iter()
            .find(|l| *l == yes)
            .unwrap_or("Close it");
        Card {
            id,
            text: text.chars().take(200).collect(),
            kind: Kind::Ask { yes },
        }
    }

    pub fn notice(id: u32, text: &str, seconds: u32) -> Card {
        Card {
            id,
            text: text.chars().take(200).collect(),
            kind: Kind::Notice {
                seconds: seconds.clamp(1, 120),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Yes,
    NotNow,
    Never,
    Stop,
}

/// The one card on screen, if any.
#[derive(Default)]
pub struct Cards {
    shown: Option<(Card, Instant)>,
}

impl Cards {
    pub fn current(&self) -> Option<&Card> {
        self.shown.as_ref().map(|(card, _)| card)
    }

    /// A card arrives. `None` means it is now shown; otherwise the answer to send at once
    /// (another card is up, or the user is in a full-screen app or has Focus Assist on).
    pub fn offer(&mut self, card: Card, held: bool, now: Instant) -> Option<Answer> {
        if self.shown.is_some() || held {
            return Some((card.id, "busy"));
        }
        let wait = match card.kind {
            Kind::Ask { .. } => ASK_SECONDS,
            Kind::Notice { seconds } => u64::from(seconds),
        };
        self.shown = Some((card, now + Duration::from_secs(wait)));
        None
    }

    fn finish(&mut self, word: &'static str) -> Option<Answer> {
        self.shown.take().map(|(card, _)| (card.id, word))
    }

    /// A click. A button that does not belong to this card does nothing.
    pub fn press(&mut self, button: Button) -> Option<Answer> {
        let word = match (&self.current()?.kind, button) {
            (Kind::Ask { .. }, Button::Yes) => "close",
            (Kind::Ask { .. }, Button::NotNow) => "not-now",
            (Kind::Ask { .. }, Button::Never) => "never",
            (Kind::Notice { .. }, Button::Stop) => "stopped",
            _ => return None,
        };
        self.finish(word)
    }

    /// Called often. The countdown ending answers; so does a hold beginning on a notice
    /// (nothing may close if the user can no longer see the notice).
    pub fn tick(&mut self, now: Instant, held: bool) -> Option<Answer> {
        let (card, deadline) = self.shown.as_ref()?;
        match card.kind {
            _ if now >= *deadline => self.finish(match card.kind {
                Kind::Ask { .. } => "timeout",
                Kind::Notice { .. } => "expired",
            }),
            Kind::Notice { .. } if held => self.finish("postponed"),
            _ => None,
        }
    }

    /// The Stop hotkey: a notice is stopped, an ask card is declined.
    pub fn stop_hotkey(&mut self) -> Option<Answer> {
        let word = match self.current()?.kind {
            Kind::Notice { .. } => "stopped",
            Kind::Ask { .. } => "not-now",
        };
        self.finish(word)
    }

    /// Acting was switched off: the card is withdrawn, so a late click does nothing.
    pub fn withdraw(&mut self) -> Option<Answer> {
        self.finish("postponed")
    }

    /// Whole seconds left (rounded up) and the fraction of the time left, for a notice.
    pub fn countdown(&self, now: Instant) -> Option<(u32, f32)> {
        let (card, deadline) = self.shown.as_ref()?;
        let Kind::Notice { seconds } = card.kind else {
            return None;
        };
        let left = deadline.saturating_duration_since(now).as_secs_f32();
        Some((left.ceil() as u32, (left / seconds as f32).clamp(0.0, 1.0)))
    }
}

/// The level word the service sends, or "calm" for anything else.
pub fn level(word: &str) -> &'static str {
    match word {
        "full" => "full",
        "critical" => "critical",
        _ => "calm",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: u64) -> Instant {
        // One fixed start so the tests do not depend on the clock.
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *START.get_or_init(Instant::now) + Duration::from_secs(s)
    }

    #[test]
    fn full_screen_presentation_and_quiet_time_hold_cards() {
        for state in [2, 3, 4, 6] {
            assert!(held(Some(state)), "state {state} must hold");
        }
        for state in [1, 5, 7, 0, 99] {
            assert!(!held(Some(state)), "state {state} must not hold");
        }
        assert!(!held(None), "a failed query must not block cards forever");
    }

    #[test]
    fn a_held_card_is_answered_busy_and_not_shown() {
        let mut cards = Cards::default();
        let answer = cards.offer(Card::ask(1, "x", "Close it"), true, at(0));
        assert_eq!(answer, Some((1, "busy")));
        assert!(cards.current().is_none());
    }

    #[test]
    fn a_second_card_is_busy_and_the_first_is_kept() {
        let mut cards = Cards::default();
        assert_eq!(
            cards.offer(Card::ask(1, "x", "Close it"), false, at(0)),
            None
        );
        assert_eq!(
            cards.offer(Card::notice(2, "y", 5), false, at(1)),
            Some((2, "busy"))
        );
        assert_eq!(cards.current().map(|c| c.id), Some(1));
    }

    #[test]
    fn each_ask_button_gives_its_word_once() {
        for (button, word) in [
            (Button::Yes, "close"),
            (Button::NotNow, "not-now"),
            (Button::Never, "never"),
        ] {
            let mut cards = Cards::default();
            cards.offer(Card::ask(7, "x", "Close it"), false, at(0));
            assert_eq!(cards.press(Button::Stop), None, "Stop is not an ask button");
            assert_eq!(cards.press(button), Some((7, word)));
            assert_eq!(cards.press(button), None, "answered once only");
        }
    }

    #[test]
    fn a_notice_stops_expires_or_is_postponed() {
        let mut cards = Cards::default();
        cards.offer(Card::notice(3, "x", 5), false, at(0));
        assert_eq!(cards.press(Button::Yes), None);
        assert_eq!(cards.tick(at(4), false), None);
        assert_eq!(cards.tick(at(5), false), Some((3, "expired")));

        cards.offer(Card::notice(4, "x", 5), false, at(10));
        assert_eq!(cards.press(Button::Stop), Some((4, "stopped")));

        cards.offer(Card::notice(5, "x", 5), false, at(20));
        assert_eq!(cards.tick(at(21), true), Some((5, "postponed")));
    }

    #[test]
    fn an_ask_card_times_out_after_a_minute_and_ignores_holds_once_shown() {
        let mut cards = Cards::default();
        cards.offer(Card::ask(9, "x", "Sleep it"), false, at(0));
        assert_eq!(cards.tick(at(59), true), None);
        assert_eq!(cards.tick(at(60), false), Some((9, "timeout")));
    }

    #[test]
    fn the_stop_hotkey_and_withdrawal() {
        let mut cards = Cards::default();
        assert_eq!(cards.stop_hotkey(), None);
        cards.offer(Card::notice(1, "x", 9), false, at(0));
        assert_eq!(cards.stop_hotkey(), Some((1, "stopped")));
        cards.offer(Card::ask(2, "x", "Close it"), false, at(0));
        assert_eq!(cards.stop_hotkey(), Some((2, "not-now")));
        cards.offer(Card::ask(3, "x", "Close it"), false, at(0));
        assert_eq!(cards.withdraw(), Some((3, "postponed")));
    }

    #[test]
    fn countdown_rounds_up_and_shrinks() {
        let mut cards = Cards::default();
        cards.offer(Card::notice(1, "x", 10), false, at(0));
        assert_eq!(cards.countdown(at(0)), Some((10, 1.0)));
        let (secs, fraction) = cards.countdown(at(5)).unwrap();
        assert_eq!(secs, 5);
        assert!((fraction - 0.5).abs() < 0.01);
        assert_eq!(cards.countdown(at(30)), Some((0, 0.0)));
    }

    #[test]
    fn labels_and_text_are_limited_like_the_gnome_helper() {
        let Kind::Ask { yes } = Card::ask(1, "x", "Format the disk").kind else {
            panic!()
        };
        assert_eq!(yes, "Close it");
        let Kind::Ask { yes } = Card::ask(1, "x", "Sleep it").kind else {
            panic!()
        };
        assert_eq!(yes, "Sleep it");
        assert_eq!(Card::ask(1, &"a".repeat(500), "").text.chars().count(), 200);
        assert_eq!(level("weird"), "calm");
        assert_eq!(level("critical"), "critical");
    }

    #[test]
    fn every_answer_is_a_word_the_service_accepts() {
        let mut said = vec![];
        for button in [Button::Yes, Button::NotNow, Button::Never, Button::Stop] {
            for card in [Card::ask(1, "x", ""), Card::notice(1, "x", 1)] {
                let mut cards = Cards::default();
                cards.offer(card, false, at(0));
                said.extend(cards.press(button));
            }
        }
        said.extend(Cards::default().tick(at(0), true));
        for word in ["timeout", "expired", "postponed", "busy"] {
            said.push((0, word));
        }
        for (_, word) in said {
            assert!(ANSWERS.contains(&word), "{word}");
        }
    }
}
