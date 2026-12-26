//! Keep separate subscriptions and requests independent of the knowledge document.
use crate::{
    pi::{self, Cancel, PROVIDERS, Reply},
    state::State,
};
use rune::{Tx, Waker};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver},
};

type Output = Result<Reply, &'static str>;

#[derive(Default)]
pub struct Channel {
    pub models: Vec<String>,
    pub picked: usize,
    pub included: bool,
    pub failure: Option<String>,
    pub answer: Option<String>,
    pub sent: Option<String>,
    job: Option<(Cancel, Receiver<Output>)>,
}

impl Channel {
    pub fn model(&self) -> Option<&str> {
        self.models.get(self.picked).map(String::as_str)
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn cycle(&mut self) {
        if !self.busy() && !self.models.is_empty() {
            self.picked = (self.picked + 1) % self.models.len();
            self.clear_reply();
        }
    }
    fn clear_reply(&mut self) {
        self.answer = None;
        self.sent = None;
        self.failure = None;
    }
    pub fn stop(&mut self) {
        if let Some((flag, _)) = self.job.take() {
            flag.store(true, Ordering::Relaxed);
            self.failure =
                Some("요청을 취소했습니다. 이미 보낸 요청은 사용량에 포함될 수 있습니다.".into());
        }
    }
    fn start(&mut self, index: usize, prompt: Option<String>, waker: Option<Waker>) {
        if self.busy() {
            return;
        }
        self.clear_reply();
        let selected = match prompt {
            Some(q) => {
                let Some(model) = self.model().map(str::to_string) else {
                    return;
                };
                self.sent = Some(q.clone());
                Some((model, q))
            }
            None => {
                self.models.clear();
                self.included = false;
                self.picked = 0;
                None
            }
        };
        let (tx, rx) = mpsc::channel();
        let flag = Arc::new(AtomicBool::new(false));
        self.job = Some((flag.clone(), rx));
        std::thread::spawn(move || {
            let result = pi::request(index, selected, flag);
            let _ = tx.send(result);
            if let Some(wake) = waker {
                wake();
            }
        });
    }
    fn poll(&mut self) -> bool {
        let Some((_, rx)) = &self.job else {
            return false;
        };
        let output = match rx.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err("연결이 종료됐습니다."),
        };
        self.job = None;
        match output {
            Ok(Reply::Models(models)) => {
                self.models = models;
                self.picked = 0;
            }
            Ok(Reply::Text(answer)) => self.answer = Some(answer),
            Err(e) => self.failure = Some(e.to_string()),
        }
        true
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
pub struct Assistant {
    pub channels: [Channel; PROVIDERS.len()],
    wake: Option<Waker>,
}

pub fn setup(s: &mut State, wake: Waker) {
    s.ai.wake = Some(wake);
}
pub fn poll(s: &mut State, _clock: f64, _tx: &mut Tx) -> bool {
    let mut changed = false;
    for c in &mut s.ai.channels {
        changed |= c.poll();
    }
    changed
}

impl State {
    pub fn prompt(&self) -> String {
        let r = self.row();
        let mut rules = self.stage.explanation(self.k().partial).to_owned();
        if self.stage != crate::model::Stage::Reserve {
            rules.push('\n');
            rules.push_str(crate::model::Stage::Reserve.explanation(self.k().partial));
        }
        format!(
            "가상 서점 사례 {}판을 한국어로 짧게 설명해 주세요. 선택한 단계는 {}입니다.\n{}\n{}\n재고 부족은 {}권입니다. 재고 부족과 미예약 주문량의 관계를 설명하고, 제시한 자료에 없는 규칙은 추측하지 마세요.",
            self.book.version(),
            self.stage.name(),
            rules,
            self.case.summary(self.k().partial),
            r.shortage
        )
    }
    pub fn probe(&mut self, i: usize) {
        self.ai.channels[i].start(i, None, self.ai.wake.clone());
    }
    pub fn ask(&mut self) {
        if self.ai.channels.iter().any(Channel::busy) {
            return;
        }
        let input = self.prompt();
        for (index, ch) in self.ai.channels.iter_mut().enumerate() {
            if ch.included && ch.model().is_some() {
                ch.start(index, Some(input.clone()), self.ai.wake.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompt_includes_only_the_selected_case() {
        let mut s = State::sample();
        let safe = s.prompt();
        s.book.revisions[0].knowledge.entries[0].title = "비공개 메모 제목".into();
        assert_eq!(safe, s.prompt());
        assert!(!safe.contains("비공개"));
        s.select(1);
        assert_ne!(safe, s.prompt());
    }
    #[test]
    fn separate_responses_and_cancelled_work() {
        let mut ai = Assistant::default();
        let mut jobs = vec![];
        for ch in &mut ai.channels {
            let (tx, rx) = mpsc::channel();
            ch.job = Some((Arc::new(AtomicBool::new(false)), rx));
            jobs.push(tx);
        }
        ai.channels[2].stop();
        assert!(jobs[2].send(Ok(Reply::Text("뒤늦은 답변".into()))).is_err());
        jobs[1].send(Err("한도")).unwrap();
        jobs[0].send(Ok(Reply::Text("정상".into()))).unwrap();
        for ch in &mut ai.channels {
            ch.poll();
        }
        assert_eq!(ai.channels[0].answer.as_deref(), Some("정상"));
        assert_eq!(ai.channels[1].failure.as_deref(), Some("한도"));
        assert!(ai.channels[2].answer.is_none());
    }
}
