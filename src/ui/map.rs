use super::*;

fn adjuster(id: usize, name: &str, value: u16) -> El {
    let adjust = |delta: i16, glyph: &'static Icon| {
        click(
            el().size(28., 28.)
                .center()
                .radius(7.)
                .border(1., c(LIGHT))
                .fill(c(PAPER))
                .child(ic(glyph, 14., SUB)),
            format!("qty-{id}-{delta}"),
            format!("{name} 한 권 {}", if delta < 0 { "빼기" } else { "더하기" }),
            move |s| s.vary(id, delta),
        )
    };
    row()
        .gap(9.)
        .items_center()
        .child(t(name, 13., 580., SUB))
        .child(adjust(-1, &MINUS))
        .child(
            row()
                .w(45.)
                .center()
                .child(t(format!("{value}권"), 15., 690., INK)),
        )
        .child(adjust(1, &PLUS))
}

fn node(stage: Stage, selected: Stage, amount: u16, sub: &str, wide: bool) -> El {
    let current = stage == selected;
    let (graphic, fg, bg) = match stage {
        Stage::Receive => (&BOX, BLUE, FROST),
        Stage::Inspect => (&INSPECT, BLUE, FROST),
        Stage::Ready => (&STACK, TEAL, MINT),
        Stage::Hold => (&PAUSE, OCHRE, HONEY),
        Stage::Reserve => (&CART, TEAL, MINT),
    };
    let node = row()
        .min_h(73.)
        .radius(12.)
        .gap(10.)
        .px(if wide { 16. } else { 12. })
        .py(12.)
        .fill(c(if current { 0xEFFAF5 } else { PAPER }))
        .border(
            if current { 1.9 } else { 1. },
            c(if current { TEAL } else { 0xDCE4E6 }),
        )
        .items_center()
        .child(
            el().size(34., 34.)
                .radius(10.)
                .center()
                .fill(c(bg))
                .child(ic(graphic, 19., fg)),
        )
        .child(
            col()
                .gap(3.)
                .grow(1.)
                .min_w(0.)
                .child(t(stage.name(), 14.5, 660., INK))
                .child(t(sub, 12., 500., SUB).wrap().w_full()),
        )
        .child(t(
            format!("{amount}권"),
            if wide { 21. } else { 18. },
            710.,
            if current { TEAL } else { INK },
        ));
    click(
        node,
        format!("stage-{stage:?}"),
        format!("{} {amount}권, 기준 열기", stage.name()),
        move |s| s.view_stage(stage),
    )
}
fn connector() -> El {
    col()
        .items_center()
        .child(el().w(1.5).h(12.).fill(c(0xA2B8BB)))
        .child(ic(&DOWN, 13., 0x829DA1))
}
fn flow(s: &State, small: bool) -> El {
    let r = s.row();
    let selected = s.stage;
    let intro = row()
        .items_center()
        .gap(9.)
        .child(heading("입고부터 예약까지"))
        .child(space())
        .child(muted("단계를 눌러 기준 확인"));
    let head = col()
        .self_center()
        .w(if small { 275. } else { 316. })
        .child(node(
            Stage::Receive,
            selected,
            s.case.incoming,
            "도서 입고",
            true,
        ))
        .child(connector())
        .child(node(
            Stage::Inspect,
            selected,
            s.case.incoming,
            "정상·파손 분류",
            true,
        ));
    let branch = row()
        .grow(1.)
        .items_center()
        .child(space())
        .child(el().grow(1.).h(1.5).fill(c(0xA2B8BB)));
    let fork = col()
        .w_full()
        .items_center()
        .child(el().w(1.5).h(13.).fill(c(0xA2B8BB)))
        .child(
            row()
                .w_full()
                .child(branch)
                .child(el().w(14.).h(1.5).fill(c(0xA2B8BB)))
                .child(
                    row()
                        .grow(1.)
                        .child(el().grow(1.).h(1.5).fill(c(0xA2B8BB)))
                        .child(space()),
                ),
        );
    let ready = col()
        .grow(1.)
        .min_w(0.)
        .child(connector())
        .child(node(Stage::Ready, selected, r.eligible, "예약 전", false))
        .child(connector())
        .child(node(
            Stage::Reserve,
            selected,
            r.reserved,
            r.status(),
            false,
        ));
    let hold = col()
        .grow(1.)
        .min_w(0.)
        .child(connector())
        .child(node(
            Stage::Hold,
            selected,
            s.case.damaged,
            "예약 제외",
            false,
        ))
        .child(space())
        .child(
            col()
                .gap(5.)
                .radius(11.)
                .fill(c(CANVAS))
                .padding(13.)
                .child(muted("예약 후 가용 잔량"))
                .child(t(format!("{}권", r.left), 20., 700., INK)),
        );
    card()
        .grow(1.)
        .min_w(0.)
        .gap(16.)
        .padding(if small { 15. } else { 21. })
        .child(intro)
        .child(
            col()
                .w_full()
                .child(head)
                .child(fork)
                .child(row().gap(14.).child(ready).child(hold)),
        )
}
pub(super) fn fact(label: &str, value: impl Into<String>, color: u32) -> El {
    row()
        .items_center()
        .justify_between()
        .gap(8.)
        .child(t(label, 13., 500., SUB))
        .child(t(value, 14., 650., color))
}
fn inspector(s: &State, small: bool) -> El {
    let selected = s.stage;
    let r = s.row();
    let partial = s.k().partial;
    let count = s
        .k()
        .entries
        .iter()
        .filter(|e| e.stage == selected && !e.archived)
        .count();
    let title = if selected == Stage::Reserve {
        policy_name(partial)
    } else {
        selected.name()
    };
    let mut panel = card()
        .padding(if small { 16. } else { 21. })
        .w(if small { 261. } else { 307. })
        .gap(13.)
        .child(
            row()
                .items_center()
                .child(pill("적용 기준", TEAL, MINT))
                .child(space())
                .child(muted(selected.name())),
        )
        .child(t(title, 19., 720., INK))
        .child(body(selected.explanation(partial)))
        .child(line());
    if selected == Stage::Reserve {
        panel = panel
            .child(fact("주문 수량", format!("{}권", s.case.order), INK))
            .child(fact(
                "재고 부족",
                format!("{}권", r.shortage),
                if r.shortage > 0 { OCHRE } else { TEAL },
            ))
            .child(fact("미예약 주문", format!("{}권", r.waiting), INK))
            .child(btn(
                "policy-preview",
                "예약 기준 변경 미리보기",
                true,
                State::switch_rule,
            ));
    } else {
        panel = panel
            .child(fact("입고 합계", format!("{}권", s.case.incoming), INK))
            .child(fact("정상 판정", format!("{}권", r.eligible), TEAL))
            .child(fact("파손 판정", format!("{}권", s.case.damaged), OCHRE))
            .child(btn(
                "return-reservation",
                "예약 결과로 이동",
                true,
                |s| s.view_stage(Stage::Reserve),
            ));
    }
    panel
        .child(space())
        .child(line())
        .child(click(
            row()
                .h(34.)
                .gap(8.)
                .items_center()
                .child(ic(&BOOK, 17., TEAL))
                .child(t(format!("관련 지식 {count}건"), 13.5, 630., TEAL))
                .child(space())
                .child(ic(&NEXT, 16., TEAL)),
            "related",
            "관련 지식 관리",
            State::related,
        ))
        .child(click(
            row()
                .h(32.)
                .gap(8.)
                .items_center()
                .child(ic(&SPARK, 17., SOFT))
                .child(t("AI로 설명하기", 13.5, 560., SUB))
                .child(space())
                .child(ic(&NEXT, 16., SOFT)),
            "explain",
            "AI 설명 열기",
            |s| s.go(Page::Assistant),
        ))
}

