//! The answers of the assistant of the diagram paused for the approval of changes. Its exchange is not saved as a
//! conversation: the page sends its history back. The page only knows the text and the tool calls of the answer, while
//! each provider also needs what it returned with them to go on, like the thought signatures of Gemini: the answer is
//! kept here, with the calls and their arguments as the model wrote them, until the user decides.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::container::singleton;

use crate::ai::turn::PausedAnswer;

/// How long a paused answer waits for the decision of the user.
const TTL: Duration = Duration::from_secs(24 * 60 * 60);

struct Kept {
    answer: Arc<PausedAnswer>,
    until: Instant,
}

/// The paused answers, by who the exchange belongs to and by the id of each call waiting for an approval.
#[derive(Default)]
pub struct PausedAnswers {
    answers: Mutex<HashMap<(String, String), Kept>>,
}

#[singleton]
async fn paused_answers() -> laravel::Result<PausedAnswers> {
    Ok(PausedAnswers::default())
}

impl PausedAnswers {
    /// Keep the answer until the user decides on its calls. `scope` names who the exchange belongs to, so that a page
    /// never goes on with the answer of another.
    pub fn remember(&self, scope: &str, answer: PausedAnswer) {
        let Ok(mut answers) = self.answers.lock() else {
            return;
        };
        let now = Instant::now();
        let answer = Arc::new(answer);

        answers.retain(|_, kept| kept.until > now);

        for call in answer.waiting_calls() {
            answers.insert(
                (scope.to_owned(), call.tool_call_id.clone()),
                Kept {
                    answer: Arc::clone(&answer),
                    until: now + TTL,
                },
            );
        }
    }

    /// The answer paused on one of these calls, forgotten at once: two pages sending the same decisions never run the
    /// changes twice.
    pub fn take<'a>(&self, scope: &str, call_ids: impl IntoIterator<Item = &'a str>) -> Option<PausedAnswer> {
        let mut answers = self.answers.lock().ok()?;
        let now = Instant::now();
        let answer = call_ids.into_iter().find_map(|id| {
            answers
                .get(&(scope.to_owned(), id.to_owned()))
                .filter(|kept| kept.until > now)
                .map(|kept| Arc::clone(&kept.answer))
        })?;

        answers.retain(|_, kept| !Arc::ptr_eq(&kept.answer, &answer));

        Some((*answer).clone())
    }
}

#[cfg(test)]
mod tests {
    use crate::models::{MessagePart, ToolPart, ToolState};

    use super::*;

    fn paused(call_ids: &[&str]) -> PausedAnswer {
        PausedAnswer {
            parts: call_ids
                .iter()
                .map(|id| {
                    let mut tool = ToolPart::new("ProposeSchemaChanges", id);

                    tool.state = ToolState::ApprovalRequested;

                    MessagePart::Tool(tool)
                })
                .collect(),
            provider: Some("gemini".to_owned()),
            usage: None,
            replay: None,
        }
    }

    #[test]
    fn a_paused_answer_goes_on_once_and_only_for_its_scope() {
        let answers = PausedAnswers::default();

        answers.remember("1:project", paused(&["call-1", "call-2"]));

        assert!(answers.take("2:project", ["call-1"]).is_none());
        assert!(answers.take("1:project", ["unknown", "call-2"]).is_some());
        assert!(answers.take("1:project", ["call-1"]).is_none());
    }
}
