use crate::model::*;
use crate::state::{Page, State};
use rune::{
    Color, Cursor, Cx, El, Icon, ScrollSpec, TextStyle, Tx, col, el, icon, row, text, text_input,
};
mod assistant;
mod library;
mod map;

const INK: u32 = 0x172A32;
const SUB: u32 = 0x576974;
const SOFT: u32 = 0x647781;
const LIGHT: u32 = 0xE3E9E9;
const PAPER: u32 = 0xFFFFFF;
const CANVAS: u32 = 0xF4F7F7;
const TEAL: u32 = 0x087964;
const MINT: u32 = 0xE2F5ED;
const OCHRE: u32 = 0xA45313;
const HONEY: u32 = 0xFFF0DA;
const BLUE: u32 = 0x305FC0;
const FROST: u32 = 0xEAF1FF;
const NIGHT: u32 = 0x142F35;
const CORAL: u32 = 0xA53D36;
const PINK: u32 = 0xFFECE8;

macro_rules! glyph {
    ($name:ident,$d:literal) => {
        static $name: Icon = Icon{name: stringify!($name),view:24.0,
            body:concat!(r#"<path d=""#,$d,r#"" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round" stroke-linecap="round"/>"#)};
    };
}
glyph!(
    MAP,
    "M3 3h7v6H3ZM14 15h7v6h-7ZM6.5 9v9H14M6.5 12H18V8M15 3h6v5h-6Z"
);
glyph!(BOOK, "M3 4q4-1 9 1q5-2 9-1v15q-4-1-9 1q-5-2-9-1ZM12 5v15");
glyph!(CHECK, "M21 12a9 9 0 1 1-9-9h2M8 11l4 4L21 5");
glyph!(HISTORY, "M3 10a9 9 0 1 1 1 7M3 4v6h6M12 7v5l3 2");
glyph!(HANDOFF, "M15 3H5v18h14V9L15 3ZM14 3v6h5M9 12h6M9 16h5");
glyph!(
    SPARK,
    "M10 4Q9 12 2 13q7 1 8 8q1-7 8-8q-7-1-8-9ZM18 2v6M15 5h6"
);
glyph!(PLUS, "M12 5v14M5 12h14");
glyph!(MINUS, "M5 12h14");
glyph!(NEXT, "M5 12h14M13 6l6 6-6 6");
glyph!(
    BOX,
    "M3 7l9-5 9 5v10l-9 5-9-5ZM3 7l9 5 9-5M12 12v10M7 5l9 5"
);
glyph!(
    INSPECT,
    "M16 16l5 5M10.5 3a7.5 7.5 0 1 0 .1 0M7 10l2.5 2.5 4.5-5"
);
glyph!(STACK, "M2 7l10-5 10 5-10 5ZM2 12l10 5 10-5M2 17l10 5 10-5");
glyph!(PAUSE, "M12 3a9 9 0 1 0 .1 0M9.5 9v6M14.5 9v6");
glyph!(
    CART,
    "M2 4h3l3 12h10l3-9H6M10 20a.8.8 0 1 0-1.6 0a.8.8 0 1 0 1.6 0M18 20a.8.8 0 1 0-1.6 0a.8.8 0 1 0 1.6 0"
);
glyph!(COPY, "M8 8h12v13H8Z M4 16V3h11");
glyph!(DOWN, "M6 10l6 6 6-6");
glyph!(CLOSE, "M6 6l12 12M6 18L18 6");

fn c(v: u32) -> Color {
    Color::srgb(v)
}
fn t(s: impl Into<String>, size: f32, weight: f32, color: u32) -> El {
    text(s.into())
        .font(TextStyle::new(size, weight).tracking(-0.12))
        .color(c(color))
}
fn body(s: impl Into<String>) -> El {
    t(s, 14., 440., SUB).wrap().w_full()
}
fn muted(s: impl Into<String>) -> El {
    t(s, 12., 500., SOFT)
}
fn heading(s: impl Into<String>) -> El {
    t(s, 17., 700., INK)
}
fn ic(i: &'static Icon, size: f32, ink: u32) -> El {
    icon(i, size).color(c(ink)).a11y_hidden()
}
fn space() -> El {
    el().grow(1.)
}
fn line() -> El {
    el().w_full().h(1.).fill(c(LIGHT))
}
fn card() -> El {
    col()
        .fill(c(PAPER))
        .border(1., c(LIGHT))
        .radius(15.)
        .padding(21.)
        .gap(15.)
}
fn pill(label: impl Into<String>, fg: u32, bg: u32) -> El {
    row()
        .h(25.)
        .px(10.)
        .radius(13.)
        .fill(c(bg))
        .center()
        .child(t(label, 12., 630., fg))
}
fn click(
    node: El,
    id: impl Into<String>,
    label: impl Into<String>,
    act: impl Fn(&mut State) + 'static,
) -> El {
    node.key(id.into())
        .role("button")
        .label(label.into())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .hover(c(TEAL).alpha(0.065))
        .press(c(TEAL).alpha(0.14))
        .on_press(act)
}
fn btn(
    id: impl Into<String>,
    label: &str,
    primary: bool,
    act: impl Fn(&mut State) + 'static,
) -> El {
    let (bg, fg, edge) = if primary {
        (TEAL, PAPER, TEAL)
    } else {
        (PAPER, INK, LIGHT)
    };
    click(
        row()
            .h(38.)
            .px(15.)
            .radius(9.)
            .fill(c(bg))
            .border(1., c(edge))
            .center()
            .gap(7.)
            .child(t(label, 13.5, 630., fg)),
        id,
        label,
        act,
    )
}
fn tab(id: impl Into<String>, label: &str, active: bool, act: impl Fn(&mut State) + 'static) -> El {
    let (fg, bg) = if active { (TEAL, MINT) } else { (SUB, CANVAS) };
    click(
        row()
            .center()
            .h(32.)
            .px(12.)
            .radius(8.)
            .fill(c(bg))
            .child(t(label, 13., 620., fg)),
        id,
        label,
        act,
    )
}
fn field(
    id: &str,
    hint: &str,
    edit: fn(&mut State) -> &mut rune::TextEdit,
    value: &rune::TextEdit,
    tall: bool,
) -> El {
    let node = text_input(value, TextStyle::new(14., 460.))
        .key(id.to_string())
        .label(hint.to_string())
        .placeholder(hint.to_string(), c(SOFT))
        .color(c(INK))
        .caret(c(TEAL), c(MINT))
        .fill(c(PAPER))
        .border(1., c(0xCBD6D8))
        .radius(9.)
        .px(13.)
        .py(10.)
        .on_edit(edit);
    if tall {
        node.h(148.).wrap().return_inserts_newline(true)
    } else {
        node.h(42.).single_line()
    }
}
fn menu(s: &State, compact: bool) -> El {
    let active = match s.page {
        Page::Review | Page::Editor => Page::Library,
        _ => s.page,
    };
    let mut side = col()
        .w(if compact { 164. } else { 204. })
        .h_full()
        .fill(c(NIGHT))
        .px(14.)
        .py(25.)
        .gap(5.);
    let brand = row()
        .items_center()
        .gap(10.)
        .px(6.)
        .child(
            el().size(35., 35.)
                .radius(11.)
                .center()
                .fill(c(0x66E7C1))
                .child(ic(&STACK, 23., NIGHT)),
        )
        .child(
            col()
                .gap(1.)
                .child(t("Knowledge", if compact { 15. } else { 17. }, 720., PAPER))
                .child(t("Studio", 14., 520., 0x9DCEC6)),
        );
    side = side
        .child(brand)
        .child(el().h(26.))
        .child(t("작업 공간", 11.5, 580., 0x8CACAE).px(12.).py(5.));
    for (i, (id, page, glyph)) in [
        ("map", Page::Map, &MAP),
        ("library", Page::Library, &BOOK),
        ("checks", Page::Checks, &CHECK),
        ("history", Page::History, &HISTORY),
        ("share", Page::Share, &HANDOFF),
        ("ai", Page::Assistant, &SPARK),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 5 {
            side = side
                .child(el().h(11.))
                .child(el().h(1.).fill(c(0x2C494F)))
                .child(el().h(11.));
        }
        let selected = active == page;
        let ink = if selected { PAPER } else { 0xC4D5D7 };
        let mut entry = row()
            .h(43.)
            .px(12.)
            .items_center()
            .radius(9.)
            .gap(11.)
            .fill(c(if selected { 0x22534F } else { NIGHT }))
            .child(ic(glyph, 18., if selected { 0x83F1CC } else { ink }))
            .child(t(
                page.label(),
                14.,
                if selected { 670. } else { 480. },
                ink,
            ));
        if selected {
            entry = entry
                .child(space())
                .child(el().size(6., 6.).radius(3.).fill(c(0x7CF5D0)));
        }
        side = side.child(
            click(entry, format!("nav-{id}"), page.label(), move |s| {
                s.go(page)
            })
            .hover(c(PAPER).alpha(0.07)),
        );
    }
    side.child(space()).child(
        col()
            .px(10.)
            .gap(7.)
            .child(t("파도책방", 14., 670., PAPER))
            .child(
                row()
                    .gap(7.)
                    .items_center()
                    .child(el().size(6., 6.).radius(3.).fill(c(0x7CF5D0)))
                    .child(t("로컬 실험실", 12., 500., 0xB9CFD0)),
            ),
    )
}

fn header(s: &State) -> El {
    let mut r = row()
        .w_full()
        .h(59.)
        .fill(c(PAPER))
        .px(26.)
        .gap(12.)
        .items_center()
        .child(t("파도책방", 13.5, 550., SOFT))
        .child(t("/", 14., 400., 0xABBABC))
        .child(t(s.page.label(), 14., 650., INK))
        .child(space());
    if !matches!(s.page, Page::Map | Page::Editor | Page::Review) {
        r = r.child(tab("go-map", "지도로 돌아가기", false, |s| {
            s.go(Page::Map)
        }));
    }
    r.child(pill("가상 데이터", SUB, CANVAS)).child(t(
        format!("{}판", s.book.version()),
        13.,
        650.,
        TEAL,
    ))
}
fn page_top(title: &str, caption: &str) -> El {
    col()
        .gap(6.)
        .child(t(title, 24., 720., INK))
        .child(t(caption, 13.5, 460., SUB).wrap().w_full())
}
pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let compact = cx.window_size().0 < 1150.;
    let pad = if compact { 18. } else { 26. };
    let mut work = col()
        .key(format!("content-{:?}", s.page))
        .grow(1.)
        .min_h(0.)
        .w_full()
        .scroll(ScrollSpec::default())
        .padding(pad)
        .gap(17.);
    if let Some((m, err)) = &s.message {
        let (fg, bg) = if *err { (CORAL, PINK) } else { (TEAL, MINT) };
        work = work.child(click(
            row()
                .items_center()
                .gap(8.)
                .px(15.)
                .py(10.)
                .radius(8.)
                .fill(c(bg))
                .child(t(m.clone(), 13., 570., fg).wrap().grow(1.))
                .child(ic(&CLOSE, 17., fg)),
            "dismiss",
            "알림 닫기",
            |s| s.message = None,
        ));
    }
    if let Some(e) = &s.read_error {
        work = work.child(
            t(format!("읽기 전용 예시  ·  {e}"), 14., 600., CORAL)
                .wrap()
                .w_full(),
        );
    }
    work = work.child(match s.page {
        Page::Map => map::overview(s, compact),
        Page::Library => library::list(s),
        Page::Editor => library::editor(s),
        Page::Review => library::review(s),
        Page::Checks => library::checks(s),
        Page::History => library::history(s),
        Page::Share => library::share(s),
        Page::Assistant => assistant::panel(s),
    });
    row()
        .w_full()
        .h_full()
        .fill(c(CANVAS))
        .child(menu(s, compact))
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .h_full()
                .child(header(s))
                .child(line())
                .child(work),
        )
}
