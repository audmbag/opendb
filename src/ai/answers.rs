//! The answers of the agent being written. The page may stop reading an answer, when the user leaves it, while the
//! agent goes on: what is still in progress, and the way to stop it, are only known here.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::container::singleton;
use laravel::str::{Ulid, Uuid};
use tokio::sync::{Notify, watch};

/// How long a new answer waits for the previous one of its conversation to stop and be saved.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// An answer being written, that the user may stop.
pub struct Answer {
    project_id: Ulid,
    user_id: u64,
    cancelled: AtomicBool,
    cancel: Notify,
    finished: watch::Sender<bool>,
}

impl Answer {
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Wait until the user stops the answer.
    pub async fn cancelled(&self) {
        if !self.is_cancelled() {
            self.cancel.notified().await;
        }
    }

    /// Stop the answer: it keeps what was written until then.
    pub fn stop(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancel.notify_one();
    }
}

#[derive(Default)]
pub struct Answers {
    running: Mutex<HashMap<Uuid, Arc<Answer>>>,
}

#[singleton]
async fn answers() -> laravel::Result<Answers> {
    Ok(Answers::default())
}

impl Answers {
    /// Follow a new answer of the conversation. An answer still being written there is stopped first, and waited for
    /// until it is saved, so the messages stay in the order they were written.
    pub async fn start(self: &Arc<Self>, conversation_id: Uuid, project_id: Ulid, user_id: u64) -> Running {
        self.stop(conversation_id).await;

        let answer = Arc::new(Answer {
            project_id,
            user_id,
            cancelled: AtomicBool::new(false),
            cancel: Notify::new(),
            finished: watch::Sender::new(false),
        });

        if let Ok(mut running) = self.running.lock() {
            running.insert(conversation_id, Arc::clone(&answer));
        }

        Running {
            answers: Arc::clone(self),
            conversation_id,
            answer,
        }
    }

    /// Stop the answer being written in the conversation: it keeps what was written until then.
    pub fn cancel(&self, conversation_id: Uuid) {
        if let Some(answer) = self.find(conversation_id) {
            answer.stop();
        }
    }

    /// Stop the answer being written in the conversation and wait until it is saved, before the conversation is put
    /// away or deleted.
    pub async fn stop(&self, conversation_id: Uuid) {
        if let Some(answer) = self.find(conversation_id) {
            answer.stop();

            let mut finished = answer.finished.subscribe();
            let _ = tokio::time::timeout(STOP_TIMEOUT, finished.wait_for(|finished| *finished)).await;
        }
    }

    /// Stop the answers the user is waiting for in the project, when they leave it.
    pub fn cancel_in_project(&self, project_id: Ulid, user_id: u64) {
        let Ok(running) = self.running.lock() else {
            return;
        };

        running
            .values()
            .filter(|answer| answer.project_id == project_id && answer.user_id == user_id)
            .for_each(|answer| answer.stop());
    }

    fn find(&self, conversation_id: Uuid) -> Option<Arc<Answer>> {
        self.running.lock().ok()?.get(&conversation_id).cloned()
    }
}

/// An answer being written, forgotten once it ends, however it ends.
pub struct Running {
    answers: Arc<Answers>,
    conversation_id: Uuid,
    pub answer: Arc<Answer>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut running) = self.answers.running.lock()
            && running
                .get(&self.conversation_id)
                .is_some_and(|answer| Arc::ptr_eq(answer, &self.answer))
        {
            running.remove(&self.conversation_id);
        }

        self.answer.finished.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use laravel::str::{ulid, uuid7};

    use super::*;

    #[tokio::test]
    async fn a_new_answer_stops_the_previous_one_of_its_conversation_and_waits_for_it() {
        let answers = Arc::new(Answers::default());
        let conversation = uuid7();
        let project = ulid();
        let first = answers.start(conversation, project, 1).await;
        let first_answer = Arc::clone(&first.answer);

        let second = tokio::spawn({
            let answers = Arc::clone(&answers);
            async move { answers.start(conversation, project, 1).await }
        });

        first_answer.cancelled().await;
        assert!(!second.is_finished());

        drop(first);
        let second = second.await.expect("the second answer starts");

        assert!(!second.answer.is_cancelled());
        assert!(
            answers
                .find(conversation)
                .is_some_and(|answer| Arc::ptr_eq(&answer, &second.answer))
        );
    }

    #[tokio::test]
    async fn leaving_a_project_stops_only_the_answers_of_the_user_there() {
        let answers = Arc::new(Answers::default());
        let project = ulid();
        let mine = answers.start(uuid7(), project, 1).await;
        let other_user = answers.start(uuid7(), project, 2).await;
        let other_project = answers.start(uuid7(), ulid(), 1).await;

        answers.cancel_in_project(project, 1);

        assert!(mine.answer.is_cancelled());
        assert!(!other_user.answer.is_cancelled());
        assert!(!other_project.answer.is_cancelled());
    }
}
