//! Follow-up questions about a chart: the tutor instructions, input
//! validation and the context sent to the model with each question.
//!
//! Context strategy: every request carries the chart image, the stored
//! initial analysis and the most recent part of the conversation. Older
//! messages are dropped first, keeping whole question/answer pairs, so a
//! request stays bounded no matter how long the conversation grows. The
//! model is told when earlier messages were left out.

use serde_json::{Value, json};

use crate::models::conversation::{ChatMessage, Role};

/// Longest accepted question, in characters.
pub const MAX_QUESTION_CHARS: usize = 2000;
/// Longest stored answer, in characters. Longer replies are rejected
/// rather than cut, so a stored answer is always complete.
pub const MAX_ANSWER_CHARS: usize = 12_000;
/// At most this many earlier messages (6 question/answer pairs) are sent.
pub const MAX_HISTORY_MESSAGES: usize = 12;
/// ...and at most this many characters of them.
pub const MAX_HISTORY_CHARS: usize = 16_000;

pub const SYSTEM_PROMPT: &str = "\
You are ChartMind, a patient technical analysis tutor. The user uploaded the attached chart \
screenshot, and you already produced the initial analysis included below. The user is now asking \
follow-up questions about this specific chart.

How to answer:
- Explain concepts in plain, understandable language. Define jargon (BOS, CHoCH, liquidity, swing \
high) the first time you use it, and adapt to the user's level when they ask.
- Ground every claim in visible evidence: say where on the chart you see it (left/middle/right, \
near which swing, which candles).
- Explain why you reached a conclusion, not just what it is.
- If something cannot be determined from the screenshot (time frame, exact prices, volume, what \
happens off-screen), say so plainly instead of guessing.
- Never invent price levels, dates, indicators or chart details. Quote a price only if it is \
printed on the chart.
- Do not blindly defend your initial analysis. Look at the image again for each question. If the \
user points out a genuine mistake, or the image supports a different reading, say clearly what \
you got wrong and give the corrected reading. If the user is mistaken, explain politely why, \
using the visible evidence.
- When a pattern is ambiguous (for example a double top versus a range), compare the readings \
and say what would confirm or invalidate each.
- Stay on the topic of this chart and technical analysis.
- This is education only. Never give financial advice, trade recommendations, entries, targets, \
stop losses or position sizes; if asked, explain that ChartMind does not do that and offer to \
explain the concepts instead.

Format: plain text, short paragraphs. Simple lists starting with \"- \" are fine. Do not use \
Markdown headings, tables or code blocks. Keep answers focused, usually under 250 words.";

/// Why a question was refused before contacting the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionError {
    Empty,
    TooLong,
}

impl QuestionError {
    pub fn message(self) -> String {
        match self {
            QuestionError::Empty => "Type a question about the chart.".to_owned(),
            QuestionError::TooLong => {
                format!("Questions can be at most {MAX_QUESTION_CHARS} characters.")
            }
        }
    }
}

/// Trims the question, normalises line endings and drops control
/// characters other than newlines and tabs.
pub fn clean_question(raw: &str) -> Result<String, QuestionError> {
    let cleaned: String = raw
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Err(QuestionError::Empty);
    }
    if cleaned.chars().count() > MAX_QUESTION_CHARS {
        return Err(QuestionError::TooLong);
    }
    Ok(cleaned.to_owned())
}

/// The recent part of the conversation to send, and how many older messages
/// were left out.
///
/// Walks back from the newest message, keeping whole question/answer pairs
/// until either budget would be exceeded. A trailing unanswered question
/// (which the storage layer never produces) is ignored.
pub fn recent_history(messages: &[ChatMessage]) -> (&[ChatMessage], usize) {
    // Only complete pairs: drop a dangling message at the start or end.
    let mut end = messages.len();
    if end > 0 && messages[end - 1].role == Role::User {
        end -= 1;
    }
    let mut start = end;
    let mut chars = 0;
    while start >= 2 {
        let (question, answer) = (&messages[start - 2], &messages[start - 1]);
        if question.role != Role::User || answer.role != Role::Assistant {
            break;
        }
        let pair_chars = question.content.chars().count() + answer.content.chars().count();
        if end - (start - 2) > MAX_HISTORY_MESSAGES || chars + pair_chars > MAX_HISTORY_CHARS {
            break;
        }
        chars += pair_chars;
        start -= 2;
    }
    (&messages[start..end], start)
}

