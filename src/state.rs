use crate::model::*;
use crate::store;
use rune::TextEdit;
use std::path::PathBuf;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Page {
    Map,
    Library,
    Checks,
    History,
    Share,
    Assistant,
    Editor,
    Review,
}

impl Page {
    pub fn label(self) -> &'static str {
        match self {
            Self::Map => "업무 지도",
            Self::Library => "지식 관리",
            Self::Checks => "사례 검증",
            Self::History => "변경 이력",
            Self::Share => "개발 인계",
            Self::Assistant => "AI 설명",
            Self::Editor => "지식 편집",
            Self::Review => "변경 검토",
        }
    }
}

pub struct Form {
    pub edit_id: Option<u64>,
    pub title: TextEdit,
    pub body: TextEdit,
    pub stage: Stage,
    pub question: bool,
}

pub struct Draft {
    pub data: Knowledge,
    pub reason: String,
    pub origin: Page,
    pub note: Option<u64>,
}

pub struct State {
    pub ai: crate::assistant::Assistant,
    pub page: Page,
    pub stage: Stage,
    pub case: Case,
    pub book: Book,
    pub search: TextEdit,
    pub archived: bool,
    pub stage_only: bool,
    pub form: Option<Form>,
    pub draft: Option<Draft>,
    pub message: Option<(String, bool)>,
    dir: Option<PathBuf>,
    exists: bool,
    pub read_error: Option<String>,
}

impl State {
    pub fn load() -> Self {
        let mut state = Self::sample();
        state.dir = store::folder();
        match state.dir.as_ref() {
            Some(folder) => match store::read(folder) {
                Ok(Some(book)) => {
                    state.book = book;
                    state.exists = true;
                }
                Ok(None) => {}
                Err(e) => state.read_error = Some(e),
            },
            None => state.read_error = Some("저장 위치를 찾을 수 없어 예시만 표시합니다.".into()),
        }
        state
    }

    pub fn sample() -> Self {
        Self {
            ai: Default::default(),
            page: Page::Map,
            stage: Stage::Reserve,
            case: Case::EXAMPLE,
            book: Book::default(),
            search: TextEdit::new(""),
            archived: false,
            stage_only: false,
            form: None,
            draft: None,
            message: None,
            dir: None,
            exists: false,
            read_error: None,
        }
    }

