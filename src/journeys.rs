//! Drive the actual Rune widget tree without opening a native window.
use crate::{
    model::{Case, Stage},
    state::{Page, State},
    ui,
};
use rune::{Env, Runtime};

fn screen() -> Runtime<State> {
    let mut rt = Runtime::new(
        State::sample(),
        ui::view,
        (1250., 910.),
        Env::new(false, 1.),
    );
    rt.frame(0.);
    rt
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing control {key}"));
    assert!(
        x > 0. && x < 1250. && y > 0. && y < 910.,
        "{key} is outside viewport"
    );
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.02);
}
fn enter(rt: &mut Runtime<State>, key: &str, value: &str) {
    tap(rt, key);
    rt.paste(value);
    rt.frame(0.02);
}

#[test]
fn inspect_preview_cancel_commit_and_restore() {
    let mut rt = screen();
    tap(&mut rt, "stage-Hold");
    assert_eq!(rt.state.stage, Stage::Hold);
    tap(&mut rt, "related");
    assert!(rt.state.stage_only && rt.find("edit-2").is_some() && rt.find("edit-3").is_none());
    tap(&mut rt, "note-map-2");
    assert_eq!(rt.state.page, Page::Map);
    tap(&mut rt, "return-reservation");
    tap(&mut rt, "policy-preview");
    assert_eq!(rt.state.page, Page::Review);
    assert_eq!(rt.state.row().reserved, 0);
    tap(&mut rt, "back-from-review");
    assert_eq!(rt.state.book.version(), 1);
    tap(&mut rt, "policy-preview");
    tap(&mut rt, "commit-change");
    assert_eq!(rt.state.book.version(), 2);
    assert_eq!(rt.state.row().reserved, 37);
    tap(&mut rt, "nav-history");
    tap(&mut rt, "restore-0");
    tap(&mut rt, "commit-change");
    assert_eq!(rt.state.book.version(), 3);
    assert_eq!(rt.state.row().reserved, 0);
}

#[test]
fn add_search_edit_archive_and_restore() {
    let mut rt = screen();
    tap(&mut rt, "nav-library");
    tap(&mut rt, "create");
    tap(&mut rt, "at-Inspect");
    tap(&mut rt, "question");
    enter(&mut rt, "title", "확인할 점");
    enter(&mut rt, "body", "손상된 표지는 누가 확인하나요?");
    tap(&mut rt, "preview-edit");
    assert_eq!(rt.state.page, Page::Review);
    tap(&mut rt, "commit-change");
    assert_eq!(rt.state.stage, Stage::Inspect);
    assert_eq!(rt.state.book.version(), 2);
    let e = rt.state.k().entries.last().unwrap();
    assert_eq!(e.title, "확인할 점");
    assert!(e.question);
    enter(&mut rt, "search", "표지");
    assert!(rt.find("edit-4").is_some() && rt.find("edit-3").is_none());
    tap(&mut rt, "edit-4");
    tap(&mut rt, "memo");
    tap(&mut rt, "preview-edit");
    tap(&mut rt, "commit-change");
    assert!(!rt.state.k().entries.last().unwrap().question);
    tap(&mut rt, "archive-4");
    tap(&mut rt, "commit-change");
    assert!(rt.state.k().entries.last().unwrap().archived);
    tap(&mut rt, "archive-4");
    tap(&mut rt, "commit-change");
    assert!(!rt.state.k().entries.last().unwrap().archived);
    assert_eq!(rt.state.book.version(), 5);
    assert_eq!(rt.state.row().reserved, 0);
}

#[test]
fn controls_are_transient_and_cases_link_back_to_map() {
    let mut rt = screen();
    tap(&mut rt, "qty-2--1");
    assert_eq!(rt.state.row().reserved, 37);
    tap(&mut rt, "reset-case");
    assert_eq!(rt.state.case, Case::EXAMPLE);
    tap(&mut rt, "nav-checks");
    tap(&mut rt, "example-3");
    assert_eq!(rt.state.page, Page::Map);
    assert_eq!(rt.state.case.damaged, 9);
    assert_eq!(rt.state.row().eligible, 0);
    tap(&mut rt, "nav-share");
    assert!(rt.state.handoff().contains("파손 9권"));
    tap(&mut rt, "nav-ai");
    assert!(rt.find("send").is_none());
    assert_eq!(rt.state.book.version(), 1);
}
