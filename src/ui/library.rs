use super::map::fact;
use super::*;

fn note_card(n: &Entry) -> El {
    let (id, stage) = (n.id, n.stage);
    let kind = if n.question {
        pill("질문", OCHRE, HONEY)
    } else {
        pill("메모", BLUE, FROST)
    };
    let mut actions = row()
        .gap(8.)
        .items_center()
        .child(tab(
            format!("note-map-{id}"),
            n.stage.name(),
            true,
            move |s| s.view_stage(stage),
        ))
        .child(kind)
        .child(muted(format!("#{id:03}")))
        .child(space());
    if !n.archived {
        actions = actions.child(tab(format!("edit-{id}"), "편집", false, move |s| {
            if let Some(entry) = s.k().entries.iter().find(|n| n.id == id).cloned() {
                s.edit(Some(entry));
            }
        }));
    }
    actions = actions.child(tab(
        format!("archive-{id}"),
        if n.archived {
            "보관 해제"
        } else {
            "보관"
        },
        false,
        move |s| s.flip_archive(id),
    ));
    card()
        .gap(9.)
        .child(actions)
        .child(heading(n.title.clone()).wrap().w_full())
        .child(body(n.body.clone()))
}

pub fn list(s: &State) -> El {
    let scope = if s.stage_only {
        format!("{} 단계와 연결된 내용", s.stage.name())
    } else if s.archived {
        "보관한 메모와 질문".into()
    } else {
        "지도와 연결된 메모와 질문".into()
    };
    let query = s.search.text.trim().to_lowercase();
    let entries: Vec<_> = s
        .k()
        .entries
        .iter()
        .filter(|n| {
            n.archived == s.archived
                && (!s.stage_only || n.stage == s.stage)
                && (query.is_empty()
                    || format!("{} {} {}", n.stage.name(), n.title, n.body)
                        .to_lowercase()
                        .contains(&query))
        })
        .collect();
    let mut list = col()
        .w_full()
        .gap(14.)
        .child(
            row()
                .items_center()
                .child(page_top("지식 관리", &scope).grow(1.))
                .child(btn("create", "지식 추가", true, |s| s.edit(None))),
        )
        .child(
            row()
                .items_center()
                .gap(8.)
                .child(tab(
                    "show-all",
                    "전체",
                    !s.archived && !s.stage_only,
                    |s| s.filter(false, false),
                ))
                .child(tab("show-stage", s.stage.name(), s.stage_only, |s| {
                    s.filter(false, true)
                }))
                .child(tab("show-archive", "보관함", s.archived, |s| {
                    s.filter(true, false)
                }))
                .child(space())
                .child(
                    field(
                        "search",
                        "단계, 제목, 내용으로 검색",
                        |s| &mut s.search,
                        &s.search,
                        false,
                    )
                    .w(290.),
                ),
        );
    let rule = policy_name(s.k().partial);
    if !s.archived
        && (!s.stage_only || s.stage == Stage::Reserve)
        && format!(
            "주문 예약 {rule} {}",
            Stage::Reserve.explanation(s.k().partial)
        )
        .contains(&query)
    {
        list = list.child(
            card()
                .gap(9.)
                .child(
                    row()
                        .gap(10.)
                        .items_center()
                        .child(pill("계산 규칙", TEAL, MINT))
                        .child(t(rule, 16., 660., INK))
                        .child(space())
                        .child(btn(
                            "policy-preview",
                            "변경 검토",
                            false,
                            State::switch_rule,
                        )),
                )
                .child(body(Stage::Reserve.explanation(s.k().partial))),
        );
    }
    list = list.child(muted(format!("메모와 질문  {}건", entries.len())));
    if entries.is_empty() {
        list = list.child(card().child(body(if s.archived {
            "보관한 항목이 없습니다."
        } else {
            "일치하는 메모나 질문이 없습니다. 검색 범위를 바꾸거나 새 지식을 추가하세요."
        })));
    }
    for entry in entries.into_iter().rev() {
        list = list.child(note_card(entry));
    }
    list
}

