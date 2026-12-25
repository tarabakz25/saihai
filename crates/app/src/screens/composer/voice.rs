//! Speaking a message instead of typing it. The Mac turns speech into text
//! by itself; agents take only text and pictures.

use super::*;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::speech::{SpeechButton, SpeechEvent};

/// The text with what was said so far in place of `before`, which was said
/// until now. `None` when the person has changed those words.
fn heard(text: &str, before: &str, words: &str) -> Option<(String, String)> {
    let start = if before.is_empty() {
        text.len()
    } else {
        text.rfind(before)?
    };
    let (ahead, behind) = (&text[..start], &text[start + before.len()..]);
    // Words in Japanese stand together.
    let apart = ahead
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_graphic())
        && words.starts_with(|c: char| c.is_ascii_alphanumeric());
    let words = if apart {
        format!(" {words}")
    } else {
        words.to_string()
    };
    Some((format!("{ahead}{words}{behind}"), words))
}

impl Composer {
    pub(super) fn on_speech(
        &mut self,
        speech: &Entity<SpeechState>,
        event: &SpeechEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SpeechEvent::Started => self.spoken = Some(String::new()),
            SpeechEvent::Partial(words) | SpeechEvent::Final(words) => {
                let Some(before) = &self.spoken else { return };
                let text = self.input.read(cx).value();
                match heard(&text, before, words) {
                    Some((text, words)) => {
                        let end = text.rfind(&words).map_or(text.len(), |at| at + words.len());
                        self.spoken = Some(words);
                        self.input.update(cx, |input, cx| {
                            input.set_value(text, window, cx);
                            input.set_selected_range(end..end, cx);
                        });
                    }
                    None => {
                        self.spoken = None;
                        speech.update(cx, |speech, cx| speech.cancel(cx));
                    }
                }
                if matches!(event, SpeechEvent::Final(_)) {
                    self.spoken = None;
                    self.focus(window, cx);
                }
            }
            SpeechEvent::Cancelled => self.spoken = None,
            SpeechEvent::Error(error) => {
                self.spoken = None;
                let error = anyhow::anyhow!("could not listen: {error}");
                State::complain(&error, window, cx);
            }
        }
        cx.notify();
    }

    /// Stops listening and keeps the words as they are.
    pub(super) fn hush(&mut self, cx: &mut Context<Self>) {
        self.spoken = None;
        self.speech.update(cx, |speech, cx| speech.cancel(cx));
    }

    pub(super) fn voice_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let speech = self.speech.read(cx);
        if speech.status().is_active() {
            return SpeechButton::new(&self.speech)
                .with_size(px(32.))
                .rounded(px(16.))
                .into_any_element();
        }
        let ready = speech.is_available(cx);
        let label = if ready {
            "Speak"
        } else {
            "Voice input needs Saihai.app, and speech recognition allowed in System Settings"
        };
        icon_button("speak", Glyph::Mic, label)
            .disabled(!ready)
            .rounded(px(16.))
            .on_click(cx.listener(|this, _, _, cx| {
                this.speech.update(cx, |speech, cx| speech.start(cx));
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::heard;
    use core::prelude::v1::test;

    #[test]
    fn speech_replaces_what_was_heard_before() {
        let (text, said) = heard("fix", "", "the").unwrap();
        assert_eq!((text.as_str(), said.as_str()), ("fix the", " the"));
        let (text, said) = heard(&text, &said, "the test").unwrap();
        assert_eq!(
            (text.as_str(), said.as_str()),
            ("fix the test", " the test")
        );
    }

    #[test]
    fn japanese_needs_no_space() {
        assert_eq!(heard("まず", "", "テスト").unwrap().0, "まずテスト");
        assert_eq!(heard("", "", "hello").unwrap().0, "hello");
    }

    #[test]
    fn words_the_person_changed_are_left_alone() {
        assert_eq!(heard("fix that", " the test", "the tests"), None);
        assert_eq!(
            heard("a the b", " the", "the end").unwrap().0,
            "a the end b"
        );
    }
}