    pub fn k(&self) -> &Knowledge {
        self.book.current()
    }
    pub fn row(&self) -> ResultRow {
        self.case.result(self.k().partial)
    }
    pub fn notify(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
    }
    pub fn warn(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), true));
    }

    pub fn go(&mut self, page: Page) {
        if matches!(self.page, Page::Review | Page::Editor) {
            self.warn("작성 중인 내용을 먼저 저장하거나 취소해 주세요.");
            return;
        }
        self.message = None;
        if page == Page::Library {
            self.filter(false, false);
        }
        self.page = page;
    }

    pub fn filter(&mut self, archived: bool, stage_only: bool) {
        self.search = TextEdit::new("");
        self.archived = archived;
        self.stage_only = stage_only;
    }
    pub fn related(&mut self) {
        self.go(Page::Library);
        self.filter(false, true);
    }
    pub fn view_stage(&mut self, stage: Stage) {
        self.stage = stage;
        self.go(Page::Map);
    }
    pub fn select(&mut self, idx: usize) {
        self.case = EXAMPLES[idx].case;
        self.view_stage(Stage::Reserve);
    }
    pub fn vary(&mut self, kind: usize, delta: i16) {
        let mut c = self.case;
        let field = match kind {
            0 => &mut c.incoming,
            1 => &mut c.damaged,
            _ => &mut c.order,
        };
        if let Some(n) = field.checked_add_signed(delta).filter(|n| *n <= 999) {
            *field = n;
            if c.run(false).is_ok() {
                self.case = c;
                self.message = None;
                return;
            }
        }
        self.warn("입고와 주문은 1~999권, 파손은 0권부터 입고 수량까지만 가능합니다.");
    }
    pub fn edit(&mut self, entry: Option<Entry>) {
        self.form = Some(Form {
            edit_id: entry.as_ref().map(|n| n.id),
            title: TextEdit::new(entry.as_ref().map(|n| n.title.as_str()).unwrap_or("")),
            body: TextEdit::new(entry.as_ref().map(|n| n.body.as_str()).unwrap_or("")),
            stage: entry.as_ref().map(|n| n.stage).unwrap_or(self.stage),
            question: entry.is_some_and(|n| n.question),
        });
        self.page = Page::Editor;
        self.message = None;
    }
    pub fn preview_note(&mut self) {
        let f = self.form.as_ref().unwrap();
        let id = match f.edit_id.map(Ok).unwrap_or_else(|| self.book.next_id()) {
            Ok(i) => i,
            Err(e) => return self.warn(e),
        };
        let n = Entry {
            id,
            title: f.title.text.trim().into(),
            body: f.body.text.trim().into(),
            stage: f.stage,
            question: f.question,
            archived: false,
        };
        let mut data = self.k().clone();
        let reason = if let Some(old) = data.entries.iter_mut().find(|e| e.id == id) {
            *old = n;
            "지식 수정"
        } else {
            data.entries.push(n);
            "지식 추가"
        };
        self.preview(data, reason.into(), Some(id));
    }
    pub fn flip_archive(&mut self, id: u64) {
        let mut data = self.k().clone();
        if let Some(n) = data.entries.iter_mut().find(|n| n.id == id) {
            n.archived = !n.archived;
            let reason = if n.archived {
                "지식 보관"
            } else {
                "보관 해제"
            };
            self.preview(data, reason.into(), Some(id));
        }
    }
    pub fn switch_rule(&mut self) {
        let mut data = self.k().clone();
        data.partial = !data.partial;
        let why = format!("예약 기준 변경 · {}", policy_name(data.partial));
        self.preview(data, why, None);
    }
    pub fn restore(&mut self, i: usize) {
        let prev = self.book.revisions[i].knowledge.clone();
        self.preview(prev, format!("{}판 전체 복원", i + 1), None);
    }
    fn preview(&mut self, data: Knowledge, reason: String, note: Option<u64>) {
        if let Err(error) = data.check() {
            self.warn(error);
            return;
        }
        if data == *self.k() {
            self.warn("현재 판과 같은 내용입니다.");
            return;
        }
        self.draft = Some(Draft {
            data,
            reason,
            origin: self.page,
            note,
        });
        self.page = Page::Review;
        self.message = None;
    }
    pub fn cancel(&mut self) {
        if let Some(d) = self.draft.take() {
            self.page = d.origin;
        } else if self.form.take().is_some() {
            self.page = Page::Library;
        }
        self.message = None;
    }
    pub fn save(&mut self) {
        if let Some(e) = self.read_error.clone() {
            self.warn(e);
            return;
        }
        let Some(d) = self.draft.as_ref() else { return };
        let updated = match self.book.append(d.data.clone(), d.reason.clone()) {
            Ok(u) => u,
            Err(err) => {
                self.warn(err);
                return;
            }
        };
        if let Some(folder) = &self.dir {
            if let Err(err) = store::record(folder, &self.book, self.exists, &updated) {
                self.warn(err);
                return;
            }
            self.exists = true;
        }
        let note = d.note;
        self.book = updated;
        self.form = None;
        self.draft = None;
        if let Some(id) = note {
            let n = self.k().entries.iter().find(|n| n.id == id).unwrap();
            let (stage, archived) = (n.stage, n.archived);
            self.stage = stage;
            self.page = Page::Library;
            self.filter(archived, false);
        } else {
            self.page = Page::Map;
            self.stage = Stage::Reserve;
        }
        let how = if self.dir.is_some() {
            "이 Mac에 저장했습니다."
        } else {
            "임시 세션에 반영했습니다."
        };
        self.notify(format!(
            "{}판을 {how}  검증 {}/{} 통과",
            self.book.version(),
            EXAMPLES.len(),
            EXAMPLES.len()
        ));
    }
    pub fn handoff(&self) -> String {
        let mut out = format!(
            "# 파도책방 · 예약 기준 {}판\n\n{}\n{}\n\n{}\n\n## 검증 사례\n",
            self.book.version(),
            policy_name(self.k().partial),
            Stage::Reserve.explanation(self.k().partial),
            self.case.summary(self.k().partial)
        );
        for e in EXAMPLES {
            let p = self.k().partial;
            out.push_str(&format!(
                "- {} · {} → 기대 예약 {}권 / {}\n",
                e.name,
                e.case.summary(p).lines().next().unwrap(),
                e.expected(p),
                if e.passes(p) { "일치" } else { "불일치" }
            ));
        }
        out.push_str("\n## 열어 둔 질문\n");
        let pending: Vec<_> = self
            .k()
            .entries
            .iter()
            .filter(|n| n.question && !n.archived)
            .collect();
        if pending.is_empty() {
            out.push_str("없음\n");
        }
        for n in pending {
            out.push_str(&format!("- [{}] {}\n", n.stage.name(), n.title));
        }
        out.push_str(
            "\n가상 데이터의 모델 검증입니다. 실제 서비스 적용 여부는 확인하지 않았습니다.",
        );
        out
    }
}
