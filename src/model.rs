//! The example is a fictional bookstore. Values are copies of one title, never live stock.
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    Receive,
    Inspect,
    Ready,
    Hold,
    Reserve,
}

impl Stage {
    pub const ALL: [Stage; 5] = [
        Self::Receive,
        Self::Inspect,
        Self::Ready,
        Self::Hold,
        Self::Reserve,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Receive => "입고",
            Self::Inspect => "검수",
            Self::Ready => "판매 가능",
            Self::Hold => "파손 격리",
            Self::Reserve => "주문 예약",
        }
    }

    pub fn explanation(self, partial: bool) -> &'static str {
        match self {
            Self::Receive => {
                "들어온 책을 먼저 셉니다. 아직 검수를 마치지 않아 주문에 바로 배정하지 않습니다."
            }
            Self::Inspect => {
                "파손된 책과 판매할 수 있는 책을 분리합니다. 양쪽의 합은 입고 수량과 같아야 합니다."
            }
            Self::Ready => {
                "검수를 통과한 책만 예약 대상에 포함합니다. 예약한 책을 뺀 나머지가 가용 잔량입니다."
            }
            Self::Hold => {
                "파손된 책은 별도로 보관합니다. 실물은 남아 있지만 주문에는 배정하지 않습니다."
            }
            Self::Reserve if partial => {
                "수량이 부족하면 가능한 만큼 먼저 예약합니다. 나머지는 미예약으로 남깁니다."
            }
            Self::Reserve => {
                "주문 수량을 모두 채울 수 있을 때만 예약합니다. 한 권이라도 부족하면 전량을 대기합니다."
            }
        }
    }
}

pub fn policy_name(partial: bool) -> &'static str {
    if partial {
        "부분 예약 허용"
    } else {
        "전량 예약만 허용"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Case {
    pub incoming: u16,
    pub damaged: u16,
    pub order: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultRow {
    pub eligible: u16,
    pub reserved: u16,
    pub left: u16,
    pub shortage: u16,
    pub waiting: u16,
}

impl Case {
    pub const EXAMPLE: Self = Self {
        incoming: 40,
        damaged: 3,
        order: 38,
    };

    pub fn run(self, partial: bool) -> Result<ResultRow, &'static str> {
        if self.incoming == 0 || self.order == 0 {
            return Err("입고와 주문은 1권 이상이어야 합니다.");
        }
        let eligible = self
            .incoming
            .checked_sub(self.damaged)
            .ok_or("파손 수량이 입고 수량을 넘었습니다.")?;
        let reserved = if partial || eligible >= self.order {
            eligible.min(self.order)
        } else {
            0
        };
        Ok(ResultRow {
            eligible,
            reserved,
            left: eligible - reserved,
            shortage: self.order.saturating_sub(eligible),
            waiting: self.order - reserved,
        })
    }

    pub fn result(self, partial: bool) -> ResultRow {
        self.run(partial)
            .expect("only validated inputs enter the workspace")
    }

    pub fn summary(self, partial: bool) -> String {
        let r = self.result(partial);
        format!(
            "입고 {}권 · 파손 {}권 · 주문 {}권\n예약 {}권 · 가용 잔량 {}권 · 미예약 {}권",
            self.incoming, self.damaged, self.order, r.reserved, r.left, r.waiting
        )
    }
}

impl ResultRow {
    pub fn status(self) -> &'static str {
        match (self.reserved, self.waiting) {
            (_, 0) => "전량 예약",
            (0, _) => "예약 대기",
            _ => "부분 예약",
        }
    }
}

pub struct Example {
    pub name: &'static str,
    pub case: Case,
    // Reviewed expectations. Do not derive them from the operation under test.
    expected: [u16; 2],
}

impl Example {
    pub fn expected(&self, partial: bool) -> u16 {
        self.expected[partial as usize]
    }
    pub fn passes(&self, partial: bool) -> bool {
        let c = self.case;
        c.run(partial).is_ok_and(|r| {
            r.reserved == self.expected(partial)
                && r.reserved + r.waiting == c.order
                && r.left + r.reserved + c.damaged == c.incoming
        })
    }
}