pub fn editor(s: &State) -> El {
    let f = s.form.as_ref().expect("editor state");
    let mut stages = row().gap(7.);
    for stage in Stage::ALL {
        stages = stages.child(tab(
            format!("at-{stage:?}"),
            stage.name(),
            stage == f.stage,
            move |s| s.form.as_mut().unwrap().stage = stage,
        ));
    }
    col()
        .w_full()
        .gap(17.)
        .child(page_top(
            if f.edit_id.is_some() {
                "지식 편집"
            } else {
                "새 지식 추가"
            },
            "이 단계에 연결할 메모나 질문을 작성하세요. 메모를 바꿔도 수량은 달라지지 않습니다.",
        ))
        .child(
            card()
                .gap(14.)
                .child(heading("지도에서 연결할 단계"))
                .child(stages)
                .child(line())
                .child(
                    row()
                        .gap(8.)
                        .items_center()
                        .child(tab("memo", "메모", !f.question, |s| {
                            s.form.as_mut().unwrap().question = false
                        }))
                        .child(tab("question", "질문", f.question, |s| {
                            s.form.as_mut().unwrap().question = true
                        })),
                )
                .child(
                    row()
                        .justify_between()
                        .child(muted("제목"))
                        .child(muted(format!("{} / 60", f.title.text.chars().count()))),
                )
                .child(
                    field(
                        "title",
                        "짧은 제목을 입력하세요",
                        |s| &mut s.form.as_mut().unwrap().title,
                        &f.title,
                        false,
                    )
                    .w_full(),
                )
                .child(
                    row()
                        .justify_between()
                        .child(muted("내용"))
                        .child(muted(format!("{} / 2,000", f.body.text.chars().count()))),
                )
                .child(
                    field(
                        "body",
                        "확인한 사실, 출처 또는 확인할 점을 적어주세요",
                        |s| &mut s.form.as_mut().unwrap().body,
                        &f.body,
                        true,
                    )
                    .w_full(),
                ),
        )
        .child(
            row()
                .gap(9.)
                .justify_end()
                .child(btn("cancel-edit", "취소", false, State::cancel))
                .child(btn(
                    "preview-edit",
                    "변경 내용 확인",
                    true,
                    State::preview_note,
                )),
        )
}

fn comparison(s: &State, data: &Knowledge, proposed: bool) -> El {
    let r = s.case.result(data.partial);
    let (bg, fg) = if proposed {
        (MINT, TEAL)
    } else {
        (CANVAS, SUB)
    };
    col()
        .grow(1.)
        .min_w(0.)
        .gap(11.)
        .fill(c(bg))
        .radius(12.)
        .padding(17.)
        .child(t(
            if proposed {
                "변경 후 · 미리보기"
            } else {
                "현재 적용 중"
            },
            13.,
            630.,
            fg,
        ))
        .child(heading(policy_name(data.partial)))
        .child(t(format!("예약 {}권", r.reserved), 25., 730., INK))
        .child(fact("가용 잔량", format!("{}권", r.left), INK))
        .child(fact("미예약 주문", format!("{}권", r.waiting), INK))
        .child(fact("재고 부족", format!("{}권", r.shortage), INK))
}
fn note_preview(name: &str, n: Option<&Entry>) -> El {
    let mut panel = col()
        .grow(1.)
        .min_w(0.)
        .gap(8.)
        .padding(16.)
        .fill(c(CANVAS))
        .radius(10.)
        .child(muted(name));
    if let Some(n) = n {
        panel = panel
            .child(t(
                format!(
                    "{} · {} · {}",
                    n.stage.name(),
                    if n.question { "질문" } else { "메모" },
                    if n.archived {
                        "보관함"
                    } else {
                        "사용 중"
                    }
                ),
                13.,
                630.,
                TEAL,
            ))
            .child(heading(n.title.clone()).wrap().w_full())
            .child(body(n.body.clone()));
    } else {
        panel = panel.child(body("해당 항목 없음"));
    }
    panel
}
pub fn review(s: &State) -> El {
    let draft = s.draft.as_ref().expect("review state");
    let old = s.k();
    let new = &draft.data;
    let mut panel = col().gap(16.).w_full().child(page_top(
        &draft.reason,
        &format!(
            "현재 {}판과 비교 중입니다. 확인을 누르기 전까지 기존 자료는 유지됩니다.",
            s.book.version()
        ),
    ));
    if old.partial != new.partial {
        let mut effects = card()
            .gap(12.)
            .child(heading(format!(
                "{}권 입고  ·  {}권 파손  ·  {}권 주문",
                s.case.incoming, s.case.damaged, s.case.order
            )))
            .child(
                row()
                    .gap(12.)
                    .child(comparison(s, old, false))
                    .child(comparison(s, new, true)),
            )
            .child(line())
            .child(heading("예약 수량이 달라지는 사례"));
        for ex in &EXAMPLES {
            let before = ex.case.result(old.partial).reserved;
            let after = ex.case.result(new.partial).reserved;
            if before != after {
                effects = effects.child(fact(ex.name, format!("{before}권   →   {after}권"), TEAL));
            }
        }
        panel = panel.child(effects);
    }
    let changed: std::collections::BTreeSet<_> = old
        .entries
        .iter()
        .chain(new.entries.iter())
        .map(|n| n.id)
        .collect();
    for id in changed {
        let before = old.entries.iter().find(|n| n.id == id);
        let after = new.entries.iter().find(|n| n.id == id);
        if before != after {
            panel = panel.child(
                card()
                    .gap(10.)
                    .child(heading(format!("지식 #{id:03}")))
                    .child(
                        row()
                            .gap(12.)
                            .child(note_preview("현재", before))
                            .child(note_preview("변경 후", after)),
                    ),
            );
        }
    }
    if old.partial == new.partial {
        panel = panel.child(body("예약 기준과 계산 결과는 그대로 유지됩니다."));
    }
    let mut actions = row()
        .items_center()
        .gap(9.)
        .child(ic(&CHECK, 18., TEAL))
        .child(t(
            format!("검증 사례 {}건 일치", EXAMPLES.len()),
            13.5,
            620.,
            TEAL,
        ))
        .child(space())
        .child(btn(
            "back-from-review",
            if draft.origin == Page::Editor {
                "계속 편집"
            } else {
                "취소"
            },
            false,
            State::cancel,
        ));
    if s.read_error.is_none() {
        actions = actions.child(btn(
            "commit-change",
            &format!("{}판으로 저장", s.book.version() + 1),
            true,
            State::save,
        ));
    }
    panel.child(actions)
}

