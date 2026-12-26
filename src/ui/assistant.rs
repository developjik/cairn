use super::*;
use crate::pi::{PROVIDERS, VERSION, login};

fn connection(s: &State, i: usize) -> El {
    let (name, id) = PROVIDERS[i];
    let ch = &s.ai.channels[i];
    let mut top = row()
        .gap(8.)
        .items_center()
        .child(t(name, 15.5, 680., INK))
        .child(muted(id))
        .child(space());
    if ch.busy() {
        top = top.child(pill("진행 중", BLUE, FROST)).child(btn(
            format!("stop-{i}"),
            "취소",
            false,
            move |s| s.ai.channels[i].stop(),
        ));
    } else {
        if let Some(cmd) = login(id) {
            top = top.child(
                row()
                    .h(34.)
                    .items_center()
                    .gap(5.)
                    .px(8.)
                    .radius(7.)
                    .key(format!("login-{i}"))
                    .label(format!("{name} 앱 전용 로그인 명령 복사"))
                    .role("button")
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .hover(c(CANVAS))
                    .child(ic(&COPY, 15., SUB))
                    .child(t("로그인 명령 복사", 13., 580., SUB))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        tx.copy(cmd.clone());
                        s.notify("터미널에서 복사한 명령을 실행해 해당 구독으로 로그인하세요.");
                    }),
            );
        }
        top = top.child(btn(
            format!("probe-{i}"),
            "모델 조회",
            false,
            move |s| s.probe(i),
        ));
    }
    let mut panel = col().gap(9.).child(top);
    if let Some(model) = ch.model() {
        let mut r = row()
            .gap(8.)
            .items_center()
            .child(t(model, 13., 580., TEAL).grow(1.).truncate());
        if !ch.busy() {
            if ch.models.len() > 1 {
                r = r.child(tab(
                    format!("cycle-{i}"),
                    &format!("다음 모델  {}/{}", ch.picked + 1, ch.models.len()),
                    false,
                    move |s| s.ai.channels[i].cycle(),
                ));
            }
            r = r.child(tab(
                format!("include-{i}"),
                if ch.included { "선택됨" } else { "선택" },
                ch.included,
                move |s| {
                    let channel = &mut s.ai.channels[i];
                    channel.included = !channel.included;
                },
            ));
        }
        panel = panel.child(r);
    }
    if let Some(e) = &ch.failure {
        panel = panel.child(t(e.clone(), 13., 550., CORAL).wrap().w_full());
    }
    if let Some(answer) = &ch.answer {
        if ch.sent.as_deref() == Some(&s.prompt()) {
            panel = panel.child(
                col()
                    .padding(13.)
                    .radius(9.)
                    .gap(8.)
                    .fill(c(CANVAS))
                    .child(muted(format!("{name} · AI 설명 · 원본과 대조 필요")))
                    .child(body(answer.clone())),
            );
        } else {
            panel = panel.child(body(
                "다른 판 또는 다른 입력에 대한 답변입니다. 현재 사례와 분리했습니다.",
            ));
        }
    }
    panel
}

pub fn panel(s: &State) -> El {
    let mut controls=card().gap(12.).child(row().gap(9.).items_center().child(heading("구독 연결"))
        .child(space()).child(pill(format!("Pi {VERSION} · 계정 로그인만"),TEAL,MINT)))
        .child(body("전용 로그인 명령을 복사해 터미널에서 먼저 실행하세요. 모델 조회 후 원하는 연결을 고르면 같은 질문을 각각 독립적으로 보냅니다."));
    for i in 0..PROVIDERS.len() {
        controls = controls.child(line()).child(connection(s, i));
    }
    let selected =
        s.ai.channels
            .iter()
            .filter(|c| c.included && c.model().is_some())
            .count();
    let busy = s.ai.channels.iter().any(|c| c.busy());
    let mut footer = row().items_center().gap(12.).child(
        t(
            "구독 한도가 사용될 수 있습니다. 메모와 파일은 보내지 않습니다.",
            13.,
            530.,
            SUB,
        )
        .wrap()
        .grow(1.),
    );
    if selected > 0 && !busy {
        footer = footer.child(btn(
            "send",
            &format!("선택한 {selected}곳에 보내기"),
            true,
            State::ask,
        ));
    } else {
        footer = footer.child(pill(
            if busy {
                "진행 중"
            } else {
                "연결 선택 전"
            },
            SUB,
            CANVAS,
        ));
    }
    col()
        .gap(15.)
        .w_full()
        .child(page_top(
            "AI 설명",
            "설명은 선택 사항입니다. 로그인하지 않아도 모든 지식 편집과 검증을 사용할 수 있습니다.",
        ))
        .child(controls)
        .child(
            card()
                .child(heading("전송할 질문과 수량"))
                .child(body(s.prompt()))
                .child(line())
                .child(footer),
        )
}