pub fn overview(s: &State, small: bool) -> El {
    let r = s.row();
    let (tone, tint) = if r.shortage > 0 {
        (OCHRE, HONEY)
    } else {
        (TEAL, MINT)
    };
    let title = if r.waiting == 0 {
        format!("{}권 모두 예약할 수 있어요", r.reserved)
    } else if r.reserved == 0 {
        format!("{}권이 부족해 주문이 대기 중이에요", r.shortage)
    } else {
        format!(
            "{}권을 먼저 예약하고 {}권은 대기합니다",
            r.reserved, r.waiting
        )
    };
    let desc = format!(
        "주문 {}권 중 {}권 예약  ·  검수를 통과한 {}권으로 계산합니다.",
        s.case.order, r.reserved, r.eligible
    );
    let controls = row()
        .w_full()
        .gap(8.)
        .justify_between()
        .items_center()
        .fill(c(PAPER))
        .radius(12.)
        .border(1., c(LIGHT))
        .px(if small { 12. } else { 20. })
        .py(14.)
        .child(adjuster(0, "입고", s.case.incoming))
        .child(adjuster(1, "파손", s.case.damaged))
        .child(adjuster(2, "주문", s.case.order))
        .child(tab("reset-case", "예시로 초기화", false, |s| {
            s.select(0)
        }));
    col()
        .gap(17.)
        .w_full()
        .child(
            row()
                .items_center()
                .gap(10.)
                .child(page_top(&title, &desc).grow(1.))
                .child(pill(r.status(), tone, tint)),
        )
        .child(controls)
        .child(
            row()
                .gap(17.)
                .w_full()
                .child(flow(s, small))
                .child(inspector(s, small)),
        )
        .child(
            row()
                .gap(7.)
                .items_center()
                .child(ic(&CHECK, 16., TEAL))
                .child(t(
                    format!(
                        "수량 일치   ·   입고 {}  =  가용 잔량 {}  +  예약 {}  +  파손 {}",
                        s.case.incoming, r.left, r.reserved, s.case.damaged
                    ),
                    12.5,
                    540.,
                    SUB,
                ))
                .child(space())
                .child(tab("show-cases", "다른 사례 보기", false, |s| {
                    s.go(Page::Checks)
                })),
        )
}