pub fn checks(s: &State) -> El {
    let partial = s.k().partial;
    let passed = EXAMPLES.iter().filter(|e| e.passes(partial)).count();
    let mut list = card().gap(13.).child(
        row()
            .items_center()
            .child(heading(policy_name(partial)))
            .child(space())
            .child(pill(
                format!("{passed} / {} 통과", EXAMPLES.len()),
                TEAL,
                MINT,
            )),
    );
    for (i, e) in EXAMPLES.iter().enumerate() {
        let case = e.case;
        let result = case.result(partial);
        let passed = e.passes(partial);
        list = list.child(line()).child(
            row()
                .gap(13.)
                .items_center()
                .child(pill(
                    if passed { "일치" } else { "다름" },
                    if passed { TEAL } else { CORAL },
                    if passed { MINT } else { PINK },
                ))
                .child(
                    col()
                        .grow(1.)
                        .gap(5.)
                        .child(t(e.name, 15., 650., INK))
                        .child(muted(format!(
                            "입고 {}  ·  파손 {}  ·  주문 {}",
                            case.incoming, case.damaged, case.order
                        ))),
                )
                .child(col().w(125.).gap(4.).child(muted("기대 예약")).child(t(
                    format!("{}권", e.expected(partial)),
                    15.,
                    620.,
                    SUB,
                )))
                .child(col().w(125.).gap(4.).child(muted("실제 계산")).child(t(
                    format!("{}권", result.reserved),
                    15.,
                    670.,
                    INK,
                )))
                .child(btn(
                    format!("example-{i}"),
                    "지도에서 보기",
                    false,
                    move |s| s.select(i),
                )),
        );
    }
    col()
        .gap(16.)
        .w_full()
        .child(page_top(
            "사례 검증",
            "현재 규칙으로 다시 계산한 값과 미리 정한 기대값을 비교합니다.",
        ))
        .child(list)
        .child(body(
            "모든 사례에서 입고 수량은 가용 잔량, 예약, 파손 수량의 합과 같아야 합니다.",
        ))
}
pub fn history(s: &State) -> El {
    let mut list = col().gap(14.).w_full().child(page_top(
        "변경 이력",
        "복원할 때에는 이전 판의 규칙과 메모 전체를 새 판으로 추가합니다. 기존 이력은 남습니다.",
    ));
    for (i, r) in s.book.revisions.iter().enumerate().rev() {
        let now = i + 1 == s.book.version();
        let mut head = row()
            .items_center()
            .gap(10.)
            .child(pill(
                format!("{}판", i + 1),
                if now { TEAL } else { SUB },
                if now { MINT } else { CANVAS },
            ))
            .child(heading(r.why.clone()).grow(1.).wrap());
        head = if now {
            head.child(muted("현재 판"))
        } else if r.knowledge == *s.k() {
            head.child(muted("현재와 동일"))
        } else {
            head.child(btn(
                format!("restore-{i}"),
                "비교 후 복원",
                false,
                move |s| s.restore(i),
            ))
        };
        let count = r.knowledge.entries.iter().filter(|n| !n.archived).count();
        list = list.child(card().gap(10.).child(head).child(body(format!(
            "{}   ·   메모와 질문 {count}건 사용 중",
            policy_name(r.knowledge.partial)
        ))));
    }
    list
}

pub fn share(s: &State) -> El {
    let action = row()
        .px(14.)
        .h(39.)
        .radius(9.)
        .gap(8.)
        .center()
        .fill(c(TEAL))
        .role("button")
        .label("인계 내용 복사")
        .key("copy-summary")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .child(ic(&COPY, 16., PAPER))
        .child(t("인계 내용 복사", 14., 600., PAPER))
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.copy(s.handoff());
            s.notify("인계 내용을 클립보드에 복사했습니다.");
        });
    col().w_full().gap(15.).child(page_top("개발 인계","현재 판, 검증한 수량과 열린 질문을 한 문서로 전달할 수 있습니다."))
        .child(card().child(row().items_center().child(heading("인계할 내용")).child(space()).child(action)).child(line())
            .child(t(s.handoff(),14.,450.,INK).wrap().w_full()))
        .child(body("복사를 누르면 이 문구만 클립보드에 담습니다. 파일을 업로드하거나 메시지를 보내지 않습니다."))
}