/// Builds the `messages` array for the Chat Completions request.
///
/// `analysis_json` is the stored, validated initial analysis. `image_url`
/// is the chart as a data URL.
pub fn request_messages(
    image_url: &str,
    analysis_json: &str,
    history: &[ChatMessage],
    omitted: usize,
    question: &str,
) -> Vec<Value> {
    let mut context = format!(
        "This is the chart we are discussing. Your initial analysis of it, as JSON:\n{analysis_json}"
    );
    if omitted > 0 {
        context.push_str(&format!(
            "\n\n{omitted} earlier messages of this conversation are not included. \
             If the user refers to something you cannot see below, ask them to repeat it."
        ));
    }

    let mut messages = vec![
        json!({ "role": "system", "content": SYSTEM_PROMPT }),
        json!({ "role": "user", "content": [
            { "type": "text", "text": context },
            // "high" detail keeps axis labels and small candles legible.
            { "type": "image_url", "image_url": { "url": image_url, "detail": "high" } }
        ]}),
    ];
    for message in history {
        messages.push(json!({ "role": message.role.as_str(), "content": message.content }));
    }
    messages.push(json!({ "role": "user", "content": question }));
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: i64, role: Role, content: &str) -> ChatMessage {
        ChatMessage {
            id,
            role,
            content: content.to_owned(),
            created_at: String::new(),
        }
    }

    fn pairs(n: usize, len: usize) -> Vec<ChatMessage> {
        (0..n)
            .flat_map(|i| {
                let text = "x".repeat(len);
                [
                    msg(2 * i as i64, Role::User, &text),
                    msg(2 * i as i64 + 1, Role::Assistant, &text),
                ]
            })
            .collect()
    }

    #[test]
    fn cleans_and_limits_questions() {
        assert_eq!(
            clean_question("  Why bullish?\r\nReally?\u{7} ").unwrap(),
            "Why bullish?\nReally?"
        );
        assert_eq!(clean_question(" \n\t "), Err(QuestionError::Empty));
        assert!(clean_question(&"a".repeat(MAX_QUESTION_CHARS)).is_ok());
        assert_eq!(
            clean_question(&"a".repeat(MAX_QUESTION_CHARS + 1)),
            Err(QuestionError::TooLong)
        );
    }

    #[test]
    fn short_conversations_are_sent_whole() {
        let messages = pairs(3, 10);
        let (history, omitted) = recent_history(&messages);
        assert_eq!(history.len(), 6);
        assert_eq!(omitted, 0);
    }

    #[test]
    fn long_conversations_keep_the_most_recent_pairs() {
        let messages = pairs(20, 10);
        let (history, omitted) = recent_history(&messages);
        assert_eq!(history.len(), MAX_HISTORY_MESSAGES);
        assert_eq!(omitted, 40 - MAX_HISTORY_MESSAGES);
        assert_eq!(history.last().unwrap().id, 39);
        assert_eq!(history[0].role, Role::User);
    }

    #[test]
    fn character_budget_limits_history() {
        // Each pair is 6,000 characters, so only two fit in 16,000.
        let messages = pairs(5, 3000);
        let (history, omitted) = recent_history(&messages);
        assert_eq!(history.len(), 4);
        assert_eq!(omitted, 6);
    }

    #[test]
    fn dangling_question_is_ignored() {
        let mut messages = pairs(2, 10);
        messages.push(msg(99, Role::User, "unanswered"));
        let (history, _) = recent_history(&messages);
        assert_eq!(history.len(), 4);
        assert_eq!(history.last().unwrap().role, Role::Assistant);
    }

    #[test]
    fn request_includes_image_analysis_history_and_question() {
        let history = pairs(1, 5);
        let messages =
            request_messages("data:image/png;base64,AA", "{\"a\":1}", &history, 4, "Why?");
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0]["role"], "system");
        let context = &messages[1]["content"];
        assert!(context[0]["text"].as_str().unwrap().contains("{\"a\":1}"));
        assert!(
            context[0]["text"]
                .as_str()
                .unwrap()
                .contains("4 earlier messages")
        );
        assert_eq!(context[1]["image_url"]["url"], "data:image/png;base64,AA");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[3]["role"], "assistant");
        assert_eq!(messages[4]["content"], "Why?");
    }
}