pub const EXAMPLES: [Example; 5] = [
    Example {
        name: "한 권 부족",
        case: Case::EXAMPLE,
        expected: [0, 37],
    },
    Example {
        name: "정확히 일치",
        case: Case {
            incoming: 40,
            damaged: 3,
            order: 37,
        },
        expected: [37, 37],
    },
    Example {
        name: "재고 여유",
        case: Case {
            incoming: 40,
            damaged: 0,
            order: 12,
        },
        expected: [12, 12],
    },
    Example {
        name: "전량 파손",
        case: Case {
            incoming: 9,
            damaged: 9,
            order: 2,
        },
        expected: [0, 0],
    },
    Example {
        name: "한 권만 남음",
        case: Case {
            incoming: 8,
            damaged: 7,
            order: 6,
        },
        expected: [0, 1],
    },
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: u64,
    pub stage: Stage,
    pub question: bool,
    pub title: String,
    pub body: String,
    pub archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Knowledge {
    pub partial: bool,
    pub entries: Vec<Entry>,
}

impl Knowledge {
    pub fn check(&self) -> Result<(), &'static str> {
        let mut ids = std::collections::BTreeSet::new();
        for n in &self.entries {
            if n.id == 0 || !ids.insert(n.id) {
                return Err("지식 번호를 확인해 주세요.");
            }
            if n.title.trim().is_empty()
                || n.title.chars().count() > 60
                || n.title.contains(['\n', '\r'])
            {
                return Err("제목을 한 줄로 1~60자 안에 입력하세요.");
            }
            if n.body.trim().is_empty() || n.body.chars().count() > 2000 {
                return Err("내용을 1~2,000자 안에 입력하세요.");
            }
        }
        if !EXAMPLES.iter().all(|e| e.passes(self.partial)) {
            return Err("예약 사례 검증에 실패했습니다.");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub why: String,
    pub at: u64,
    pub knowledge: Knowledge,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    schema: u8,
    pub revisions: Vec<Revision>,
}

impl Default for Book {
    fn default() -> Self {
        let entries = [
            (
                Stage::Reserve,
                false,
                "예약 가능 수량",
                "검수 후 정상 판정을 받은 책만 주문 예약에 사용한다.",
            ),
            (
                Stage::Hold,
                false,
                "파손된 책의 위치",
                "찢어진 책은 반품 여부가 정해질 때까지 별도 선반에 둔다.",
            ),
            (
                Stage::Reserve,
                true,
                "부족한 책은 언제 다시 확인할까?",
                "다음 입고 직후에 미예약 주문을 다시 검토할지 논의한다.",
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (stage, question, title, body))| Entry {
            id: i as u64 + 1,
            stage,
            question,
            title: title.into(),
            body: body.into(),
            archived: false,
        })
        .collect();
        Self {
            schema: 1,
            revisions: vec![Revision {
                why: "파도책방 예시 시작".into(),
                at: 0,
                knowledge: Knowledge {
                    partial: false,
                    entries,
                },
            }],
        }
    }
}

impl Book {
    pub fn current(&self) -> &Knowledge {
        &self.revisions.last().expect("validated history").knowledge
    }
    pub fn version(&self) -> usize {
        self.revisions.len()
    }
    pub fn next_id(&self) -> Result<u64, &'static str> {
        self.revisions
            .iter()
            .flat_map(|r| &r.knowledge.entries)
            .map(|e| e.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("새 번호를 만들 수 없습니다.")
    }
    pub fn check(&self) -> Result<(), &'static str> {
        if self.schema != 1 || self.revisions.is_empty() {
            return Err("지원하지 않는 형식이거나 이력이 비어 있습니다.");
        }
        for rev in &self.revisions {
            rev.knowledge.check()?;
        }
        Ok(())
    }
    pub fn append(&self, next: Knowledge, why: String) -> Result<Self, &'static str> {
        next.check()?;
        if next == *self.current() {
            return Err("현재 판과 같습니다. 바뀐 내용이 없습니다.");
        }
        if why.trim().is_empty() {
            return Err("변경 이유가 필요합니다.");
        }
        let mut updated = self.clone();
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        updated.revisions.push(Revision {
            why,
            at,
            knowledge: next,
        });
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortage_is_not_unfilled_order() {
        let c = Case::EXAMPLE;
        assert_eq!(
            c.result(false),
            ResultRow {
                eligible: 37,
                reserved: 0,
                left: 37,
                shortage: 1,
                waiting: 38
            }
        );
        assert_eq!(
            c.result(true),
            ResultRow {
                eligible: 37,
                reserved: 37,
                left: 0,
                shortage: 1,
                waiting: 1
            }
        );
        assert!(
            Case {
                incoming: 1,
                damaged: 2,
                order: 3
            }
            .run(false)
            .is_err()
        );
        assert!(Case { order: 0, ..c }.run(true).is_err());
    }
    #[test]
    fn quantities_are_conserved_for_both_policies() {
        for incoming in 1..=40 {
            for damaged in 0..=incoming {
                for order in 1..=45 {
                    for partial in [false, true] {
                        let r = Case {
                            incoming,
                            damaged,
                            order,
                        }
                        .result(partial);
                        assert_eq!(r.left + r.reserved + damaged, incoming);
                        assert_eq!(r.waiting + r.reserved, order);
                        assert_eq!(r.shortage, order.saturating_sub(incoming - damaged));
                        if partial {
                            assert_eq!(r.waiting, r.shortage);
                        } else {
                            assert_eq!(r.waiting > 0, r.shortage > 0);
                            assert!(r.waiting == 0 || r.reserved == 0);
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn restore_adds_history_and_does_not_reuse_numbers() {
        let original = Book::default();
        let mut k = original.current().clone();
        let mut n = k.entries[0].clone();
        n.id = original.next_id().unwrap();
        k.entries.push(n);
        let second = original.append(k, "추가".into()).unwrap();
        let restored = second
            .append(original.current().clone(), "복원".into())
            .unwrap();
        assert_eq!(restored.version(), 3);
        assert_eq!(restored.current(), original.current());
        assert_eq!(restored.next_id().unwrap(), 5);
        assert!(
            restored
                .append(restored.current().clone(), "중복".into())
                .is_err()
        );
    }
}
